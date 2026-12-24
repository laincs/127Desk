use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
};

use eframe::egui;

use super::{emit, send_frame, Event, FrameError};
use crate::{
    remote_keyboard::{self, RemoteKeyboard},
    remote_mouse::RemoteMouse,
};

const CHUNK: usize = 32 * 1024;
const MAX_FILE: u64 = 1024 * 1024 * 1024;
const MAX_NAME: usize = 255;

pub(super) enum Command {
    MouseMove(u16, u16),
    MouseButton(u8, bool),
    MouseScroll(i8),
    RevokeMouse,
    KeyboardText(String),
    KeyboardKey(egui::Key, bool),
    KeyboardModifiers(u8),
    KeyboardRelease,
    RevokeKeyboard,
    OfferFile(PathBuf),
    FileDecision(Option<PathBuf>),
}

enum Outgoing {
    Waiting {
        file: File,
        remaining: u64,
    },
    Sending {
        file: File,
        remaining: u64,
        awaiting_ack: bool,
    },
    Finishing,
}

enum Incoming {
    Waiting { size: u64 },
    Receiving { file: File, remaining: u64 },
}

pub(super) struct Extra {
    viewer: bool,
    mouse_authorized: bool,
    monitor: u32,
    mouse: Option<RemoteMouse>,
    keyboard_authorized: bool,
    keyboard: Option<RemoteKeyboard>,
    outgoing: Option<Outgoing>,
    incoming: Option<Incoming>,
    automatic_directory: Option<PathBuf>,
}

impl Extra {
    pub(super) fn new(
        viewer: bool,
        mouse_authorized: bool,
        keyboard_authorized: bool,
        monitor: u32,
    ) -> Self {
        Self {
            viewer,
            mouse_authorized,
            monitor,
            mouse: None,
            keyboard_authorized,
            keyboard: None,
            outgoing: None,
            incoming: None,
            automatic_directory: None,
        }
    }

    pub(super) fn set_automatic_directory(&mut self, directory: PathBuf) {
        self.automatic_directory = Some(directory);
    }

    pub(super) fn set_monitor(&mut self, monitor: u32) {
        self.mouse = None;
        self.monitor = monitor;
    }

    fn notify(
        tx: &mpsc::Sender<Event>,
        ctx: &egui::Context,
        event: Event,
    ) -> Result<(), FrameError> {
        emit(tx, ctx, event).map_err(|_| FrameError::InvalidMessage("La ventana se cerró"))
    }

    fn error(
        tx: &mpsc::Sender<Event>,
        ctx: &egui::Context,
        message: String,
    ) -> Result<(), FrameError> {
        Self::notify(tx, ctx, Event::FeatureError(message))
    }

    pub(super) fn command<S: Write>(
        &mut self,
        stream: &mut S,
        command: Command,
        tx: &mpsc::Sender<Event>,
        ctx: &egui::Context,
    ) -> Result<(), FrameError> {
        match command {
            Command::MouseMove(x, y) if self.viewer && self.mouse_authorized => {
                let mut packet = vec![b'm'];
                packet.extend_from_slice(&x.to_be_bytes());
                packet.extend_from_slice(&y.to_be_bytes());
                send_frame(stream, &packet)?;
            }
            Command::MouseButton(button, pressed)
                if self.viewer && self.mouse_authorized && button < 3 =>
            {
                send_frame(stream, &[b'b', button, u8::from(pressed)])?;
            }
            Command::MouseScroll(steps)
                if self.viewer
                    && self.mouse_authorized
                    && steps != 0
                    && steps.unsigned_abs() <= 10 =>
            {
                send_frame(stream, &[b's', steps as u8])?;
            }
            Command::RevokeMouse if !self.viewer => {
                self.mouse_authorized = false;
                self.mouse = None;
                send_frame(stream, b"r")?;
            }
            Command::KeyboardText(text)
                if self.viewer
                    && self.keyboard_authorized
                    && !text.is_empty()
                    && text.len() <= 4096 =>
            {
                let mut packet = vec![b't'];
                packet.extend_from_slice(text.as_bytes());
                send_frame(stream, &packet)?;
            }
            Command::KeyboardKey(key, pressed)
                if self.viewer
                    && self.keyboard_authorized
                    && remote_keyboard::map_key(key).is_some() =>
            {
                let mut packet = vec![b'k', u8::from(pressed)];
                packet.extend_from_slice(key.name().as_bytes());
                send_frame(stream, &packet)?;
            }
            Command::KeyboardModifiers(flags)
                if self.viewer && self.keyboard_authorized && flags <= 7 =>
            {
                send_frame(stream, &[b'g', flags])?;
            }
            Command::KeyboardRelease if self.viewer && self.keyboard_authorized => {
                send_frame(stream, b"u")?;
            }
            Command::RevokeKeyboard if !self.viewer => {
                self.keyboard_authorized = false;
                self.keyboard = None;
                send_frame(stream, b"z")?;
            }
            Command::OfferFile(path) if self.viewer => {
                if self.outgoing.is_some() {
                    return Self::error(tx, ctx, "Ya hay un archivo en transferencia".into());
                }
                let result = (|| -> Result<_, String> {
                    let name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .ok_or("Nombre de archivo inválido")?;
                    if !valid_name(name) {
                        return Err("Nombre de archivo inválido".into());
                    }
                    let file = File::open(&path)
                        .map_err(|e| format!("No se pudo abrir el archivo: {e}"))?;
                    let meta = file
                        .metadata()
                        .map_err(|e| format!("No se pudo leer el archivo: {e}"))?;
                    if !meta.is_file() || meta.len() > MAX_FILE {
                        return Err("Solo se admiten archivos de hasta 1 GiB".into());
                    }
                    Ok((name.to_owned(), file, meta.len()))
                })();
                match result {
                    Ok((name, file, size)) => {
                        let mut packet = vec![b'o'];
                        packet.extend_from_slice(&size.to_be_bytes());
                        packet.extend_from_slice(name.as_bytes());
                        send_frame(stream, &packet)?;
                        self.outgoing = Some(Outgoing::Waiting {
                            file,
                            remaining: size,
                        });
                        Self::notify(
                            tx,
                            ctx,
                            Event::TransferStatus("Esperando confirmación del archivo".into()),
                        )?;
                    }
                    Err(error) => Self::error(tx, ctx, error)?,
                }
            }
            Command::FileDecision(path) if !self.viewer => {
                let Some(Incoming::Waiting { size }) = self.incoming.take() else {
                    return Self::error(
                        tx,
                        ctx,
                        "La solicitud de archivo ya no está disponible".into(),
                    );
                };
                if let Some(path) = path {
                    match OpenOptions::new().write(true).create_new(true).open(&path) {
                        Ok(file) => {
                            self.incoming = Some(Incoming::Receiving {
                                file,
                                remaining: size,
                            });
                            send_frame(stream, b"a\x01")?;
                            Self::notify(
                                tx,
                                ctx,
                                Event::TransferStatus("Recibiendo archivo".into()),
                            )?;
                        }
                        Err(error) => {
                            send_frame(stream, b"a\x00")?;
                            Self::error(tx, ctx, format!("No se pudo crear el archivo (no se sobrescriben archivos): {error}"))?;
                        }
                    }
                } else {
                    send_frame(stream, b"a\x00")?;
                    Self::notify(tx, ctx, Event::TransferStatus("Archivo rechazado".into()))?;
                }
            }
            _ => Self::error(tx, ctx, "Acción no autorizada para esta sesión".into())?,
        }
        Ok(())
    }

    pub(super) fn send_chunk<S: Write>(
        &mut self,
        stream: &mut S,
        tx: &mpsc::Sender<Event>,
        ctx: &egui::Context,
    ) -> Result<(), FrameError> {
        let Some(Outgoing::Sending {
            file,
            remaining,
            awaiting_ack,
        }) = &mut self.outgoing
        else {
            return Ok(());
        };
        if *awaiting_ack {
            return Ok(());
        }
        if *remaining == 0 {
            send_frame(stream, b"e")?;
            self.outgoing = Some(Outgoing::Finishing);
            return Ok(());
        }
        let mut data = vec![0; CHUNK.min(*remaining as usize) + 1];
        data[0] = b'd';
        let count = file
            .read(&mut data[1..])
            .map_err(|e| FrameError::Io("lectura del archivo", e))?;
        if count == 0 {
            return Err(FrameError::InvalidMessage(
                "El archivo cambió durante el envío",
            ));
        }
        data.truncate(count + 1);
        send_frame(stream, &data)?;
        *remaining -= count as u64;
        *awaiting_ack = true;
        if *remaining == 0 {
            Self::notify(
                tx,
                ctx,
                Event::TransferStatus("Esperando confirmación de recepción".into()),
            )?;
        }
        Ok(())
    }

    pub(super) fn packet<S: Write>(
        &mut self,
        stream: &mut S,
        packet: &[u8],
        tx: &mpsc::Sender<Event>,
        ctx: &egui::Context,
    ) -> Result<bool, FrameError> {
        match packet {
            [b'z'] if self.viewer => {
                self.keyboard_authorized = false;
                Self::notify(tx, ctx, Event::KeyboardRevoked)?;
            }
            [b't', text @ ..] if !self.viewer && !text.is_empty() && text.len() <= 4096 => {
                let text = std::str::from_utf8(text)
                    .map_err(|_| FrameError::InvalidMessage("Texto de teclado inválido"))?;
                if self.keyboard_authorized {
                    if let Err(error) = self.keyboard().and_then(|keyboard| keyboard.text(text)) {
                        self.revoke_keyboard_on_error(stream, tx, ctx, error)?;
                    }
                }
            }
            [b'k', pressed, name @ ..]
                if !self.viewer && *pressed <= 1 && !name.is_empty() && name.len() <= 32 =>
            {
                let name = std::str::from_utf8(name)
                    .map_err(|_| FrameError::InvalidMessage("Tecla inválida"))?;
                let key = egui::Key::from_name(name)
                    .and_then(remote_keyboard::map_key)
                    .ok_or(FrameError::InvalidMessage("Tecla no admitida"))?;
                if self.keyboard_authorized {
                    if let Err(error) = self
                        .keyboard()
                        .and_then(|keyboard| keyboard.key(key, *pressed == 1))
                    {
                        self.revoke_keyboard_on_error(stream, tx, ctx, error)?;
                    }
                }
            }
            [b'g', flags] if !self.viewer && *flags <= 7 => {
                if self.keyboard_authorized {
                    if let Err(error) = self
                        .keyboard()
                        .and_then(|keyboard| keyboard.modifiers(*flags))
                    {
                        self.revoke_keyboard_on_error(stream, tx, ctx, error)?;
                    }
                }
            }
            [b'u'] if !self.viewer => {
                if let Some(keyboard) = &mut self.keyboard {
                    if let Err(error) = keyboard.release_all() {
                        self.revoke_keyboard_on_error(stream, tx, ctx, error)?;
                    }
                }
            }
            [b'r'] if self.viewer => {
                self.mouse_authorized = false;
                Self::notify(tx, ctx, Event::MouseRevoked)?;
            }
            [b'm', x1, x2, y1, y2] if !self.viewer => {
                if self.mouse_authorized {
                    let result = (|| -> Result<(), String> {
                        if self.mouse.is_none() {
                            self.mouse = Some(RemoteMouse::new(self.monitor)?);
                        }
                        self.mouse.as_mut().ok_or("Control no disponible")?.move_to(
                            u16::from_be_bytes([*x1, *x2]),
                            u16::from_be_bytes([*y1, *y2]),
                        )
                    })();
                    if let Err(error) = result {
                        self.revoke_on_error(stream, tx, ctx, error)?;
                    }
                }
            }
            [b'b', button, pressed] if !self.viewer && *button < 3 && *pressed <= 1 => {
                if self.mouse_authorized {
                    let result = self
                        .mouse
                        .as_mut()
                        .ok_or_else(|| "El mouse no está inicializado".to_owned())
                        .and_then(|mouse| mouse.button(*button, *pressed == 1));
                    if let Err(error) = result {
                        self.revoke_on_error(stream, tx, ctx, error)?;
                    }
                }
            }
            [b's', steps]
                if !self.viewer && (*steps as i8) != 0 && (*steps as i8).unsigned_abs() <= 10 =>
            {
                if self.mouse_authorized {
                    let result = self
                        .mouse
                        .as_mut()
                        .ok_or_else(|| "El mouse no está inicializado".to_owned())
                        .and_then(|mouse| mouse.scroll(*steps as i8));
                    if let Err(error) = result {
                        self.revoke_on_error(stream, tx, ctx, error)?;
                    }
                }
            }
            [b'o', data @ ..]
                if !self.viewer
                    && data.len() >= 9
                    && data.len() <= 8 + MAX_NAME
                    && self.incoming.is_none() =>
            {
                let size = u64::from_be_bytes(
                    data[..8]
                        .try_into()
                        .map_err(|_| FrameError::InvalidLength)?,
                );
                let name = std::str::from_utf8(&data[8..])
                    .map_err(|_| FrameError::InvalidMessage("Nombre de archivo inválido"))?;
                if size > MAX_FILE || !valid_name(name) {
                    return Err(FrameError::InvalidMessage("Archivo inválido"));
                }
                if let Some(directory) = &self.automatic_directory {
                    let path = directory.join(name);
                    match OpenOptions::new().write(true).create_new(true).open(&path) {
                        Ok(file) => {
                            self.incoming = Some(Incoming::Receiving {
                                file,
                                remaining: size,
                            });
                            send_frame(stream, b"a\x01")?;
                            Self::notify(
                                tx,
                                ctx,
                                Event::TransferStatus(format!(
                                    "Recibiendo archivo: {}",
                                    path.display()
                                )),
                            )?;
                        }
                        Err(error) => {
                            send_frame(stream, b"a\x00")?;
                            Self::error(tx, ctx, format!("No se pudo guardar el archivo (no se sobrescriben archivos): {error}"))?;
                        }
                    }
                    return Ok(true);
                }
                self.incoming = Some(Incoming::Waiting { size });
                Self::notify(
                    tx,
                    ctx,
                    Event::FileOffer {
                        name: name.into(),
                        size,
                    },
                )?;
            }
            [b'a', accepted] if self.viewer && *accepted <= 1 => {
                let Some(Outgoing::Waiting { file, remaining }) = self.outgoing.take() else {
                    return Err(FrameError::InvalidMessage(
                        "Respuesta de archivo inesperada",
                    ));
                };
                if *accepted == 1 {
                    self.outgoing = Some(Outgoing::Sending {
                        file,
                        remaining,
                        awaiting_ack: false,
                    });
                    Self::notify(tx, ctx, Event::TransferStatus("Enviando archivo".into()))?;
                } else {
                    Self::notify(
                        tx,
                        ctx,
                        Event::TransferStatus("El anfitrión rechazó el archivo".into()),
                    )?;
                }
            }
            [b'd', data @ ..] if !self.viewer && !data.is_empty() && data.len() <= CHUNK => {
                let Some(Incoming::Receiving { file, remaining }) = &mut self.incoming else {
                    return Err(FrameError::InvalidMessage("Datos de archivo inesperados"));
                };
                if data.len() as u64 > *remaining {
                    return Err(FrameError::InvalidMessage(
                        "El archivo supera el tamaño anunciado",
                    ));
                }
                file.write_all(data)
                    .map_err(|error| FrameError::Io("escritura del archivo", error))?;
                *remaining -= data.len() as u64;
                send_frame(stream, b"q")?;
            }
            [b'q'] if self.viewer => {
                let Some(Outgoing::Sending { awaiting_ack, .. }) = &mut self.outgoing else {
                    return Err(FrameError::InvalidMessage(
                        "Confirmación de archivo inesperada",
                    ));
                };
                if !*awaiting_ack {
                    return Err(FrameError::InvalidMessage(
                        "Confirmación de archivo inesperada",
                    ));
                }
                *awaiting_ack = false;
            }
            [b'e'] if !self.viewer => {
                let Some(Incoming::Receiving {
                    mut file,
                    remaining: 0,
                }) = self.incoming.take()
                else {
                    return Err(FrameError::InvalidMessage("Archivo incompleto"));
                };
                file.flush()
                    .map_err(|error| FrameError::Io("escritura del archivo", error))?;
                send_frame(stream, b"k")?;
                Self::notify(tx, ctx, Event::TransferStatus("Archivo recibido".into()))?;
            }
            [b'k'] if self.viewer && matches!(self.outgoing, Some(Outgoing::Finishing)) => {
                self.outgoing = None;
                Self::notify(
                    tx,
                    ctx,
                    Event::TransferStatus("Archivo recibido por el anfitrión".into()),
                )?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn revoke_on_error<S: Write>(
        &mut self,
        stream: &mut S,
        tx: &mpsc::Sender<Event>,
        ctx: &egui::Context,
        error: String,
    ) -> Result<(), FrameError> {
        self.mouse_authorized = false;
        self.mouse = None;
        send_frame(stream, b"r")?;
        Self::notify(tx, ctx, Event::MouseRevoked)?;
        Self::error(tx, ctx, format!("Control del mouse deshabilitado: {error}"))
    }

    fn keyboard(&mut self) -> Result<&mut RemoteKeyboard, String> {
        if self.keyboard.is_none() {
            self.keyboard = Some(RemoteKeyboard::new()?);
        }
        self.keyboard
            .as_mut()
            .ok_or_else(|| "Teclado remoto no disponible".into())
    }

    fn revoke_keyboard_on_error<S: Write>(
        &mut self,
        stream: &mut S,
        tx: &mpsc::Sender<Event>,
        ctx: &egui::Context,
        error: String,
    ) -> Result<(), FrameError> {
        self.keyboard_authorized = false;
        self.keyboard = None;
        send_frame(stream, b"z")?;
        Self::notify(tx, ctx, Event::KeyboardRevoked)?;
        Self::error(tx, ctx, format!("Teclado remoto deshabilitado: {error}"))
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name != "."
        && name != ".."
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
        && Path::new(name).file_name().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unsafe_file_names() {
        for name in ["", ".", "..", "../test", "a\\b", "a/b", "bad\nname"] {
            assert!(!valid_name(name), "{name:?}");
        }

        assert!(valid_name("ejemplo.txt"));
    }

    #[test]
    fn mouse_input_is_ignored_without_host_permission() {
        let (tx, rx) = mpsc::channel();
        let ctx = egui::Context::default();
        let mut host = Extra::new(false, false, false, 0);
        let mut output = Vec::new();
        assert!(host
            .packet(&mut output, &[b'm', 0, 0, 0, 0], &tx, &ctx)
            .unwrap());
        assert!(host.packet(&mut output, &[b'b', 0, 1], &tx, &ctx).unwrap());
        assert!(host.mouse.is_none());
        assert!(output.is_empty());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn revocation_blocks_further_viewer_input() {
        let (tx, rx) = mpsc::channel();
        let ctx = egui::Context::default();
        let mut viewer = Extra::new(true, true, false, 0);
        let mut output = Vec::new();
        assert!(viewer.packet(&mut output, b"r", &tx, &ctx).unwrap());
        assert!(matches!(rx.try_recv(), Ok(Event::MouseRevoked)));
        viewer
            .command(&mut output, Command::MouseMove(1, 2), &tx, &ctx)
            .unwrap();
        assert!(output.is_empty());
        assert!(matches!(rx.try_recv(), Ok(Event::FeatureError(_))));
    }

    #[test]
    fn keyboard_input_requires_permission_and_revocation_blocks_it() {
        let (tx, rx) = mpsc::channel();
        let ctx = egui::Context::default();
        let mut host = Extra::new(false, false, false, 0);
        let mut output = Vec::new();
        for packet in [&b"thello"[..], &b"k\x01A"[..], &b"g\x01"[..], &b"u"[..]] {
            assert!(host.packet(&mut output, packet, &tx, &ctx).unwrap());
        }
        assert!(host.keyboard.is_none());
        assert!(output.is_empty());
        assert!(rx.try_recv().is_err());

        let mut viewer = Extra::new(true, false, true, 0);
        assert!(viewer.packet(&mut output, b"z", &tx, &ctx).unwrap());
        assert!(matches!(rx.try_recv(), Ok(Event::KeyboardRevoked)));
        viewer
            .command(&mut output, Command::KeyboardText("a".into()), &tx, &ctx)
            .unwrap();
        assert!(output.is_empty());
        assert!(matches!(rx.try_recv(), Ok(Event::FeatureError(_))));
    }

    #[test]
    fn keyboard_packets_do_not_conflict_with_file_acknowledgements() {
        let (tx, _rx) = mpsc::channel();
        let ctx = egui::Context::default();
        let mut host = Extra::new(false, false, false, 0);
        let mut output = Vec::new();
        assert!(host.packet(&mut output, b"k\x01A", &tx, &ctx).unwrap());
        assert!(!host.packet(&mut output, b"k", &tx, &ctx).unwrap());
        assert!(matches!(
            host.packet(&mut output, b"k\x01NotAKey", &tx, &ctx),
            Err(FrameError::InvalidMessage(_))
        ));
    }

    #[test]
    fn rejects_file_data_before_confirmation() {
        let (tx, _rx) = mpsc::channel();
        let ctx = egui::Context::default();
        let mut host = Extra::new(false, false, false, 0);
        let mut output = Vec::new();
        assert!(matches!(
            host.packet(&mut output, b"dpayload", &tx, &ctx),
            Err(FrameError::InvalidMessage(_))
        ));
    }
}
