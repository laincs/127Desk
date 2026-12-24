use std::{
    fmt,
    io::{self, Cursor, Read, Write},
    net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{self, SyncSender},
        Arc, Condvar, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use eframe::egui;
use image::{codecs::jpeg::JpegEncoder, imageops::FilterType, ImageReader};
use rustls::{
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName},
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{capture, unattended};

mod clipboard;
mod extra;

const MAX_INVITE: usize = 8192;
const MAX_FRAME: usize = 8 * 1024 * 1024;
const MAX_CLIPBOARD: usize = 64 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(8);
const CAPTURE_INTERVAL: Duration = Duration::from_millis(33);
const INVITE_PREFIX: &str = "127desk:";

#[derive(Default)]
struct LoginLimit {
    failures: u8,
    blocked_until: Option<Instant>,
}

impl LoginLimit {
    fn blocked(&mut self, now: Instant) -> bool {
        if self.blocked_until.is_some_and(|until| now < until) {
            return true;
        }
        if self.blocked_until.take().is_some() {
            self.failures = 0;
        }
        false
    }

    fn failed(&mut self, now: Instant) -> bool {
        self.failures = self.failures.saturating_add(1);
        if self.failures >= 5 {
            self.blocked_until = Some(now + Duration::from_secs(60));
            true
        } else {
            false
        }
    }

    fn succeeded(&mut self) {
        self.failures = 0;
        self.blocked_until = None;
    }
}

#[derive(Serialize, Deserialize)]
struct Invite {
    version: u8,
    address: SocketAddr,
    certificate: Vec<u8>,
    token: Uuid,
}

pub enum Event {
    Listening(String),
    Request {
        peer: SocketAddr,
        reply: mpsc::Sender<Approval>,
    },
    RequestEnded,
    Status(String),
    Sharing {
        peer: SocketAddr,
        clipboard: bool,
    },
    ClipboardAuthorized(bool),
    ClipboardAvailable(bool),
    ClipboardError(String),
    ClipboardReceived(String),
    RemoteMonitors {
        monitors: Vec<capture::MonitorInfo>,
        active: u32,
    },
    MonitorChanged(u32),
    MonitorError(String),
    MouseAuthorized(bool),
    MouseRevoked,
    KeyboardAuthorized(bool),
    KeyboardRevoked,
    UnattendedSession,
    HostReady,
    FeaturesAvailable,
    FileOffer {
        name: String,
        size: u64,
    },
    TransferStatus(String),
    FeatureError(String),
    Finished(Result<EndReason, String>),
}

#[derive(Clone, Copy, Default)]
pub struct Approval {
    pub accepted: bool,
    pub clipboard: bool,
    pub mouse: bool,
    pub keyboard: bool,
    pub switch_monitor: bool,
}

enum Command {
    #[cfg(test)]
    ClipboardPermission(bool),
    #[cfg(test)]
    Clipboard(String),
    ListMonitors,
    SelectMonitor(u32),
    Extra(extra::Command),
}

impl From<bool> for Approval {
    fn from(accepted: bool) -> Self {
        Self {
            accepted,
            clipboard: false,
            mouse: false,
            keyboard: false,
            switch_monitor: false,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum EndReason {
    Local,
    ConnectionEnded,
}

#[derive(Debug)]
enum FrameError {
    Io(&'static str, io::Error),
    InvalidLength,
    InvalidMessage(&'static str),
}

impl FrameError {
    fn connection_ended(&self) -> bool {
        matches!(self, Self::Io(_, error) if matches!(
            error.kind(),
            io::ErrorKind::UnexpectedEof
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::BrokenPipe
        ))
    }
}

impl fmt::Display for FrameError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(operation, error) => write!(formatter, "Error de {operation}: {error}"),
            Self::InvalidLength => write!(formatter, "El mensaje tiene un tamaño inválido"),
            Self::InvalidMessage(error) => formatter.write_str(error),
        }
    }
}

impl From<FrameError> for String {
    fn from(error: FrameError) -> Self {
        error.to_string()
    }
}

pub struct Handle {
    pub stop: Arc<AtomicBool>,
    socket: Arc<Mutex<Option<TcpStream>>>,
    commands: SyncSender<Command>,
}

#[derive(Clone, Default)]
pub struct LatestFrame(Arc<Mutex<Option<egui::ColorImage>>>);

impl LatestFrame {
    pub fn put(&self, image: egui::ColorImage) -> Result<(), String> {
        *self.0.lock().map_err(|_| "Error interno de imagen")? = Some(image);
        Ok(())
    }

    pub fn take(&self) -> Result<Option<egui::ColorImage>, String> {
        Ok(self.0.lock().map_err(|_| "Error interno de imagen")?.take())
    }

    #[cfg(test)]
    fn recv_timeout(&self, timeout: Duration) -> Result<egui::ColorImage, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(frame) = self.take()? {
                return Ok(frame);
            }
            if Instant::now() >= deadline {
                return Err("Tiempo de espera agotado".into());
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Handle {
    pub fn list_monitors(&self) -> Result<(), String> {
        self.commands
            .try_send(Command::ListMonitors)
            .map_err(|error| format!("No se pudieron solicitar las pantallas: {error}"))
    }

    pub fn select_monitor(&self, monitor: u32) -> Result<(), String> {
        self.commands
            .try_send(Command::SelectMonitor(monitor))
            .map_err(|error| format!("No se pudo cambiar de pantalla: {error}"))
    }

    #[cfg(test)]
    pub fn set_clipboard_permission(&self, enabled: bool) -> Result<(), String> {
        self.commands
            .try_send(Command::ClipboardPermission(enabled))
            .map_err(|error| format!("No se pudo actualizar el permiso: {error}"))
    }

    #[cfg(test)]
    pub fn send_clipboard(&self, text: String) -> Result<(), String> {
        if text.len() > MAX_CLIPBOARD {
            return Err("El texto del portapapeles supera los 64 KiB".into());
        }
        self.commands
            .try_send(Command::Clipboard(text))
            .map_err(|error| format!("No se pudo enviar el portapapeles: {error}"))
    }

    fn extra(&self, command: extra::Command) -> Result<(), String> {
        self.commands
            .try_send(Command::Extra(command))
            .map_err(|error| format!("No se pudo enviar la acción: {error}"))
    }

    pub fn mouse_move(&self, x: u16, y: u16) -> Result<(), String> {
        self.extra(extra::Command::MouseMove(x, y))
    }

    pub fn mouse_button(&self, button: u8, pressed: bool) -> Result<(), String> {
        self.extra(extra::Command::MouseButton(button, pressed))
    }

    pub fn mouse_scroll(&self, steps: i8) -> Result<(), String> {
        self.extra(extra::Command::MouseScroll(steps))
    }

    pub fn revoke_mouse(&self) -> Result<(), String> {
        self.extra(extra::Command::RevokeMouse)
    }

    pub fn keyboard_text(&self, text: String) -> Result<(), String> {
        if text.is_empty() || text.len() > 4096 {
            return Err("El texto del teclado remoto supera el límite permitido".into());
        }
        self.extra(extra::Command::KeyboardText(text))
    }

    pub fn keyboard_key(&self, key: egui::Key, pressed: bool) -> Result<(), String> {
        self.extra(extra::Command::KeyboardKey(key, pressed))
    }

    pub fn keyboard_modifiers(&self, flags: u8) -> Result<(), String> {
        self.extra(extra::Command::KeyboardModifiers(flags))
    }

    pub fn keyboard_release(&self) -> Result<(), String> {
        self.extra(extra::Command::KeyboardRelease)
    }

    pub fn revoke_keyboard(&self) -> Result<(), String> {
        self.extra(extra::Command::RevokeKeyboard)
    }

    pub fn offer_file(&self, path: std::path::PathBuf) -> Result<(), String> {
        self.extra(extra::Command::OfferFile(path))
    }

    pub fn file_decision(&self, path: Option<std::path::PathBuf>) -> Result<(), String> {
        self.extra(extra::Command::FileDecision(path))
    }

    pub fn cancel(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.socket.lock() {
            if let Some(socket) = guard.take() {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
    }
}

fn permitted_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            ip.is_loopback() || ip.is_private() || {
                let [a, b, _, _] = ip.octets();
                a == 100 && (64..=127).contains(&b)
            }
        }
        IpAddr::V6(_) => false,
    }
}

pub fn addresses() -> Result<Vec<Ipv4Addr>, String> {
    let interfaces = if_addrs::get_if_addrs()
        .map_err(|e| format!("No se pudieron listar las interfaces: {e}"))?;
    let mut addresses: Vec<_> = interfaces
        .into_iter()
        .filter_map(|interface| match interface.ip() {
            IpAddr::V4(ip) if permitted_ip(IpAddr::V4(ip)) => Some(ip),
            _ => None,
        })
        .collect();
    sort_addresses(&mut addresses);
    addresses.dedup();
    if addresses.is_empty() {
        return Err("No se encontró una dirección IPv4 local, LAN o Tailscale.".into());
    }
    Ok(addresses)
}

fn sort_addresses(addresses: &mut [Ipv4Addr]) {
    addresses.sort_by_key(|ip| {
        let preference = if ip.is_private() {
            0
        } else if ip.is_loopback() {
            2
        } else {
            1
        };
        (preference, *ip)
    });
}

fn emit(tx: &mpsc::Sender<Event>, ctx: &egui::Context, event: Event) -> Result<(), String> {
    tx.send(event)
        .map_err(|_| "La ventana se cerró".to_owned())?;
    ctx.request_repaint();
    Ok(())
}

fn send_frame<W: Write>(stream: &mut W, data: &[u8]) -> Result<(), FrameError> {
    if data.is_empty() || data.len() > MAX_FRAME {
        return Err(FrameError::InvalidLength);
    }
    stream
        .write_all(&(data.len() as u32).to_be_bytes())
        .and_then(|_| stream.write_all(data))
        .and_then(|_| stream.flush())
        .map_err(|e| FrameError::Io("envío", e))
}

fn receive_frame<R: Read>(stream: &mut R, max: usize) -> Result<Vec<u8>, FrameError> {
    let mut len = [0; 4];
    stream
        .read_exact(&mut len)
        .map_err(|e| FrameError::Io("recepción", e))?;
    let len = u32::from_be_bytes(len) as usize;
    if len == 0 || len > max {
        return Err(FrameError::InvalidLength);
    }
    let mut data = vec![0; len];
    stream
        .read_exact(&mut data)
        .map_err(|e| FrameError::Io("recepción", e))?;
    Ok(data)
}

#[derive(Default)]
struct FrameReader {
    header: [u8; 4],
    header_len: usize,
    body: Vec<u8>,
    body_len: usize,
}

impl FrameReader {
    fn poll<R: Read>(&mut self, stream: &mut R) -> Result<Option<Vec<u8>>, FrameError> {
        loop {
            let target = if self.header_len < self.header.len() {
                &mut self.header[self.header_len..]
            } else {
                &mut self.body[self.body_len..]
            };
            let count = match stream.read(target) {
                Ok(0) => {
                    return Err(FrameError::Io(
                        "recepción",
                        io::ErrorKind::UnexpectedEof.into(),
                    ))
                }
                Ok(count) => count,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None)
                }
                Err(error) => return Err(FrameError::Io("recepción", error)),
            };
            if self.header_len < self.header.len() {
                self.header_len += count;
                if self.header_len == self.header.len() {
                    let len = u32::from_be_bytes(self.header) as usize;
                    if len == 0 || len > MAX_FRAME {
                        return Err(FrameError::InvalidLength);
                    }
                    self.body.resize(len, 0);
                }
            } else {
                self.body_len += count;
                if self.body_len == self.body.len() {
                    self.header_len = 0;
                    self.body_len = 0;
                    return Ok(Some(std::mem::take(&mut self.body)));
                }
            }
        }
    }
}

fn receive_until<R: Read>(
    stream: &mut R,
    stop: &AtomicBool,
    max: usize,
    timeout: Duration,
) -> Result<Option<Vec<u8>>, FrameError> {
    let deadline = Instant::now() + timeout;
    let mut reader = FrameReader::default();
    loop {
        if stop.load(Ordering::SeqCst) {
            return Ok(None);
        }
        if Instant::now() >= deadline {
            return Err(FrameError::Io("recepción", io::ErrorKind::TimedOut.into()));
        }
        if let Some(packet) = reader.poll(stream)? {
            if packet.len() > max {
                return Err(FrameError::InvalidLength);
            }
            return Ok(Some(packet));
        }
    }
}

#[derive(Serialize, Deserialize)]
struct MonitorList {
    monitors: Vec<capture::MonitorInfo>,
    active: u32,
}

impl MonitorList {
    fn validate(&self) -> Result<(), String> {
        if self.monitors.is_empty() || self.monitors.len() > 64 {
            return Err("Lista de pantallas inválida".into());
        }
        let mut ids = std::collections::HashSet::new();
        if self.monitors.iter().any(|monitor| {
            monitor.name.is_empty()
                || monitor.name.len() > 256
                || monitor.name.chars().any(char::is_control)
                || !ids.insert(monitor.id)
        }) || !ids.contains(&self.active)
        {
            return Err("Lista de pantallas inválida".into());
        }
        Ok(())
    }
}

enum MonitorSession {
    Host {
        active: u32,
        pending: Option<u32>,
        allowed: bool,
        enumerate: fn() -> Result<Vec<capture::MonitorInfo>, String>,
    },
    Viewer {
        pending: Option<u32>,
        listing: bool,
    },
}

fn monitor_error<S: Write>(stream: &mut S, error: &str) -> Result<(), FrameError> {
    let message: String = error.chars().take(200).collect();
    let mut packet = vec![b'N'];
    packet.extend_from_slice(message.as_bytes());
    send_frame(stream, &packet)
}

struct Control {
    commands: mpsc::Receiver<Command>,
    reader: FrameReader,
    authorized: bool,
    local_permission: bool,
    peer_permission: bool,
    viewer: bool,
    extra: Option<extra::Extra>,
    clipboard_factory: Option<clipboard::Factory>,
    clipboard_sync: Option<clipboard::ClipboardSync>,
    monitors: Option<MonitorSession>,
}

impl Control {
    fn tick<S: Read + Write>(
        &mut self,
        stream: &mut S,
        tx: &mpsc::Sender<Event>,
        ctx: &egui::Context,
    ) -> Result<Option<Vec<u8>>, FrameError> {
        if self.authorized && self.local_permission && self.peer_permission {
            if self.clipboard_sync.is_none() {
                if let Some(factory) = &self.clipboard_factory {
                    self.clipboard_sync = Some(clipboard::ClipboardSync::start(
                        factory.clone(),
                        tx.clone(),
                        ctx.clone(),
                    ));
                }
            }
            if let Some(sync) = &self.clipboard_sync {
                match sync.outgoing() {
                    Ok(Some(text)) => {
                        let mut packet = Vec::with_capacity(text.len() + 1);
                        packet.push(b'C');
                        packet.extend_from_slice(text.as_bytes());
                        send_frame(stream, &packet)?;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        self.clipboard_factory = None;
                        self.clipboard_sync = None;
                        emit(tx, ctx, Event::ClipboardError(error))
                            .map_err(|_| FrameError::InvalidMessage("La ventana se cerró"))?;
                    }
                }
            }
        } else {
            self.clipboard_sync = None;
        }
        while let Ok(command) = self.commands.try_recv() {
            match command {
                #[cfg(test)]
                Command::ClipboardPermission(enabled) => {
                    if !self.viewer || (enabled && !self.authorized) {
                        emit(
                            tx,
                            ctx,
                            Event::FeatureError("El portapapeles no está autorizado".into()),
                        )
                        .map_err(|_| FrameError::InvalidMessage("La ventana se cerró"))?;
                        continue;
                    }
                    self.local_permission = enabled;
                    send_frame(stream, &[b'P', u8::from(enabled)])?;
                    emit(
                        tx,
                        ctx,
                        Event::ClipboardAvailable(enabled && self.peer_permission),
                    )
                    .map_err(|_| FrameError::InvalidMessage("La ventana se cerró"))?;
                }
                #[cfg(test)]
                Command::Clipboard(text) => {
                    if !self.authorized || !self.local_permission || !self.peer_permission {
                        emit(
                            tx,
                            ctx,
                            Event::FeatureError(
                                "Ambos equipos deben autorizar el portapapeles".into(),
                            ),
                        )
                        .map_err(|_| FrameError::InvalidMessage("La ventana se cerró"))?;
                        continue;
                    }
                    let mut packet = Vec::with_capacity(text.len() + 1);
                    packet.push(b'C');
                    packet.extend_from_slice(text.as_bytes());
                    send_frame(stream, &packet)?;
                }
                Command::ListMonitors => {
                    if let Some(MonitorSession::Viewer {
                        pending: None,
                        listing: false,
                    }) = &self.monitors
                    {
                        send_frame(stream, b"L")?;
                        self.monitors = Some(MonitorSession::Viewer {
                            pending: None,
                            listing: true,
                        });
                    } else {
                        emit(
                            tx,
                            ctx,
                            Event::MonitorError(
                                "No se pueden actualizar las pantallas ahora".into(),
                            ),
                        )
                        .map_err(|_| FrameError::InvalidMessage("La ventana se cerró"))?;
                    }
                }
                Command::SelectMonitor(id) => {
                    if let Some(MonitorSession::Viewer {
                        pending: None,
                        listing: false,
                    }) = &self.monitors
                    {
                        let mut packet = vec![b'Q'];
                        packet.extend_from_slice(&id.to_be_bytes());
                        send_frame(stream, &packet)?;
                        self.monitors = Some(MonitorSession::Viewer {
                            pending: Some(id),
                            listing: false,
                        });
                    } else {
                        emit(
                            tx,
                            ctx,
                            Event::MonitorError("No se puede cambiar de pantalla ahora".into()),
                        )
                        .map_err(|_| FrameError::InvalidMessage("La ventana se cerró"))?;
                    }
                }
                Command::Extra(command) => {
                    if let Some(extra) = &mut self.extra {
                        extra.command(stream, command, tx, ctx)?;
                    } else {
                        emit(
                            tx,
                            ctx,
                            Event::FeatureError(
                                "La versión del otro equipo no admite esta función".into(),
                            ),
                        )
                        .map_err(|_| FrameError::InvalidMessage("La ventana se cerró"))?;
                    }
                }
            }
        }
        if let Some(extra) = &mut self.extra {
            extra.send_chunk(stream, tx, ctx)?;
        }
        let Some(packet) = self.reader.poll(stream)? else {
            return Ok(None);
        };
        match (packet.as_slice(), &mut self.monitors) {
            (
                [b'L'],
                Some(MonitorSession::Host {
                    active,
                    allowed,
                    enumerate,
                    ..
                }),
            ) => {
                if !*allowed {
                    monitor_error(stream, "El anfitrión no permitió cambiar de pantalla")?;
                } else {
                    let result = enumerate().and_then(|monitors| {
                        let list = MonitorList {
                            monitors,
                            active: *active,
                        };
                        list.validate()?;
                        serde_json::to_vec(&list).map_err(|error| error.to_string())
                    });
                    match result {
                        Ok(data) => {
                            let mut response = vec![b'J'];
                            response.extend_from_slice(&data);
                            send_frame(stream, &response)?;
                        }
                        Err(error) => monitor_error(stream, &error)?,
                    }
                }
                return Ok(None);
            }
            (
                [b'Q', a, b, c, d],
                Some(MonitorSession::Host {
                    active,
                    pending,
                    allowed,
                    enumerate,
                }),
            ) => {
                let id = u32::from_be_bytes([*a, *b, *c, *d]);
                let result = if !*allowed {
                    Err("El anfitrión no permitió cambiar de pantalla".to_owned())
                } else if pending.is_some() {
                    Err("Ya hay un cambio de pantalla en curso".to_owned())
                } else {
                    enumerate().and_then(|monitors| {
                        let list = MonitorList {
                            monitors,
                            active: *active,
                        };
                        list.validate()?;
                        if list.monitors.iter().any(|monitor| monitor.id == id) {
                            Ok(())
                        } else {
                            Err("La pantalla seleccionada ya no está disponible".to_owned())
                        }
                    })
                };
                match result {
                    Ok(()) if id == *active => {
                        let mut response = vec![b'K'];
                        response.extend_from_slice(&id.to_be_bytes());
                        send_frame(stream, &response)?;
                    }
                    Ok(()) => *pending = Some(id),
                    Err(error) => monitor_error(stream, &error)?,
                }
                return Ok(None);
            }
            ([b'J', data @ ..], Some(MonitorSession::Viewer { listing, .. }))
                if data.len() <= 64 * 1024 =>
            {
                if !*listing {
                    return Err(FrameError::InvalidMessage("Lista de pantallas inesperada"));
                }
                let list: MonitorList = serde_json::from_slice(data)
                    .map_err(|_| FrameError::InvalidMessage("Lista de pantallas inválida"))?;
                list.validate()
                    .map_err(|_| FrameError::InvalidMessage("Lista de pantallas inválida"))?;
                *listing = false;
                emit(
                    tx,
                    ctx,
                    Event::RemoteMonitors {
                        monitors: list.monitors,
                        active: list.active,
                    },
                )
                .map_err(|_| FrameError::InvalidMessage("La ventana se cerró"))?;
                return Ok(None);
            }
            ([b'K', a, b, c, d], Some(MonitorSession::Viewer { pending, .. })) => {
                let id = u32::from_be_bytes([*a, *b, *c, *d]);
                if pending.take() != Some(id) {
                    return Err(FrameError::InvalidMessage(
                        "Confirmación de pantalla inesperada",
                    ));
                }
                emit(tx, ctx, Event::MonitorChanged(id))
                    .map_err(|_| FrameError::InvalidMessage("La ventana se cerró"))?;
                return Ok(None);
            }
            ([b'N', data @ ..], Some(MonitorSession::Viewer { pending, listing }))
                if data.len() <= 800 =>
            {
                let message = std::str::from_utf8(data)
                    .map_err(|_| FrameError::InvalidMessage("Error de pantalla inválido"))?;
                if *listing {
                    *listing = false;
                } else if pending.take().is_none() {
                    return Err(FrameError::InvalidMessage("Error de pantalla inesperado"));
                }
                emit(tx, ctx, Event::MonitorError(message.to_owned()))
                    .map_err(|_| FrameError::InvalidMessage("La ventana se cerró"))?;
                return Ok(None);
            }
            _ => {}
        }
        if let Some(extra) = &mut self.extra {
            if extra.packet(stream, &packet, tx, ctx)? {
                return Ok(None);
            }
        }
        match packet.split_first() {
            Some((b'P', [permission])) if !self.viewer && *permission <= 1 => {
                self.peer_permission = *permission == 1 && self.authorized;
                emit(
                    tx,
                    ctx,
                    Event::ClipboardAvailable(self.local_permission && self.peer_permission),
                )
                .map_err(|_| FrameError::InvalidMessage("La ventana se cerró"))?;
                Ok(None)
            }
            Some((b'C', text))
                if self.authorized
                    && self.local_permission
                    && self.peer_permission
                    && text.len() <= MAX_CLIPBOARD =>
            {
                let text = std::str::from_utf8(text)
                    .map_err(|_| FrameError::InvalidMessage("Texto de portapapeles inválido"))?;
                if let Some(sync) = &self.clipboard_sync {
                    sync.receive(text.to_owned()).map_err(|_| {
                        FrameError::InvalidMessage("Error interno del portapapeles")
                    })?;
                } else {
                    emit(tx, ctx, Event::ClipboardReceived(text.to_owned()))
                        .map_err(|_| FrameError::InvalidMessage("La ventana se cerró"))?;
                }
                Ok(None)
            }
            Some((b'V', image)) if self.viewer && !image.is_empty() => {
                if matches!(
                    self.monitors,
                    Some(MonitorSession::Viewer {
                        pending: Some(_),
                        ..
                    })
                ) {
                    Ok(None)
                } else {
                    Ok(Some(image.to_vec()))
                }
            }
            _ => Err(FrameError::InvalidMessage(
                "Mensaje de sesión no autorizado o inválido",
            )),
        }
    }
}

fn configure_socket(socket: &TcpStream) -> Result<(), String> {
    socket
        .set_nonblocking(false)
        .and_then(|_| socket.set_read_timeout(Some(IO_TIMEOUT)))
        .and_then(|_| socket.set_write_timeout(Some(IO_TIMEOUT)))
        .and_then(|_| socket.set_nodelay(true))
        .map_err(|e| format!("No se pudo configurar la conexión: {e}"))
}

fn parse_invite(encoded: &str) -> Result<Invite, String> {
    let encoded = encoded.trim();
    if encoded.len() > MAX_INVITE {
        return Err("La invitación es demasiado larga".into());
    }
    let invite = if let Some(compact) = encoded.strip_prefix(INVITE_PREFIX) {
        let data = URL_SAFE_NO_PAD
            .decode(compact)
            .map_err(|_| "Invitación inválida")?;
        if data.len() < 25 || !matches!(data[0], 2..=8) {
            return Err("Invitación inválida".into());
        }
        let ip = Ipv4Addr::new(data[1], data[2], data[3], data[4]);
        let port = u16::from_be_bytes([data[5], data[6]]);
        let cert_len = u16::from_be_bytes([data[7], data[8]]) as usize;
        if cert_len == 0 || cert_len > 4096 || data.len() != 9 + cert_len + 16 {
            return Err("Invitación inválida".into());
        }
        let token = Uuid::from_slice(&data[9 + cert_len..]).map_err(|_| "Invitación inválida")?;
        Invite {
            version: data[0],
            address: SocketAddr::new(ip.into(), port),
            certificate: data[9..9 + cert_len].to_vec(),
            token,
        }
    } else {
        let decoded = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| "Invitación inválida")?;
        serde_json::from_slice(&decoded).map_err(|_| "Invitación inválida")?
    };
    if !matches!(invite.version, 1..=8)
        || !permitted_ip(invite.address.ip())
        || invite.address.port() == 0
        || invite.certificate.is_empty()
        || invite.certificate.len() > 4096
    {
        return Err("La invitación contiene datos no permitidos".into());
    }
    Ok(invite)
}

pub fn invite_address(encoded: &str) -> Result<SocketAddr, String> {
    Ok(parse_invite(encoded)?.address)
}

fn encode_invite(invite: &Invite) -> Result<String, String> {
    let IpAddr::V4(ip) = invite.address.ip() else {
        return Err("La invitación requiere una dirección IPv4".into());
    };
    let length =
        u16::try_from(invite.certificate.len()).map_err(|_| "Certificado demasiado grande")?;
    if length == 0 || length > 4096 {
        return Err("Certificado inválido".into());
    }
    let mut bytes = Vec::with_capacity(25 + length as usize);
    if !matches!(invite.version, 2..=8) {
        return Err("Versión de invitación inválida".into());
    }
    bytes.push(invite.version);
    bytes.extend_from_slice(&ip.octets());
    bytes.extend_from_slice(&invite.address.port().to_be_bytes());
    bytes.extend_from_slice(&length.to_be_bytes());
    bytes.extend_from_slice(&invite.certificate);
    bytes.extend_from_slice(invite.token.as_bytes());
    Ok(format!("{INVITE_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes)))
}

fn picture(monitor_id: u32) -> Result<Vec<u8>, String> {
    let monitors =
        xcap::Monitor::all().map_err(|e| format!("No se pudieron detectar las pantallas: {e}"))?;
    for monitor in monitors {
        if monitor
            .id()
            .map_err(|e| format!("Error al identificar pantalla: {e}"))?
            == monitor_id
        {
            let image = monitor
                .capture_image()
                .map_err(|e| format!("No se pudo capturar pantalla: {e}"))?;
            let image = image::DynamicImage::ImageRgba8(image)
                .resize(1280, 720, FilterType::Triangle)
                .to_rgb8();
            let mut jpeg = Vec::new();
            JpegEncoder::new_with_quality(&mut jpeg, 70)
                .encode_image(&image)
                .map_err(|e| format!("No se pudo codificar la pantalla: {e}"))?;
            return Ok(jpeg);
        }
    }
    Err("La pantalla seleccionada ya no está disponible".into())
}

fn stream_screen<W: Read + Write>(
    stream: &mut W,
    monitor: u32,
    stop: &AtomicBool,
    capture: fn(u32) -> Result<Vec<u8>, String>,
    mut control: Option<(&mut Control, &mpsc::Sender<Event>, &egui::Context)>,
) -> Result<EndReason, String> {
    let latest = (Mutex::new(None), Condvar::new());
    let capture_stop = AtomicBool::new(false);
    let target_monitor = AtomicU32::new(monitor);
    thread::scope(|scope| {
        let worker = scope.spawn(|| {
            while !stop.load(Ordering::SeqCst) && !capture_stop.load(Ordering::SeqCst) {
                let started = Instant::now();
                let id = target_monitor.load(Ordering::SeqCst);
                let frame = capture(id);
                match latest.0.lock() {
                    Ok(mut slot) => {
                        if target_monitor.load(Ordering::SeqCst) == id {
                            *slot = Some((id, frame));
                            latest.1.notify_one();
                        }
                    }
                    Err(_) => return,
                }
                thread::sleep(CAPTURE_INTERVAL.saturating_sub(started.elapsed()));
            }
        });

        let result = loop {
            if stop.load(Ordering::SeqCst) {
                break Ok(EndReason::Local);
            }
            if let Some((control, tx, ctx)) = &mut control {
                match control.tick(stream, tx, ctx) {
                    Ok(_) => {}
                    Err(error) if error.connection_ended() => break Ok(EndReason::ConnectionEnded),
                    Err(error) => break Err(error.into()),
                }
            }
            if let Some((control, _, _)) = &mut control {
                if let Some(MonitorSession::Host {
                    pending: Some(id), ..
                }) = &control.monitors
                {
                    if target_monitor.load(Ordering::SeqCst) != *id {
                        let mut slot = match latest.0.lock() {
                            Ok(slot) => slot,
                            Err(_) => break Err("Error interno de captura de pantalla".into()),
                        };
                        target_monitor.store(*id, Ordering::SeqCst);
                        *slot = None;
                    }
                }
            }
            let frame = match latest.0.lock() {
                Ok(slot) => match latest
                    .1
                    .wait_timeout_while(slot, CAPTURE_INTERVAL, |slot| slot.is_none())
                {
                    Ok((mut slot, _)) => slot.take(),
                    Err(_) => break Err("Error interno de captura de pantalla".into()),
                },
                Err(_) => break Err("Error interno de captura de pantalla".into()),
            };
            if frame.is_none() && worker.is_finished() {
                break Err("El capturador de pantalla terminó inesperadamente".into());
            }
            if let Some((id, frame)) = frame {
                if target_monitor.load(Ordering::SeqCst) != id {
                    continue;
                }
                if let Some((control, _, _)) = &mut control {
                    if let Some(MonitorSession::Host {
                        active, pending, ..
                    }) = &mut control.monitors
                    {
                        if *pending == Some(id) {
                            match &frame {
                                Ok(_) => {
                                    if let Some(extra) = &mut control.extra {
                                        extra.set_monitor(id);
                                    }
                                    *active = id;
                                    *pending = None;
                                    let mut response = vec![b'K'];
                                    response.extend_from_slice(&id.to_be_bytes());
                                    if let Err(error) = send_frame(stream, &response) {
                                        if error.connection_ended() {
                                            break Ok(EndReason::ConnectionEnded);
                                        }
                                        break Err(error.into());
                                    }
                                }
                                Err(error) => {
                                    let mut slot = match latest.0.lock() {
                                        Ok(slot) => slot,
                                        Err(_) => {
                                            break Err("Error interno de captura de pantalla".into())
                                        }
                                    };
                                    target_monitor.store(*active, Ordering::SeqCst);
                                    *slot = None;
                                    drop(slot);
                                    *pending = None;
                                    if let Err(error) = monitor_error(stream, error) {
                                        if error.connection_ended() {
                                            break Ok(EndReason::ConnectionEnded);
                                        }
                                        break Err(error.into());
                                    }
                                    continue;
                                }
                            }
                        }
                    }
                }
                match frame {
                    Ok(frame) => match send_frame(
                        stream,
                        &if control.is_some() {
                            let mut tagged = Vec::with_capacity(frame.len() + 1);
                            tagged.push(b'V');
                            tagged.extend_from_slice(&frame);
                            tagged
                        } else {
                            frame
                        },
                    ) {
                        Ok(()) => {}
                        Err(error) if error.connection_ended() => {
                            break Ok(EndReason::ConnectionEnded)
                        }
                        Err(error) => break Err(error.into()),
                    },
                    Err(error) => break Err(error),
                }
            }
        };
        capture_stop.store(true, Ordering::SeqCst);
        if worker.join().is_err() {
            return Err("El capturador de pantalla terminó inesperadamente".into());
        }
        result
    })
}

fn start_host(
    ip: Ipv4Addr,
    monitor: u32,
    stop: &AtomicBool,
    active_socket: &Mutex<Option<TcpStream>>,
    tx: &mpsc::Sender<Event>,
    ctx: &egui::Context,
    capture: fn(u32) -> Result<Vec<u8>, String>,
    enumerate: fn() -> Result<Vec<capture::MonitorInfo>, String>,
    commands: mpsc::Receiver<Command>,
    clipboard_factory: Option<clipboard::Factory>,
) -> Result<EndReason, String> {
    if !permitted_ip(ip.into()) {
        return Err("La dirección seleccionada no es local, LAN o Tailscale".into());
    }
    let listener =
        TcpListener::bind((ip, 0)).map_err(|e| format!("No se pudo abrir el puerto: {e}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("No se pudo configurar el puerto: {e}"))?;
    let address = listener.local_addr().map_err(|e| e.to_string())?;
    let cert = rcgen::generate_simple_self_signed(vec!["127desk.local".into()])
        .map_err(|e| format!("No se pudo generar el certificado: {e}"))?;
    let certificate = cert.cert.der().to_vec();
    let config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("No se pudo configurar TLS: {e}"))?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(certificate.clone())],
                PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der()).into(),
            )
            .map_err(|e| format!("No se pudo configurar TLS: {e}"))?;
    let token = Uuid::new_v4();
    let invite = Invite {
        version: 7,
        address,
        certificate,
        token,
    };
    let encoded = encode_invite(&invite)?;
    emit(tx, ctx, Event::Listening(encoded))?;
    while !stop.load(Ordering::SeqCst) {
        let (socket, peer) = match listener.accept() {
            Ok(connection) => connection,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(error) => return Err(format!("Error al aceptar conexión: {error}")),
        };
        configure_socket(&socket)?;
        *active_socket
            .lock()
            .map_err(|_| "Error interno de conexión")? =
            Some(socket.try_clone().map_err(|e| e.to_string())?);
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let mut stream = StreamOwned::new(
            ServerConnection::new(Arc::new(config.clone())).map_err(|e| e.to_string())?,
            socket,
        );
        let received = match receive_frame(&mut stream, 16) {
            Ok(value) => value,
            Err(error) => {
                *active_socket
                    .lock()
                    .map_err(|_| "Error interno de conexión")? = None;
                emit(
                    tx,
                    ctx,
                    Event::Status(format!("Conexión rechazada: {error}")),
                )?;
                continue;
            }
        };
        if received.len() != 16 || received.ct_eq(token.as_bytes()).unwrap_u8() != 1 {
            *active_socket
                .lock()
                .map_err(|_| "Error interno de conexión")? = None;
            emit(tx, ctx, Event::Status("Invitación incorrecta".into()))?;
            continue;
        }
        let (reply_tx, reply_rx) = mpsc::channel();
        emit(
            tx,
            ctx,
            Event::Request {
                peer,
                reply: reply_tx,
            },
        )?;
        let deadline = Instant::now() + Duration::from_secs(60);
        stream
            .sock
            .set_read_timeout(Some(Duration::from_millis(200)))
            .map_err(|error| format!("No se pudo configurar la conexión: {error}"))?;
        let approval: Result<Option<Approval>, String> = loop {
            if stop.load(Ordering::SeqCst) || Instant::now() >= deadline {
                break Ok(Some(false.into()));
            }
            match reply_rx.try_recv() {
                Ok(answer) => break Ok(Some(answer)),
                Err(mpsc::TryRecvError::Disconnected) => break Ok(Some(false.into())),
                Err(mpsc::TryRecvError::Empty) => {}
            }
            match stream.read(&mut [0u8; 1]) {
                Ok(0) => break Ok(None),
                Ok(_) => {
                    break Err("Se recibieron datos inesperados durante la autorización".into())
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(error) => {
                    let error = FrameError::Io("recepción", error);
                    if error.connection_ended() {
                        break Ok(None);
                    }
                    break Err(error.into());
                }
            }
        };
        drop(reply_rx);
        emit(tx, ctx, Event::RequestEnded)?;
        stream
            .sock
            .set_read_timeout(Some(IO_TIMEOUT))
            .map_err(|error| format!("No se pudo configurar la conexión: {error}"))?;
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Some(approval) = approval? else {
            *active_socket
                .lock()
                .map_err(|_| "Error interno de conexión")? = None;
            emit(
                tx,
                ctx,
                Event::Status("Solicitud cancelada; esperando conexión".into()),
            )?;
            continue;
        };
        if let Err(error) = send_frame(&mut stream, if approval.accepted { b"yes" } else { b"no" })
        {
            if error.connection_ended() {
                *active_socket
                    .lock()
                    .map_err(|_| "Error interno de conexión")? = None;
                emit(
                    tx,
                    ctx,
                    Event::Status("Solicitud cancelada; esperando conexión".into()),
                )?;
                continue;
            }
            return Err(error.into());
        }
        if !approval.accepted {
            *active_socket
                .lock()
                .map_err(|_| "Error interno de conexión")? = None;
            emit(tx, ctx, Event::Status("Solicitud rechazada".into()))?;
            continue;
        }
        if let Err(error) = send_frame(
            &mut stream,
            &[u8::from(approval.clipboard)
                | (u8::from(approval.mouse) << 1)
                | (u8::from(approval.keyboard) << 2)],
        ) {
            if error.connection_ended() {
                return Ok(EndReason::ConnectionEnded);
            }
            return Err(error.into());
        }
        stream
            .sock
            .set_read_timeout(Some(Duration::from_millis(5)))
            .map_err(|error| format!("No se pudo configurar la conexión: {error}"))?;
        emit(
            tx,
            ctx,
            Event::Sharing {
                peer,
                clipboard: approval.clipboard,
            },
        )?;
        emit(tx, ctx, Event::MouseAuthorized(approval.mouse))?;
        emit(tx, ctx, Event::KeyboardAuthorized(approval.keyboard))?;
        emit(tx, ctx, Event::FeaturesAvailable)?;
        let mut control = Control {
            commands,
            reader: FrameReader::default(),
            authorized: approval.clipboard,
            local_permission: approval.clipboard,
            peer_permission: false,
            viewer: false,
            extra: Some(extra::Extra::new(
                false,
                approval.mouse,
                approval.keyboard,
                monitor,
            )),
            clipboard_factory,
            clipboard_sync: None,
            monitors: Some(MonitorSession::Host {
                active: monitor,
                pending: None,
                allowed: approval.switch_monitor,
                enumerate,
            }),
        };
        return stream_screen(
            &mut stream,
            monitor,
            stop,
            capture,
            Some((&mut control, tx, ctx)),
        );
    }
    Ok(EndReason::Local)
}

fn start_unattended(
    config: unattended::Config,
    monitor: u32,
    stop: &AtomicBool,
    active_socket: &Mutex<Option<TcpStream>>,
    tx: &mpsc::Sender<Event>,
    ctx: &egui::Context,
    capture: fn(u32) -> Result<Vec<u8>, String>,
    enumerate: fn() -> Result<Vec<capture::MonitorInfo>, String>,
    mut commands: mpsc::Receiver<Command>,
    clipboard_factory: Option<clipboard::Factory>,
) -> Result<EndReason, String> {
    if !permitted_ip((*config.address.ip()).into()) {
        return Err("La dirección seleccionada no es local, LAN o Tailscale".into());
    }
    if !config.download_dir.is_dir() {
        return Err("La carpeta para recibir archivos ya no está disponible".into());
    }
    let listener = TcpListener::bind(config.address)
        .map_err(|error| format!("No se pudo abrir el puerto persistente: {error}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let tls =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|error| format!("No se pudo configurar TLS: {error}"))?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(config.certificate.clone())],
                PrivatePkcs8KeyDer::from(config.private_key.clone()).into(),
            )
            .map_err(|error| format!("Identidad TLS persistente inválida: {error}"))?;
    let invitation = encode_invite(&Invite {
        version: 8,
        address: config.address.into(),
        certificate: config.certificate.clone(),
        token: config.token,
    })?;
    emit(tx, ctx, Event::Listening(invitation))?;
    let mut limit = LoginLimit::default();
    while !stop.load(Ordering::SeqCst) {
        let (socket, peer) = match listener.accept() {
            Ok(connection) => connection,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(error) => return Err(format!("Error al aceptar conexión: {error}")),
        };
        if limit.blocked(Instant::now()) {
            drop(socket);
            continue;
        }
        if let Err(error) = configure_socket(&socket) {
            emit(
                tx,
                ctx,
                Event::Status(format!("Conexión rechazada: {error}")),
            )?;
            continue;
        }
        *active_socket
            .lock()
            .map_err(|_| "Error interno de conexión")? =
            Some(socket.try_clone().map_err(|error| error.to_string())?);
        let mut stream = StreamOwned::new(
            ServerConnection::new(Arc::new(tls.clone())).map_err(|error| error.to_string())?,
            socket,
        );
        let authenticated = (|| -> Result<bool, String> {
            let token = receive_frame(&mut stream, 16).map_err(String::from)?;
            if token.len() != 16 || token.ct_eq(config.token.as_bytes()).unwrap_u8() != 1 {
                return Ok(false);
            }
            let password = Zeroizing::new(receive_frame(&mut stream, 256).map_err(String::from)?);
            config.verify_password(&password)
        })();
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let valid = match authenticated {
            Ok(valid) => valid,
            Err(error) => {
                emit(
                    tx,
                    ctx,
                    Event::Status(format!("Conexión rechazada: {error}")),
                )?;
                false
            }
        };
        if !valid {
            if let Err(error) = send_frame(&mut stream, b"no") {
                eprintln!("No se pudo notificar el rechazo: {error}");
            }
            if limit.failed(Instant::now()) {
                emit(
                    tx,
                    ctx,
                    Event::Status(
                        "Demasiados intentos; acceso bloqueado durante 60 segundos".into(),
                    ),
                )?;
            } else {
                emit(tx, ctx, Event::Status("Autenticación rechazada".into()))?;
            }
            *active_socket
                .lock()
                .map_err(|_| "Error interno de conexión")? = None;
            continue;
        }
        limit.succeeded();
        if let Err(error) =
            send_frame(&mut stream, b"yes").and_then(|_| send_frame(&mut stream, &[7]))
        {
            emit(
                tx,
                ctx,
                Event::Status(format!("Conexión interrumpida: {error}")),
            )?;
            *active_socket
                .lock()
                .map_err(|_| "Error interno de conexión")? = None;
            continue;
        }
        stream
            .sock
            .set_read_timeout(Some(Duration::from_millis(5)))
            .map_err(|error| format!("No se pudo configurar la conexión: {error}"))?;
        emit(
            tx,
            ctx,
            Event::Sharing {
                peer,
                clipboard: true,
            },
        )?;
        emit(tx, ctx, Event::MouseAuthorized(true))?;
        emit(tx, ctx, Event::KeyboardAuthorized(true))?;
        emit(tx, ctx, Event::FeaturesAvailable)?;
        let mut extra = extra::Extra::new(false, true, true, monitor);
        extra.set_automatic_directory(config.download_dir.clone());
        let mut control = Control {
            commands,
            reader: FrameReader::default(),
            authorized: true,
            local_permission: true,
            peer_permission: false,
            viewer: false,
            extra: Some(extra),
            clipboard_factory: clipboard_factory.clone(),
            clipboard_sync: None,
            monitors: Some(MonitorSession::Host {
                active: monitor,
                pending: None,
                allowed: true,
                enumerate,
            }),
        };
        let result = stream_screen(
            &mut stream,
            monitor,
            stop,
            capture,
            Some((&mut control, tx, ctx)),
        );
        commands = control.commands;
        while commands.try_recv().is_ok() {}
        *active_socket
            .lock()
            .map_err(|_| "Error interno de conexión")? = None;
        if stop.load(Ordering::SeqCst) {
            break;
        }
        emit(tx, ctx, Event::HostReady)?;
        if let Err(error) = result {
            emit(
                tx,
                ctx,
                Event::FeatureError(format!("Sesión terminada: {error}")),
            )?;
        }
        emit(
            tx,
            ctx,
            Event::Status("Sesión terminada; esperando conexión".into()),
        )?;
    }
    Ok(EndReason::Local)
}

pub(crate) fn host_unattended(
    config: unattended::Config,
    monitor: u32,
    tx: mpsc::Sender<Event>,
    ctx: egui::Context,
) -> Handle {
    host_unattended_with_clipboard(
        config,
        monitor,
        tx,
        ctx,
        picture,
        capture::monitors,
        Some(clipboard::system()),
    )
}

#[cfg(test)]
fn host_unattended_with_capture(
    config: unattended::Config,
    monitor: u32,
    tx: mpsc::Sender<Event>,
    ctx: egui::Context,
    capture: fn(u32) -> Result<Vec<u8>, String>,
) -> Handle {
    host_unattended_with_clipboard(config, monitor, tx, ctx, capture, test_monitors, None)
}

fn host_unattended_with_clipboard(
    config: unattended::Config,
    monitor: u32,
    tx: mpsc::Sender<Event>,
    ctx: egui::Context,
    capture: fn(u32) -> Result<Vec<u8>, String>,
    enumerate: fn() -> Result<Vec<capture::MonitorInfo>, String>,
    clipboard_factory: Option<clipboard::Factory>,
) -> Handle {
    let stop = Arc::new(AtomicBool::new(false));
    let socket = Arc::new(Mutex::new(None));
    let flag = stop.clone();
    let active_socket = socket.clone();
    let (commands_tx, commands_rx) = mpsc::sync_channel(16);
    thread::spawn(move || {
        let result = start_unattended(
            config,
            monitor,
            &flag,
            &active_socket,
            &tx,
            &ctx,
            capture,
            enumerate,
            commands_rx,
            clipboard_factory,
        );
        let result = if flag.load(Ordering::SeqCst) {
            Ok(EndReason::Local)
        } else {
            result
        };
        let _ = emit(&tx, &ctx, Event::Finished(result));
    });
    Handle {
        stop,
        socket,
        commands: commands_tx,
    }
}

pub fn host(ip: Ipv4Addr, monitor: u32, tx: mpsc::Sender<Event>, ctx: egui::Context) -> Handle {
    host_with_clipboard(
        ip,
        monitor,
        tx,
        ctx,
        picture,
        capture::monitors,
        Some(clipboard::system()),
    )
}

#[cfg(test)]
fn test_monitors() -> Result<Vec<capture::MonitorInfo>, String> {
    Ok(vec![capture::MonitorInfo {
        id: 0,
        name: "Pantalla de prueba".into(),
    }])
}

#[cfg(test)]
fn host_with_capture(
    ip: Ipv4Addr,
    monitor: u32,
    tx: mpsc::Sender<Event>,
    ctx: egui::Context,
    capture: fn(u32) -> Result<Vec<u8>, String>,
) -> Handle {
    host_with_clipboard(ip, monitor, tx, ctx, capture, test_monitors, None)
}

fn host_with_clipboard(
    ip: Ipv4Addr,
    monitor: u32,
    tx: mpsc::Sender<Event>,
    ctx: egui::Context,
    capture: fn(u32) -> Result<Vec<u8>, String>,
    enumerate: fn() -> Result<Vec<capture::MonitorInfo>, String>,
    clipboard_factory: Option<clipboard::Factory>,
) -> Handle {
    let stop = Arc::new(AtomicBool::new(false));
    let socket = Arc::new(Mutex::new(None));
    let flag = stop.clone();
    let active_socket = socket.clone();
    let (commands_tx, commands_rx) = mpsc::sync_channel(16);
    thread::spawn(move || {
        let result = start_host(
            ip,
            monitor,
            &flag,
            &active_socket,
            &tx,
            &ctx,
            capture,
            enumerate,
            commands_rx,
            clipboard_factory,
        );
        let result = if flag.load(Ordering::SeqCst) {
            Ok(EndReason::Local)
        } else {
            result
        };
        let _ = emit(&tx, &ctx, Event::Finished(result));
    });
    Handle {
        stop,
        socket,
        commands: commands_tx,
    }
}

fn start_viewer(
    encoded: &str,
    password: &str,
    stop: &AtomicBool,
    active_socket: &Mutex<Option<TcpStream>>,
    tx: &mpsc::Sender<Event>,
    frames: &LatestFrame,
    ctx: &egui::Context,
    commands: mpsc::Receiver<Command>,
    clipboard_factory: Option<clipboard::Factory>,
) -> Result<EndReason, String> {
    let invite = parse_invite(encoded)?;
    let version = invite.version;
    if matches!(version, 6 | 8) && (password.is_empty() || password.len() > 256) {
        return Err("Introduce la contraseña de acceso desatendido".into());
    }
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(invite.certificate))
        .map_err(|e| format!("Certificado inválido: {e}"))?;
    let config =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("No se pudo configurar TLS: {e}"))?
            .with_root_certificates(roots)
            .with_no_client_auth();
    let socket = TcpStream::connect_timeout(&invite.address, IO_TIMEOUT)
        .map_err(|e| format!("No se pudo conectar: {e}"))?;
    configure_socket(&socket)?;
    *active_socket
        .lock()
        .map_err(|_| "Error interno de conexión")? =
        Some(socket.try_clone().map_err(|e| e.to_string())?);
    if stop.load(Ordering::SeqCst) {
        return Ok(EndReason::Local);
    }
    let server = ServerName::try_from("127desk.local").map_err(|e| e.to_string())?;
    let mut stream = StreamOwned::new(
        ClientConnection::new(Arc::new(config), server).map_err(|e| e.to_string())?,
        socket,
    );
    send_frame(&mut stream, invite.token.as_bytes())?;
    if matches!(version, 6 | 8) {
        send_frame(&mut stream, password.as_bytes())?;
    }
    emit(
        tx,
        ctx,
        Event::Status("Esperando autorización del anfitrión".into()),
    )?;
    stream
        .sock
        .set_read_timeout(Some(Duration::from_millis(200)))
        .map_err(|e| e.to_string())?;
    let response = match receive_until(&mut stream, stop, 3, Duration::from_secs(65)) {
        Ok(Some(response)) => response,
        Ok(None) => return Ok(EndReason::Local),
        Err(error) if error.connection_ended() => return Ok(EndReason::ConnectionEnded),
        Err(error) => return Err(error.into()),
    };
    if response != b"yes" {
        return Err(if matches!(version, 6 | 8) {
            "La invitación o contraseña fue rechazada".into()
        } else {
            "El anfitrión rechazó la conexión".into()
        });
    }
    let mut control = if version >= 3 {
        let flags = match receive_until(&mut stream, stop, 1, IO_TIMEOUT) {
            Ok(Some(flags)) => flags,
            Ok(None) => return Ok(EndReason::Local),
            Err(error) if error.connection_ended() => return Ok(EndReason::ConnectionEnded),
            Err(error) => return Err(error.into()),
        };
        let flags = match flags.as_slice() {
            [flags]
                if *flags
                    <= if version == 3 {
                        1
                    } else if version == 4 {
                        3
                    } else {
                        7
                    } =>
            {
                *flags
            }
            _ => return Err("Permisos de sesión inválidos".into()),
        };
        let authorized = flags & 1 != 0;
        if version >= 4 {
            emit(tx, ctx, Event::MouseAuthorized(flags & 2 != 0))?;
            emit(tx, ctx, Event::FeaturesAvailable)?;
        }
        if version >= 5 {
            emit(tx, ctx, Event::KeyboardAuthorized(flags & 4 != 0))?;
        }
        emit(tx, ctx, Event::ClipboardAuthorized(authorized))?;
        if authorized {
            send_frame(&mut stream, &[b'P', 1]).map_err(String::from)?;
            emit(tx, ctx, Event::ClipboardAvailable(true))?;
        }
        if version >= 7 {
            send_frame(&mut stream, b"L").map_err(String::from)?;
        }
        if matches!(version, 6 | 8) {
            emit(tx, ctx, Event::UnattendedSession)?;
        }
        Some(Control {
            commands,
            reader: FrameReader::default(),
            authorized,
            local_permission: authorized,
            peer_permission: authorized,
            viewer: true,
            extra: (version >= 4)
                .then(|| extra::Extra::new(true, flags & 2 != 0, flags & 4 != 0, 0)),
            clipboard_factory,
            clipboard_sync: None,
            monitors: (version >= 7).then_some(MonitorSession::Viewer {
                pending: None,
                listing: true,
            }),
        })
    } else {
        None
    };
    stream
        .sock
        .set_read_timeout(Some(if control.is_some() {
            Duration::from_millis(5)
        } else {
            IO_TIMEOUT
        }))
        .map_err(|e| e.to_string())?;
    emit(
        tx,
        ctx,
        Event::Status(if control.is_some() {
            "Conectado".into()
        } else {
            "Conectado: solo visualización".into()
        }),
    )?;
    while !stop.load(Ordering::SeqCst) {
        let jpeg = if let Some(control) = &mut control {
            match control.tick(&mut stream, tx, ctx) {
                Ok(Some(jpeg)) => jpeg,
                Ok(None) => continue,
                Err(error) if error.connection_ended() => return Ok(EndReason::ConnectionEnded),
                Err(error) => return Err(error.into()),
            }
        } else {
            match receive_frame(&mut stream, MAX_FRAME) {
                Ok(jpeg) => jpeg,
                Err(error) if error.connection_ended() => return Ok(EndReason::ConnectionEnded),
                Err(error) => return Err(error.into()),
            }
        };
        let mut reader = ImageReader::with_format(Cursor::new(jpeg), image::ImageFormat::Jpeg);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(1280);
        limits.max_image_height = Some(720);
        limits.max_alloc = Some(16 * 1024 * 1024);
        reader.limits(limits);
        let image = reader
            .decode()
            .map_err(|e| format!("Imagen remota inválida: {e}"))?
            .to_rgba8();
        let frame = egui::ColorImage::from_rgba_unmultiplied(
            [image.width() as usize, image.height() as usize],
            image.as_raw(),
        );
        frames.put(frame)?;
        ctx.request_repaint();
    }
    Ok(EndReason::Local)
}

#[cfg(test)]
pub fn viewer(
    encoded: String,
    tx: mpsc::Sender<Event>,
    frames: LatestFrame,
    ctx: egui::Context,
) -> Handle {
    viewer_with_clipboard(encoded, String::new(), tx, frames, ctx, None)
}

pub(crate) fn viewer_with_password(
    encoded: String,
    password: String,
    tx: mpsc::Sender<Event>,
    frames: LatestFrame,
    ctx: egui::Context,
) -> Handle {
    viewer_with_clipboard(
        encoded,
        password,
        tx,
        frames,
        ctx,
        Some(clipboard::system()),
    )
}

fn viewer_with_clipboard(
    encoded: String,
    password: String,
    tx: mpsc::Sender<Event>,
    frames: LatestFrame,
    ctx: egui::Context,
    clipboard_factory: Option<clipboard::Factory>,
) -> Handle {
    let password = Zeroizing::new(password);
    let stop = Arc::new(AtomicBool::new(false));
    let socket = Arc::new(Mutex::new(None));
    let flag = stop.clone();
    let active_socket = socket.clone();
    let (commands_tx, commands_rx) = mpsc::sync_channel(16);
    thread::spawn(move || {
        let result = start_viewer(
            &encoded,
            &password,
            &flag,
            &active_socket,
            &tx,
            &frames,
            &ctx,
            commands_rx,
            clipboard_factory,
        );
        let result = if flag.load(Ordering::SeqCst) {
            Ok(EndReason::Local)
        } else {
            result
        };
        let _ = emit(&tx, &ctx, Event::Finished(result));
    });
    Handle {
        stop,
        socket,
        commands: commands_tx,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewer_with_password(
        encoded: String,
        password: String,
        tx: mpsc::Sender<Event>,
        frames: LatestFrame,
        ctx: egui::Context,
    ) -> Handle {
        viewer_with_clipboard(encoded, password, tx, frames, ctx, None)
    }

    #[test]
    fn login_limit_blocks_after_five_failures_and_expires() {
        let now = Instant::now();
        let mut limit = LoginLimit::default();
        for _ in 0..4 {
            assert!(!limit.failed(now));
            assert!(!limit.blocked(now));
        }
        assert!(limit.failed(now));
        assert!(limit.blocked(now + Duration::from_secs(59)));
        assert!(!limit.blocked(now + Duration::from_secs(60)));
        assert!(!limit.failed(now + Duration::from_secs(60)));
        limit.succeeded();
        assert!(!limit.blocked(now + Duration::from_secs(61)));
    }

    #[test]
    fn rejects_public_and_malformed_invitations() {
        assert!(parse_invite("not an invitation").is_err());
        assert!(parse_invite(&"a".repeat(MAX_INVITE + 1)).is_err());
        assert!(!permitted_ip("8.8.8.8".parse().unwrap()));
        assert!(permitted_ip("100.64.0.1".parse().unwrap()));
        assert!(permitted_ip("192.168.1.1".parse().unwrap()));
    }

    #[test]
    fn addresses_prefer_lan_over_tailscale_and_loopback() {
        let mut addresses = [
            Ipv4Addr::LOCALHOST,
            "100.64.0.5".parse().unwrap(),
            "192.168.1.3".parse().unwrap(),
        ];
        sort_addresses(&mut addresses);
        assert_eq!(addresses[0], Ipv4Addr::new(192, 168, 1, 3));
        assert_eq!(addresses[1], Ipv4Addr::new(100, 64, 0, 5));
        assert_eq!(addresses[2], Ipv4Addr::LOCALHOST);
    }

    #[test]
    fn compact_invitations_round_trip_and_reject_truncation() {
        let invite = Invite {
            version: 2,
            address: "192.168.1.42:1234".parse().unwrap(),
            certificate: vec![42; 256],
            token: Uuid::new_v4(),
        };
        for version in 2..=8 {
            let candidate = Invite {
                version,
                address: invite.address,
                certificate: invite.certificate.clone(),
                token: invite.token,
            };
            let decoded = parse_invite(&encode_invite(&candidate).unwrap()).unwrap();
            assert_eq!(decoded.version, version);
            assert_eq!(decoded.token, invite.token);
        }
        let encoded = encode_invite(&invite).unwrap();
        let decoded = parse_invite(&encoded).unwrap();
        assert_eq!(decoded.address, invite.address);
        assert_eq!(decoded.certificate, invite.certificate);
        assert_eq!(decoded.token, invite.token);
        assert!(parse_invite(&encoded[..encoded.len() - 3]).is_err());
        let legacy = Invite {
            version: 1,
            ..invite
        };
        let legacy_code = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&legacy).unwrap());
        assert_eq!(parse_invite(&legacy_code).unwrap().token, legacy.token);
        assert!(encoded.len() < legacy_code.len());
    }

    #[test]
    fn frame_length_is_bounded() {
        assert!(receive_frame(
            &mut Cursor::new((MAX_FRAME as u32 + 1).to_be_bytes()),
            MAX_FRAME
        )
        .is_err());
        assert!(receive_frame(&mut Cursor::new([0, 0, 0, 0]), MAX_FRAME).is_err());
    }

    #[test]
    fn rejection_never_starts_screen_stream() {
        let ctx = egui::Context::default();
        let (host_tx, host_rx) = mpsc::channel();
        let host_handle = host(Ipv4Addr::LOCALHOST, 0, host_tx, ctx.clone());
        let invitation = match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Listening(value) => value,
            _ => panic!("Se esperaba la invitación"),
        };
        let (viewer_tx, viewer_rx) = mpsc::channel();
        let frames_rx = LatestFrame::default();
        let viewer_handle = viewer(invitation, viewer_tx, frames_rx.clone(), ctx);
        match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Request { reply, .. } => reply.send(false.into()).unwrap(),
            _ => panic!("Se esperaba una solicitud"),
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match viewer_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Event::Finished(Err(error))) => {
                    assert!(error.contains("rechazó"));
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
                Err(error) => panic!("No se recibió el rechazo: {error}"),
                _ => {}
            }
        }
        assert!(frames_rx.take().unwrap().is_none());
        viewer_handle.cancel();
        host_handle.cancel();
    }

    #[test]
    fn modified_certificate_is_rejected() {
        let ctx = egui::Context::default();
        let (host_tx, host_rx) = mpsc::channel();
        let host_handle = host(Ipv4Addr::LOCALHOST, 0, host_tx, ctx.clone());
        let invitation = match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Listening(value) => value,
            _ => panic!("Se esperaba la invitación"),
        };
        let mut invite = parse_invite(&invitation).unwrap();
        invite.certificate = rcgen::generate_simple_self_signed(vec!["127desk.local".into()])
            .unwrap()
            .cert
            .der()
            .to_vec();
        let modified = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&invite).unwrap());
        let (viewer_tx, viewer_rx) = mpsc::channel();
        let viewer_handle = viewer(modified, viewer_tx, LatestFrame::default(), ctx);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match viewer_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Event::Finished(Err(_))) => break,
                Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
                Err(error) => panic!("No se detectó el certificado incorrecto: {error}"),
                _ => {}
            }
        }
        assert!(!matches!(host_rx.try_recv(), Ok(Event::Request { .. })));
        viewer_handle.cancel();
        host_handle.cancel();
    }

    fn test_picture(_: u32) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        JpegEncoder::new(&mut bytes)
            .encode_image(&image::DynamicImage::new_rgb8(2, 2))
            .map_err(|error| error.to_string())?;
        Ok(bytes)
    }

    fn switch_test_monitors() -> Result<Vec<capture::MonitorInfo>, String> {
        Ok(vec![
            capture::MonitorInfo {
                id: 0,
                name: "Principal".into(),
            },
            capture::MonitorInfo {
                id: 1,
                name: "Secundaria".into(),
            },
            capture::MonitorInfo {
                id: 2,
                name: "Desconectada".into(),
            },
        ])
    }

    fn switch_test_picture(id: u32) -> Result<Vec<u8>, String> {
        let pixel = match id {
            0 => image::Rgb([240, 0, 0]),
            1 => image::Rgb([0, 0, 240]),
            _ => return Err("La pantalla ya no está disponible".into()),
        };
        let image = image::RgbImage::from_pixel(8, 8, pixel);
        let mut bytes = Vec::new();
        JpegEncoder::new_with_quality(&mut bytes, 90)
            .encode_image(&image)
            .map_err(|error| error.to_string())?;
        Ok(bytes)
    }

    fn assert_frame_color(frames: &LatestFrame, blue: bool) {
        let frame = frames.recv_timeout(Duration::from_secs(10)).unwrap();
        let pixel = frame.pixels[0];
        if blue {
            assert!(pixel.b() > 200 && pixel.r() < 30, "imagen: {pixel:?}");
        } else {
            assert!(pixel.r() > 200 && pixel.b() < 30, "imagen: {pixel:?}");
        }
    }

    #[test]
    fn monitor_switches_after_permission_and_recovers_from_invalid_screens() {
        let ctx = egui::Context::default();
        let (host_tx, host_rx) = mpsc::channel();
        let host = host_with_clipboard(
            Ipv4Addr::LOCALHOST,
            0,
            host_tx,
            ctx.clone(),
            switch_test_picture,
            switch_test_monitors,
            None,
        );
        let invitation = match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Listening(value) => value,
            _ => panic!("Se esperaba la invitación"),
        };
        let (viewer_tx, viewer_rx) = mpsc::channel();
        let frames = LatestFrame::default();
        let viewer = viewer(invitation, viewer_tx, frames.clone(), ctx);
        match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Request { reply, .. } => reply
                .send(Approval {
                    accepted: true,
                    switch_monitor: true,
                    ..Default::default()
                })
                .unwrap(),
            _ => panic!("Se esperaba una solicitud"),
        }
        wait_for_event(
            &viewer_rx,
            |event| matches!(event, Event::RemoteMonitors { monitors, active: 0 } if monitors.len() == 3),
        );
        assert_frame_color(&frames, false);

        viewer.select_monitor(1).unwrap();
        wait_for_event(&viewer_rx, |event| {
            matches!(event, Event::MonitorChanged(1))
        });
        frames.take().unwrap();
        assert_frame_color(&frames, true);
        viewer.list_monitors().unwrap();
        wait_for_event(
            &viewer_rx,
            |event| matches!(event, Event::RemoteMonitors { monitors, active: 1 } if monitors.len() == 3),
        );

        for id in [99, 2] {
            viewer.select_monitor(id).unwrap();
            wait_for_event(&viewer_rx, |event| matches!(event, Event::MonitorError(_)));
            frames.take().unwrap();
            assert_frame_color(&frames, true);
        }
        viewer.select_monitor(0).unwrap();
        wait_for_event(&viewer_rx, |event| {
            matches!(event, Event::MonitorChanged(0))
        });
        frames.take().unwrap();
        assert_frame_color(&frames, false);
        viewer.cancel();
        host.cancel();
    }

    #[test]
    fn monitor_list_rejects_duplicate_ids_and_missing_active_screen() {
        let list = MonitorList {
            active: 4,
            monitors: vec![capture::MonitorInfo {
                id: 1,
                name: "Pantalla".into(),
            }],
        };
        assert!(list.validate().is_err());
        let list = MonitorList {
            active: 1,
            monitors: vec![
                capture::MonitorInfo {
                    id: 1,
                    name: "Una".into(),
                },
                capture::MonitorInfo {
                    id: 1,
                    name: "Otra".into(),
                },
            ],
        };
        assert!(list.validate().is_err());
    }

    #[test]
    fn monitor_switch_is_denied_without_host_permission() {
        let ctx = egui::Context::default();
        let (host_tx, host_rx) = mpsc::channel();
        let host = host_with_clipboard(
            Ipv4Addr::LOCALHOST,
            0,
            host_tx,
            ctx.clone(),
            switch_test_picture,
            switch_test_monitors,
            None,
        );
        let invitation = match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Listening(value) => value,
            _ => panic!("Se esperaba la invitación"),
        };
        let (viewer_tx, viewer_rx) = mpsc::channel();
        let frames = LatestFrame::default();
        let viewer = viewer(invitation, viewer_tx, frames.clone(), ctx);
        match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Request { reply, .. } => reply.send(true.into()).unwrap(),
            _ => panic!("Se esperaba una solicitud"),
        }
        wait_for_event(
            &viewer_rx,
            |event| matches!(event, Event::MonitorError(error) if error.contains("no permitió")),
        );
        viewer.select_monitor(1).unwrap();
        wait_for_event(
            &viewer_rx,
            |event| matches!(event, Event::MonitorError(error) if error.contains("no permitió")),
        );
        assert_frame_color(&frames, false);
        viewer.cancel();
        host.cancel();
    }

    #[test]
    fn unattended_monitor_switch_keeps_legacy_invitations_usable() {
        let root = std::env::temp_dir().join(format!("127desk-test-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let password = "contraseña de prueba segura";
        let config = unattended::Config::create(
            Ipv4Addr::LOCALHOST,
            "Principal".into(),
            root.clone(),
            password,
        )
        .unwrap();
        let ctx = egui::Context::default();
        let (host_tx, host_rx) = mpsc::channel();
        let host = host_unattended_with_clipboard(
            config,
            0,
            host_tx,
            ctx.clone(),
            switch_test_picture,
            switch_test_monitors,
            None,
        );
        let invitation = match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Listening(value) => value,
            _ => panic!("Se esperaba la invitación persistente"),
        };
        let (viewer_tx, viewer_rx) = mpsc::channel();
        let frames = LatestFrame::default();
        let viewer = viewer_with_password(
            invitation.clone(),
            password.into(),
            viewer_tx,
            frames.clone(),
            ctx.clone(),
        );
        wait_for_event(
            &viewer_rx,
            |event| matches!(event, Event::RemoteMonitors { monitors, active: 0 } if monitors.len() == 3),
        );
        viewer.select_monitor(1).unwrap();
        wait_for_event(&viewer_rx, |event| {
            matches!(event, Event::MonitorChanged(1))
        });
        frames.take().unwrap();
        assert_frame_color(&frames, true);
        viewer.cancel();
        wait_for_event(&host_rx, |event| matches!(event, Event::HostReady));
        drop(viewer);

        let mut old_invite = parse_invite(&invitation).unwrap();
        old_invite.version = 6;
        let (viewer_tx, viewer_rx) = mpsc::channel();
        let frames = LatestFrame::default();
        let viewer = viewer_with_password(
            encode_invite(&old_invite).unwrap(),
            password.into(),
            viewer_tx,
            frames.clone(),
            ctx,
        );
        assert_frame_color(&frames, false);
        while let Ok(event) = viewer_rx.try_recv() {
            assert!(!matches!(
                event,
                Event::RemoteMonitors { .. } | Event::Finished(_)
            ));
        }
        viewer.cancel();
        host.cancel();
        std::fs::remove_dir(&root).unwrap();
    }

    fn connected_test_pair(
        clipboard: bool,
    ) -> (
        Handle,
        mpsc::Receiver<Event>,
        Handle,
        mpsc::Receiver<Event>,
        LatestFrame,
    ) {
        connected_test_pair_with_approval(Approval {
            accepted: true,
            clipboard,
            mouse: false,
            keyboard: false,
            switch_monitor: false,
        })
    }

    fn connected_test_pair_with_approval(
        approval: Approval,
    ) -> (
        Handle,
        mpsc::Receiver<Event>,
        Handle,
        mpsc::Receiver<Event>,
        LatestFrame,
    ) {
        let ctx = egui::Context::default();
        let (host_tx, host_rx) = mpsc::channel();
        let host_handle =
            host_with_capture(Ipv4Addr::LOCALHOST, 0, host_tx, ctx.clone(), test_picture);
        let invitation = match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Listening(value) => value,
            _ => panic!("Se esperaba la invitación"),
        };
        let (viewer_tx, viewer_rx) = mpsc::channel();
        let frames_rx = LatestFrame::default();
        let viewer_handle = viewer(invitation, viewer_tx, frames_rx.clone(), ctx);
        match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Request { reply, .. } => reply.send(approval).unwrap(),
            _ => panic!("Se esperaba una solicitud"),
        }
        frames_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("No se recibió la pantalla");
        (host_handle, host_rx, viewer_handle, viewer_rx, frames_rx)
    }

    fn expect_finished(receiver: &mpsc::Receiver<Event>, expected: EndReason) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match receiver.recv_timeout(remaining) {
                Ok(Event::Finished(result)) => {
                    assert_eq!(result.unwrap(), expected);
                    break;
                }
                Ok(_) => {}
                Err(error) => panic!("No terminó la sesión: {error}"),
            }
        }
    }

    fn wait_for_event(receiver: &mpsc::Receiver<Event>, predicate: impl Fn(&Event) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let event = receiver
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("No llegó el evento esperado");
            if predicate(&event) {
                return;
            }
            if let Event::Finished(result) = event {
                panic!("La sesión terminó: {result:?}");
            }
        }
    }

    #[test]
    fn keyboard_permission_is_negotiated_and_can_be_revoked() {
        let approval = Approval {
            accepted: true,
            keyboard: true,
            ..Default::default()
        };
        let (host, host_rx, viewer, viewer_rx, _) = connected_test_pair_with_approval(approval);
        wait_for_event(&host_rx, |event| {
            matches!(event, Event::KeyboardAuthorized(true))
        });
        wait_for_event(&viewer_rx, |event| {
            matches!(event, Event::KeyboardAuthorized(true))
        });
        host.revoke_keyboard().unwrap();
        wait_for_event(&viewer_rx, |event| matches!(event, Event::KeyboardRevoked));
        viewer.keyboard_text("secret".into()).unwrap();
        wait_for_event(&viewer_rx, |event| matches!(event, Event::FeatureError(_)));
        viewer.cancel();
        host.cancel();
    }

    #[test]
    fn unattended_authentication_reconnect_and_automatic_files() {
        use std::fs;

        let root = std::env::temp_dir().join(format!("127desk-test-{}", Uuid::new_v4()));
        let received = root.join("received");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&received).unwrap();
        let source = root.join("example.txt");
        fs::write(&source, b"example").unwrap();
        let password = "una contraseña de prueba";
        let config = unattended::Config::create(
            Ipv4Addr::LOCALHOST,
            "test".into(),
            received.clone(),
            password,
        )
        .unwrap();
        let config_path = root.join("unattended.json");
        unattended::save(&config_path, &config).unwrap();
        let ctx = egui::Context::default();
        let (host_tx, host_rx) = mpsc::channel();
        let host =
            host_unattended_with_capture(config.clone(), 0, host_tx, ctx.clone(), test_picture);
        let invitation = match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Listening(value) => value,
            _ => panic!("Se esperaba la invitación persistente"),
        };
        assert_eq!(parse_invite(&invitation).unwrap().version, 8);

        let (wrong_tx, wrong_rx) = mpsc::channel();
        let wrong = viewer_with_password(
            invitation.clone(),
            "contraseña incorrecta".into(),
            wrong_tx,
            LatestFrame::default(),
            ctx.clone(),
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            match wrong_rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap()
            {
                Event::Finished(Err(error)) => {
                    assert!(error.contains("rechazada"));
                    break;
                }
                Event::Finished(other) => panic!("No se rechazó la contraseña: {other:?}"),
                _ => {}
            }
        }
        assert!(!matches!(host_rx.try_recv(), Ok(Event::Request { .. })));
        drop(wrong);

        let (viewer_tx, viewer_rx) = mpsc::channel();
        let frames = LatestFrame::default();
        let viewer = viewer_with_password(
            invitation.clone(),
            password.into(),
            viewer_tx,
            frames.clone(),
            ctx.clone(),
        );
        wait_for_event(&viewer_rx, |event| {
            matches!(event, Event::MouseAuthorized(true))
        });
        wait_for_event(&viewer_rx, |event| {
            matches!(event, Event::KeyboardAuthorized(true))
        });
        wait_for_event(&viewer_rx, |event| {
            matches!(event, Event::UnattendedSession)
        });
        wait_for_event(&host_rx, |event| {
            matches!(event, Event::ClipboardAvailable(true))
        });
        viewer.send_clipboard("texto desatendido".into()).unwrap();
        wait_for_event(
            &host_rx,
            |event| matches!(event, Event::ClipboardReceived(text) if text == "texto desatendido"),
        );
        frames.recv_timeout(Duration::from_secs(10)).unwrap();
        viewer.offer_file(source.clone()).unwrap();
        wait_for_event(
            &viewer_rx,
            |event| matches!(event, Event::TransferStatus(status) if status == "Archivo recibido por el anfitrión"),
        );
        assert_eq!(fs::read(received.join("example.txt")).unwrap(), b"example");
        viewer.offer_file(source.clone()).unwrap();
        wait_for_event(
            &viewer_rx,
            |event| matches!(event, Event::TransferStatus(status) if status == "El anfitrión rechazó el archivo"),
        );
        assert_eq!(fs::read(received.join("example.txt")).unwrap(), b"example");
        viewer.cancel();
        wait_for_event(&host_rx, |event| matches!(event, Event::HostReady));
        drop(viewer);

        let (viewer_tx, viewer_rx) = mpsc::channel();
        let viewer = viewer_with_password(
            invitation.clone(),
            password.into(),
            viewer_tx,
            LatestFrame::default(),
            ctx.clone(),
        );
        wait_for_event(&viewer_rx, |event| {
            matches!(event, Event::UnattendedSession)
        });
        viewer.cancel();
        wait_for_event(&host_rx, |event| matches!(event, Event::HostReady));
        host.cancel();
        expect_finished(&host_rx, EndReason::Local);
        drop(viewer);
        drop(host);

        let (host_tx, host_rx) = mpsc::channel();
        let restored_config = unattended::load(&config_path).unwrap().unwrap();
        let host =
            host_unattended_with_capture(restored_config, 0, host_tx, ctx.clone(), test_picture);
        let restored = match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Listening(value) => value,
            _ => panic!("No se restauró la invitación"),
        };
        assert_eq!(invitation, restored);
        let (viewer_tx, viewer_rx) = mpsc::channel();
        let viewer = viewer_with_password(
            invitation,
            password.into(),
            viewer_tx,
            LatestFrame::default(),
            ctx,
        );
        wait_for_event(&viewer_rx, |event| {
            matches!(event, Event::UnattendedSession)
        });
        viewer.cancel();
        host.cancel();
        expect_finished(&host_rx, EndReason::Local);
        fs::remove_file(received.join("example.txt")).unwrap();
        fs::remove_file(source).unwrap();
        unattended::remove(&config_path).unwrap();
        fs::remove_dir(received).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn unattended_host_blocks_repeated_bad_invitations() {
        let directory = std::env::temp_dir();
        let config = unattended::Config::create(
            Ipv4Addr::LOCALHOST,
            "test".into(),
            directory,
            "una contraseña de prueba",
        )
        .unwrap();
        let ctx = egui::Context::default();
        let (host_tx, host_rx) = mpsc::channel();
        let host = host_unattended_with_capture(config, 0, host_tx, ctx.clone(), test_picture);
        let invitation = match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Listening(value) => value,
            _ => panic!("Se esperaba la invitación persistente"),
        };
        let mut bad = parse_invite(&invitation).unwrap();
        bad.token = Uuid::new_v4();
        let bad = encode_invite(&bad).unwrap();
        for _ in 0..5 {
            let (tx, rx) = mpsc::channel();
            let viewer = viewer_with_password(
                bad.clone(),
                "una contraseña de prueba".into(),
                tx,
                LatestFrame::default(),
                ctx.clone(),
            );
            wait_for_event(&rx, |event| matches!(event, Event::Finished(_)));
            drop(viewer);
        }
        wait_for_event(
            &host_rx,
            |event| matches!(event, Event::Status(status) if status.contains("bloqueado")),
        );
        let (tx, rx) = mpsc::channel();
        let viewer = viewer_with_password(
            invitation,
            "una contraseña de prueba".into(),
            tx,
            LatestFrame::default(),
            ctx,
        );
        wait_for_event(&rx, |event| matches!(event, Event::Finished(_)));
        assert!(!matches!(host_rx.try_recv(), Ok(Event::Sharing { .. })));
        viewer.cancel();
        host.cancel();
        expect_finished(&host_rx, EndReason::Local);
    }

    #[test]
    fn file_requires_approval_and_never_overwrites() {
        use std::fs;

        let directory = std::env::temp_dir().join(format!("127desk-test-{}", Uuid::new_v4()));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.bin");
        let destination = directory.join("destination.bin");
        let content = vec![42; 100_000];
        fs::write(&source, &content).unwrap();
        let (host, host_rx, viewer, viewer_rx, _frames) = connected_test_pair(false);

        viewer.offer_file(source.clone()).unwrap();
        wait_for_event(
            &host_rx,
            |event| matches!(event, Event::FileOffer { name, size } if name == "source.bin" && *size == 100_000),
        );
        assert!(!destination.exists());
        host.file_decision(Some(destination.clone())).unwrap();
        wait_for_event(
            &viewer_rx,
            |event| matches!(event, Event::TransferStatus(status) if status == "Archivo recibido por el anfitrión"),
        );
        assert_eq!(fs::read(&destination).unwrap(), content);

        viewer.offer_file(source.clone()).unwrap();
        wait_for_event(&host_rx, |event| matches!(event, Event::FileOffer { .. }));
        host.file_decision(Some(destination.clone())).unwrap();
        wait_for_event(
            &viewer_rx,
            |event| matches!(event, Event::TransferStatus(status) if status == "El anfitrión rechazó el archivo"),
        );
        wait_for_event(
            &host_rx,
            |event| matches!(event, Event::FeatureError(error) if error.contains("sobrescriben")),
        );
        assert_eq!(fs::read(&destination).unwrap(), content);

        viewer.offer_file(source.clone()).unwrap();
        wait_for_event(&host_rx, |event| matches!(event, Event::FileOffer { .. }));
        host.file_decision(None).unwrap();
        wait_for_event(
            &viewer_rx,
            |event| matches!(event, Event::TransferStatus(status) if status == "El anfitrión rechazó el archivo"),
        );
        viewer.cancel();
        host.cancel();
        fs::remove_file(source).unwrap();
        fs::remove_file(destination).unwrap();
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn either_peer_can_disconnect_without_a_network_error() {
        let (host, host_rx, viewer, viewer_rx, _frames) = connected_test_pair(false);
        viewer.cancel();
        expect_finished(&viewer_rx, EndReason::Local);
        expect_finished(&host_rx, EndReason::ConnectionEnded);
        drop(host);

        let (host, host_rx, viewer, viewer_rx, _frames) = connected_test_pair(false);
        host.cancel();
        expect_finished(&host_rx, EndReason::Local);
        expect_finished(&viewer_rx, EndReason::ConnectionEnded);
        drop(viewer);
    }

    #[test]
    fn clipboard_is_enabled_automatically_and_legacy_viewers_can_revoke_it() {
        let (host, host_rx, viewer, viewer_rx, _frames) = connected_test_pair(true);
        let wait_for = |receiver: &mpsc::Receiver<Event>, predicate: fn(&Event) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let event = receiver
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .expect("No llegó el evento de portapapeles");
                if predicate(&event) {
                    return event;
                }
                if let Event::Finished(result) = event {
                    panic!("Sesión terminada: {result:?}");
                }
            }
        };
        wait_for(&viewer_rx, |event| {
            matches!(event, Event::ClipboardAvailable(true))
        });
        wait_for(&host_rx, |event| {
            matches!(event, Event::ClipboardAvailable(true))
        });
        viewer.send_clipboard("viewer text".into()).unwrap();
        assert!(
            matches!(wait_for(&host_rx, |event| matches!(event, Event::ClipboardReceived(_))), Event::ClipboardReceived(text) if text == "viewer text")
        );
        host.send_clipboard("host text".into()).unwrap();
        assert!(
            matches!(wait_for(&viewer_rx, |event| matches!(event, Event::ClipboardReceived(_))), Event::ClipboardReceived(text) if text == "host text")
        );
        viewer.set_clipboard_permission(false).unwrap();
        wait_for(&viewer_rx, |event| {
            matches!(event, Event::ClipboardAvailable(false))
        });
        wait_for(&host_rx, |event| {
            matches!(event, Event::ClipboardAvailable(false))
        });
        host.send_clipboard("blocked again".into()).unwrap();
        wait_for(&host_rx, |event| matches!(event, Event::FeatureError(_)));
        host.cancel();
        viewer.cancel();
    }

    #[test]
    fn clipboard_syncs_both_directions_without_echo_or_initial_overwrite() {
        use std::sync::atomic::AtomicUsize;

        struct TestClipboard {
            text: Arc<Mutex<Option<String>>>,
            reads: Arc<AtomicUsize>,
            writes: Arc<AtomicUsize>,
            fail_writes: Arc<AtomicBool>,
        }
        impl clipboard::Backend for TestClipboard {
            fn read(&mut self) -> Result<Option<String>, String> {
                self.reads.fetch_add(1, Ordering::SeqCst);
                Ok(self.text.lock().unwrap().clone())
            }

            fn write(&mut self, text: &str) -> Result<(), String> {
                if self.fail_writes.load(Ordering::SeqCst) {
                    return Err("Portapapeles ocupado".into());
                }
                *self.text.lock().unwrap() = Some(text.into());
                self.writes.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }
        fn backend(
            initial: &str,
        ) -> (
            clipboard::Factory,
            Arc<Mutex<Option<String>>>,
            Arc<AtomicUsize>,
            Arc<AtomicUsize>,
            Arc<AtomicBool>,
        ) {
            let text = Arc::new(Mutex::new(Some(initial.into())));
            let reads = Arc::new(AtomicUsize::new(0));
            let writes = Arc::new(AtomicUsize::new(0));
            let fail_writes = Arc::new(AtomicBool::new(false));
            let factory = {
                let text = text.clone();
                let reads = reads.clone();
                let writes = writes.clone();
                let fail_writes = fail_writes.clone();
                Arc::new(move || {
                    Ok(Box::new(TestClipboard {
                        text: text.clone(),
                        reads: reads.clone(),
                        writes: writes.clone(),
                        fail_writes: fail_writes.clone(),
                    }) as Box<dyn clipboard::Backend>)
                }) as clipboard::Factory
            };
            (factory, text, reads, writes, fail_writes)
        }
        fn wait_until(predicate: impl Fn() -> bool) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !predicate() {
                assert!(Instant::now() < deadline, "La sincronización no terminó");
                thread::sleep(Duration::from_millis(20));
            }
        }

        let (host_factory, host_text, host_reads, host_writes, _) = backend("host inicial");
        let (viewer_factory, viewer_text, viewer_reads, viewer_writes, viewer_fail) =
            backend("visor inicial");
        let ctx = egui::Context::default();
        let (host_tx, host_rx) = mpsc::channel();
        let host = host_with_clipboard(
            Ipv4Addr::LOCALHOST,
            0,
            host_tx,
            ctx.clone(),
            test_picture,
            test_monitors,
            Some(host_factory),
        );
        let invitation = match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Listening(value) => value,
            _ => panic!("Se esperaba la invitación"),
        };
        let (viewer_tx, viewer_rx) = mpsc::channel();
        let viewer = viewer_with_clipboard(
            invitation,
            String::new(),
            viewer_tx,
            LatestFrame::default(),
            ctx,
            Some(viewer_factory),
        );
        match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Request { reply, .. } => reply
                .send(Approval {
                    accepted: true,
                    clipboard: true,
                    ..Default::default()
                })
                .unwrap(),
            _ => panic!("Se esperaba la solicitud"),
        }
        wait_for_event(&host_rx, |event| {
            matches!(event, Event::ClipboardAvailable(true))
        });
        wait_for_event(&viewer_rx, |event| {
            matches!(event, Event::ClipboardAvailable(true))
        });
        wait_until(|| {
            host_reads.load(Ordering::SeqCst) >= 2 && viewer_reads.load(Ordering::SeqCst) >= 2
        });
        assert_eq!(host_writes.load(Ordering::SeqCst), 0);
        assert_eq!(viewer_writes.load(Ordering::SeqCst), 0);

        *host_text.lock().unwrap() = Some("copia del anfitrión".into());
        wait_until(|| viewer_text.lock().unwrap().as_deref() == Some("copia del anfitrión"));
        thread::sleep(Duration::from_millis(500));
        assert_eq!(host_writes.load(Ordering::SeqCst), 0);
        assert_eq!(viewer_writes.load(Ordering::SeqCst), 1);

        *viewer_text.lock().unwrap() = Some("copia del visor".into());
        wait_until(|| host_text.lock().unwrap().as_deref() == Some("copia del visor"));
        thread::sleep(Duration::from_millis(500));
        assert_eq!(host_writes.load(Ordering::SeqCst), 1);
        assert_eq!(viewer_writes.load(Ordering::SeqCst), 1);

        let largest = "x".repeat(MAX_CLIPBOARD);
        *host_text.lock().unwrap() = Some(largest.clone());
        wait_until(|| viewer_text.lock().unwrap().as_ref() == Some(&largest));
        *host_text.lock().unwrap() = Some("x".repeat(MAX_CLIPBOARD + 1));
        wait_for_event(
            &host_rx,
            |event| matches!(event, Event::ClipboardError(error) if error.contains("64 KiB")),
        );
        assert_eq!(viewer_text.lock().unwrap().as_ref(), Some(&largest));

        viewer_fail.store(true, Ordering::SeqCst);
        *host_text.lock().unwrap() = Some("recuperación".into());
        wait_for_event(&host_rx, |event| {
            matches!(event, Event::ClipboardAvailable(true))
        });
        wait_for_event(
            &viewer_rx,
            |event| matches!(event, Event::ClipboardError(error) if error == "Portapapeles ocupado"),
        );
        assert_eq!(viewer_text.lock().unwrap().as_ref(), Some(&largest));
        viewer_fail.store(false, Ordering::SeqCst);
        wait_until(|| viewer_text.lock().unwrap().as_deref() == Some("recuperación"));
        wait_for_event(&viewer_rx, |event| {
            matches!(event, Event::ClipboardAvailable(true))
        });

        viewer.cancel();
        expect_finished(&viewer_rx, EndReason::Local);
        expect_finished(&host_rx, EndReason::ConnectionEnded);
        *viewer_text.lock().unwrap() = Some("sin conexión".into());
        thread::sleep(Duration::from_millis(500));
        assert_eq!(host_text.lock().unwrap().as_deref(), Some("recuperación"));
        host.cancel();
    }

    #[test]
    fn clipboard_cannot_be_enabled_when_host_did_not_authorize_it() {
        let (host, _host_rx, viewer, viewer_rx, _frames) = connected_test_pair(false);
        viewer.set_clipboard_permission(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match viewer_rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap()
            {
                Event::FeatureError(_) => break,
                Event::Finished(result) => panic!("Sesión terminada: {result:?}"),
                _ => {}
            }
        }
        host.cancel();
        viewer.cancel();
    }

    #[test]
    fn fragmented_messages_preserve_data_across_timeouts() {
        struct Fragmented {
            bytes: Cursor<Vec<u8>>,
            blocked: bool,
        }

        impl Read for Fragmented {
            fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
                self.blocked = !self.blocked;
                if self.blocked {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                self.bytes.read(&mut data[..1])
            }
        }
        let mut bytes = Vec::new();
        send_frame(&mut bytes, b"hello").unwrap();
        let mut stream = Fragmented {
            bytes: Cursor::new(bytes),
            blocked: false,
        };
        let mut reader = FrameReader::default();
        let mut result = None;
        for _ in 0..30 {
            if let Some(message) = reader.poll(&mut stream).unwrap() {
                result = Some(message);
                break;
            }
        }
        assert_eq!(result.as_deref(), Some(&b"hello"[..]));
    }

    #[test]
    fn pending_response_checks_cancellation_between_timeouts() {
        struct TimedOutReader<'a>(&'a AtomicBool);
        impl Read for TimedOutReader<'_> {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                self.0.store(true, Ordering::SeqCst);
                Err(io::ErrorKind::TimedOut.into())
            }
        }
        let stop = AtomicBool::new(false);
        let result = receive_until(
            &mut TimedOutReader(&stop),
            &stop,
            3,
            Duration::from_secs(60),
        )
        .unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn unsolicited_clipboard_data_is_rejected() {
        let (commands_tx, commands) = mpsc::sync_channel(1);
        let (events, received) = mpsc::channel();
        let mut control = Control {
            commands,
            reader: FrameReader::default(),
            authorized: false,
            local_permission: false,
            peer_permission: false,
            viewer: false,
            extra: None,
            clipboard_factory: None,
            clipboard_sync: None,
            monitors: None,
        };
        let mut bytes = Vec::new();
        send_frame(&mut bytes, b"Cunwanted").unwrap();
        let mut stream = Cursor::new(bytes);
        let ctx = egui::Context::default();
        assert!(matches!(
            control.tick(&mut stream, &events, &ctx),
            Err(FrameError::InvalidMessage(_))
        ));
        assert!(received.try_recv().is_err());
        drop(commands_tx);
    }

    #[test]
    fn cancellation_before_approval_clears_request_and_keeps_host_available() {
        let ctx = egui::Context::default();
        let (host_tx, host_rx) = mpsc::channel();
        let host = host_with_capture(Ipv4Addr::LOCALHOST, 0, host_tx, ctx.clone(), test_picture);
        let invitation = match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Listening(value) => value,
            _ => panic!("Se esperaba la invitación"),
        };
        let (viewer_tx, viewer_rx) = mpsc::channel();
        let first_viewer = viewer(
            invitation.clone(),
            viewer_tx,
            LatestFrame::default(),
            ctx.clone(),
        );
        let reply = match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Request { reply, .. } => reply,
            _ => panic!("Se esperaba una solicitud"),
        };
        first_viewer.cancel();
        expect_finished(&viewer_rx, EndReason::Local);
        assert!(matches!(
            host_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
            Event::RequestEnded
        ));
        assert!(matches!(
            host_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
            Event::Status(_)
        ));
        assert!(reply.send(true.into()).is_err());
        let (viewer_tx, _viewer_rx) = mpsc::channel();
        let second_viewer = viewer(invitation, viewer_tx, LatestFrame::default(), ctx);
        assert!(matches!(
            host_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
            Event::Request { .. }
        ));
        second_viewer.cancel();
        host.cancel();
    }

    #[test]
    fn timeouts_and_invalid_frames_remain_errors() {
        let timeout = FrameError::Io("recepción", io::Error::from(io::ErrorKind::TimedOut));
        assert!(!timeout.connection_ended());
        assert!(!FrameError::InvalidLength.connection_ended());
        assert!(send_frame(&mut Vec::new(), &[]).is_err());
    }

    #[test]
    fn slow_network_sends_latest_frame_instead_of_a_backlog() {
        use std::sync::atomic::AtomicUsize;

        static NEXT_FRAME: AtomicUsize = AtomicUsize::new(0);
        fn capture(_: u32) -> Result<Vec<u8>, String> {
            Ok(vec![NEXT_FRAME.fetch_add(1, Ordering::SeqCst) as u8])
        }

        struct SlowNetwork<'a> {
            buffer: Vec<u8>,
            frames: Vec<u8>,
            stop: &'a AtomicBool,
        }
        impl Write for SlowNetwork<'_> {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                self.buffer.extend_from_slice(data);
                Ok(data.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                self.frames.push(self.buffer[4]);
                self.buffer.clear();
                thread::sleep(Duration::from_millis(150));
                if self.frames.len() == 3 {
                    self.stop.store(true, Ordering::SeqCst);
                }
                Ok(())
            }
        }
        impl Read for SlowNetwork<'_> {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::WouldBlock.into())
            }
        }

        NEXT_FRAME.store(0, Ordering::SeqCst);
        let stop = AtomicBool::new(false);
        let mut network = SlowNetwork {
            buffer: Vec::new(),
            frames: Vec::new(),
            stop: &stop,
        };
        assert_eq!(
            stream_screen(&mut network, 0, &stop, capture, None).unwrap(),
            EndReason::Local
        );
        assert_eq!(network.frames.len(), 3);
        assert!(
            network.frames[1] > network.frames[0] + 1,
            "{:?}",
            network.frames
        );
        assert!(
            network.frames[2] > network.frames[1] + 1,
            "{:?}",
            network.frames
        );
    }

    #[test]
    fn slow_viewer_displays_the_latest_frame() {
        let frames = LatestFrame::default();
        frames
            .put(egui::ColorImage::filled([1, 1], egui::Color32::RED))
            .unwrap();
        frames
            .put(egui::ColorImage::filled([1, 1], egui::Color32::GREEN))
            .unwrap();
        assert_eq!(
            frames.take().unwrap().unwrap().pixels[0],
            egui::Color32::GREEN
        );
        assert!(frames.take().unwrap().is_none());
    }

    #[test]
    #[ignore = "requiere una sesión de escritorio activa"]
    fn shares_only_after_approval_over_tls() {
        let monitor = xcap::Monitor::all().unwrap().remove(0).id().unwrap();
        let ctx = egui::Context::default();
        let (host_tx, host_rx) = mpsc::channel();
        let host_handle = host(Ipv4Addr::LOCALHOST, monitor, host_tx, ctx.clone());
        let invitation = match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Listening(value) => value,
            Event::Finished(Err(error)) => panic!("Error al iniciar anfitrión: {error}"),
            _ => panic!("Se esperaba la invitación"),
        };
        let (viewer_tx, viewer_rx) = mpsc::channel();
        let frames_rx = LatestFrame::default();
        let viewer_handle = viewer(invitation, viewer_tx, frames_rx.clone(), ctx);
        let deadline = Instant::now() + Duration::from_secs(10);
        let reply = loop {
            match viewer_rx.try_recv() {
                Ok(Event::Finished(Err(error))) => panic!("Error del visor: {error}"),
                Ok(Event::Status(status)) => eprintln!("Visor: {status}"),
                _ => {}
            }
            if Instant::now() > deadline {
                panic!("No llegó la solicitud");
            }
            match host_rx.recv_timeout(Duration::from_millis(100)) {
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(error) => panic!("Error al recibir eventos: {error}"),
                Ok(Event::Request { reply, .. }) => break reply,
                Ok(Event::Finished(Err(error))) => panic!("Error del anfitrión: {error}"),
                Ok(Event::Status(status)) => eprintln!("Anfitrión: {status}"),
                Ok(_) => {}
            }
        };
        assert!(frames_rx.recv_timeout(Duration::from_millis(300)).is_err());
        reply.send(true.into()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Ok(frame) = frames_rx.recv_timeout(Duration::from_millis(100)) {
                assert!(frame.size[0] > 0 && frame.size[1] > 0);
                break;
            }
            if let Ok(Event::Finished(Err(error))) = viewer_rx.try_recv() {
                panic!("Error del visor: {error}");
            }
            if Instant::now() > deadline {
                panic!("No se recibió la pantalla");
            }
        }
        viewer_handle.cancel();
        host_handle.cancel();
    }
}
