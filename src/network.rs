use std::{
    io::{Cursor, Read, Write},
    net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
        Arc, Mutex,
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

const MAX_INVITE: usize = 8192;
const MAX_FRAME: usize = 8 * 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(8);
const INVITE_PREFIX: &str = "127desk:";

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
        reply: mpsc::Sender<bool>,
    },
    RequestEnded,
    Status(String),
    Sharing(SocketAddr),
    Finished(Result<(), String>),
}

pub struct Handle {
    pub stop: Arc<AtomicBool>,
    socket: Arc<Mutex<Option<TcpStream>>>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Handle {
    pub fn cancel(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(guard) = self.socket.lock() {
            if let Some(socket) = guard.as_ref() {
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

fn send_frame<W: Write>(stream: &mut W, data: &[u8]) -> Result<(), String> {
    if data.len() > MAX_FRAME {
        return Err("El mensaje supera el límite permitido".into());
    }
    stream
        .write_all(&(data.len() as u32).to_be_bytes())
        .and_then(|_| stream.write_all(data))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("Error de envío: {e}"))
}

fn receive_frame<R: Read>(stream: &mut R, max: usize) -> Result<Vec<u8>, String> {
    let mut len = [0; 4];
    stream
        .read_exact(&mut len)
        .map_err(|e| format!("Error de recepción: {e}"))?;
    let len = u32::from_be_bytes(len) as usize;
    if len == 0 || len > max {
        return Err("El mensaje recibido tiene un tamaño inválido".into());
    }
    let mut data = vec![0; len];
    stream
        .read_exact(&mut data)
        .map_err(|e| format!("Error de recepción: {e}"))?;
    Ok(data)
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
        if data.len() < 25 || data[0] != 2 {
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
            version: 2,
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
    if !matches!(invite.version, 1 | 2)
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
    bytes.push(2);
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

fn start_host(
    ip: Ipv4Addr,
    monitor: u32,
    stop: &AtomicBool,
    active_socket: &Mutex<Option<TcpStream>>,
    tx: &mpsc::Sender<Event>,
    ctx: &egui::Context,
) -> Result<(), String> {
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
        version: 2,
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
        let accepted = loop {
            if stop.load(Ordering::SeqCst) || Instant::now() >= deadline {
                break false;
            }
            match reply_rx.recv_timeout(Duration::from_millis(200)) {
                Ok(answer) => break answer,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break false,
            }
        };
        emit(tx, ctx, Event::RequestEnded)?;
        if stop.load(Ordering::SeqCst) {
            break;
        }
        send_frame(&mut stream, if accepted { b"yes" } else { b"no" })?;
        if !accepted {
            *active_socket
                .lock()
                .map_err(|_| "Error interno de conexión")? = None;
            emit(tx, ctx, Event::Status("Solicitud rechazada".into()))?;
            continue;
        }
        emit(tx, ctx, Event::Sharing(peer))?;
        while !stop.load(Ordering::SeqCst) {
            let frame = picture(monitor)?;
            send_frame(&mut stream, &frame)?;
            thread::sleep(Duration::from_millis(200));
        }
    }
    Ok(())
}

pub fn host(ip: Ipv4Addr, monitor: u32, tx: mpsc::Sender<Event>, ctx: egui::Context) -> Handle {
    let stop = Arc::new(AtomicBool::new(false));
    let socket = Arc::new(Mutex::new(None));
    let flag = stop.clone();
    let active_socket = socket.clone();
    thread::spawn(move || {
        let result = start_host(ip, monitor, &flag, &active_socket, &tx, &ctx);
        let result = if flag.load(Ordering::SeqCst) {
            Ok(())
        } else {
            result
        };
        let _ = emit(&tx, &ctx, Event::Finished(result));
    });
    Handle { stop, socket }
}

fn start_viewer(
    encoded: &str,
    stop: &AtomicBool,
    active_socket: &Mutex<Option<TcpStream>>,
    tx: &mpsc::Sender<Event>,
    frames: &SyncSender<egui::ColorImage>,
    ctx: &egui::Context,
) -> Result<(), String> {
    let invite = parse_invite(encoded)?;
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
        return Ok(());
    }
    let server = ServerName::try_from("127desk.local").map_err(|e| e.to_string())?;
    let mut stream = StreamOwned::new(
        ClientConnection::new(Arc::new(config), server).map_err(|e| e.to_string())?,
        socket,
    );
    send_frame(&mut stream, invite.token.as_bytes())?;
    emit(
        tx,
        ctx,
        Event::Status("Esperando autorización del anfitrión".into()),
    )?;
    stream
        .sock
        .set_read_timeout(Some(Duration::from_secs(65)))
        .map_err(|e| e.to_string())?;
    if receive_frame(&mut stream, 3)? != b"yes" {
        return Err("El anfitrión rechazó la conexión".into());
    }
    stream
        .sock
        .set_read_timeout(Some(IO_TIMEOUT))
        .map_err(|e| e.to_string())?;
    emit(
        tx,
        ctx,
        Event::Status("Conectado: solo visualización".into()),
    )?;
    while !stop.load(Ordering::SeqCst) {
        let jpeg = receive_frame(&mut stream, MAX_FRAME)?;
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
        match frames.try_send(frame) {
            Ok(()) => ctx.request_repaint(),
            Err(mpsc::TrySendError::Full(_)) => {}
            Err(mpsc::TrySendError::Disconnected(_)) => break,
        }
    }
    Ok(())
}

pub fn viewer(
    encoded: String,
    tx: mpsc::Sender<Event>,
    frames: SyncSender<egui::ColorImage>,
    ctx: egui::Context,
) -> Handle {
    let stop = Arc::new(AtomicBool::new(false));
    let socket = Arc::new(Mutex::new(None));
    let flag = stop.clone();
    let active_socket = socket.clone();
    thread::spawn(move || {
        let result = start_viewer(&encoded, &flag, &active_socket, &tx, &frames, &ctx);
        let result = if flag.load(Ordering::SeqCst) {
            Ok(())
        } else {
            result
        };
        let _ = emit(&tx, &ctx, Event::Finished(result));
    });
    Handle { stop, socket }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let (frames_tx, frames_rx) = mpsc::sync_channel(1);
        let viewer_handle = viewer(invitation, viewer_tx, frames_tx, ctx);
        match host_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Request { reply, .. } => reply.send(false).unwrap(),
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
        assert!(frames_rx.try_recv().is_err());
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
        let (frames_tx, _frames_rx) = mpsc::sync_channel(1);
        let viewer_handle = viewer(modified, viewer_tx, frames_tx, ctx);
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
        let (frames_tx, frames_rx) = mpsc::sync_channel(1);
        let viewer_handle = viewer(invitation, viewer_tx, frames_tx, ctx);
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
        reply.send(true).unwrap();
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
