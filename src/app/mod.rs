use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use eframe::egui::{self, TextureHandle};

use crate::{
    capture::{self, MonitorInfo},
    discovery::Discovery,
    network,
};

mod view;
#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionRole {
    Host,
    Viewer,
}

enum Event {
    Monitors(Result<Vec<MonitorInfo>, String>),
    Capture(Result<egui::ColorImage, String>),
}

pub(crate) struct Desktop {
    monitors: Vec<MonitorInfo>,
    selected: usize,
    image: Option<TextureHandle>,
    busy: bool,
    error: Option<String>,
    sender: Sender<Event>,
    receiver: Receiver<Event>,
    network_sender: Sender<network::Event>,
    network_receiver: Receiver<network::Event>,
    frames: network::LatestFrame,
    connection: Option<network::Handle>,
    role: Option<SessionRole>,
    discovery: Option<Discovery>,
    discovery_error: Option<String>,
    addresses: Vec<std::net::Ipv4Addr>,
    selected_address: usize,
    invitation: String,
    remote_invitation: String,
    request: Option<(std::net::SocketAddr, Sender<network::Approval>)>,
    request_clipboard: bool,
    request_mouse: bool,
    clipboard_authorized: bool,
    clipboard_enabled: bool,
    clipboard_available: bool,
    clipboard: Option<arboard::Clipboard>,
    features_available: bool,
    mouse_authorized: bool,
    mouse_enabled: bool,
    mouse_pressed: [bool; 3],
    last_mouse_move: Option<std::time::Instant>,
    pending_mouse_move: Option<(u16, u16)>,
    file_offer: Option<(String, u64)>,
    transfer_status: String,
    network_status: String,
}

impl Desktop {
    pub(crate) fn new(ctx: &egui::Context) -> Self {
        let (sender, receiver) = mpsc::channel();
        let (network_sender, network_receiver) = mpsc::channel();
        let frames = network::LatestFrame::default();
        let (addresses, network_error) = match network::addresses() {
            Ok(addresses) => (addresses, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        let (discovery, discovery_error) = match Discovery::new() {
            Ok(discovery) => (Some(discovery), None),
            Err(error) => (None, Some(error)),
        };
        let mut desktop = Self {
            monitors: Vec::new(),
            selected: 0,
            image: None,
            busy: false,
            error: network_error,
            sender,
            receiver,
            network_sender,
            network_receiver,
            frames,
            connection: None,
            role: None,
            discovery,
            discovery_error,
            addresses,
            selected_address: 0,
            invitation: String::new(),
            remote_invitation: String::new(),
            request: None,
            request_clipboard: false,
            request_mouse: false,
            clipboard_authorized: false,
            clipboard_enabled: false,
            clipboard_available: false,
            clipboard: None,
            features_available: false,
            mouse_authorized: false,
            mouse_enabled: false,
            mouse_pressed: [false; 3],
            last_mouse_move: None,
            pending_mouse_move: None,
            file_offer: None,
            transfer_status: String::new(),
            network_status: "Sin conexión".into(),
        };
        desktop.refresh(ctx);
        desktop
    }

    fn run(&mut self, ctx: &egui::Context, job: impl FnOnce() -> Event + Send + 'static) {
        self.busy = true;
        let sender = self.sender.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            if sender.send(job()).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    fn refresh(&mut self, ctx: &egui::Context) {
        let current = self.addresses.get(self.selected_address).copied();
        match network::addresses() {
            Ok(addresses) => {
                self.selected_address = current
                    .and_then(|address| addresses.iter().position(|item| *item == address))
                    .unwrap_or(0);
                self.addresses = addresses;
                self.error = None;
            }
            Err(error) => {
                self.addresses.clear();
                self.selected_address = 0;
                self.error = Some(error);
            }
        }
        self.run(ctx, || Event::Monitors(capture::monitors()));
    }

    fn capture(&mut self, ctx: &egui::Context) {
        if let Some(monitor) = self.monitors.get(self.selected) {
            let id = monitor.id;
            self.run(ctx, move || Event::Capture(capture::capture(id)));
        } else {
            self.error = Some("Selecciona una pantalla válida.".to_owned());
        }
    }

    fn start_host(&mut self, ctx: &egui::Context) {
        self.error = None;
        self.image = None;
        self.network_status = "Iniciando...".into();
        self.role = Some(SessionRole::Host);
        self.connection = Some(network::host(
            self.addresses[self.selected_address],
            self.monitors[self.selected].id,
            self.network_sender.clone(),
            ctx.clone(),
        ));
    }

    fn start_viewer(&mut self, ctx: &egui::Context) {
        self.error = None;
        self.image = None;
        self.network_status = "Conectando...".into();
        self.role = Some(SessionRole::Viewer);
        self.connection = Some(network::viewer(
            std::mem::take(&mut self.remote_invitation),
            self.network_sender.clone(),
            self.frames.clone(),
            ctx.clone(),
        ));
    }

    fn disconnect(&mut self) {
        if let Some(connection) = &self.connection {
            connection.cancel();
            self.request = None;
            self.invitation.clear();
            self.clipboard_enabled = false;
            self.clipboard_available = false;
            self.mouse_enabled = false;
            self.pending_mouse_move = None;
            self.file_offer = None;
            self.network_status = "Desconectando...".into();
            if let Some(discovery) = &mut self.discovery {
                if let Err(error) = discovery.unadvertise() {
                    self.discovery_error = Some(error);
                }
            }
        }
    }

    fn clipboard(&mut self) -> Result<&mut arboard::Clipboard, String> {
        if self.clipboard.is_none() {
            self.clipboard = Some(
                arboard::Clipboard::new()
                    .map_err(|error| format!("No se pudo abrir el portapapeles: {error}"))?,
            );
        }
        self.clipboard
            .as_mut()
            .ok_or_else(|| "No se pudo abrir el portapapeles".into())
    }

    fn send_clipboard(&mut self) {
        let result = self
            .clipboard()
            .and_then(|clipboard| {
                clipboard
                    .get_text()
                    .map_err(|error| format!("No se pudo leer el portapapeles: {error}"))
            })
            .and_then(|text| {
                self.connection
                    .as_ref()
                    .ok_or_else(|| "No hay una sesión activa".to_owned())?
                    .send_clipboard(text)
            });
        if let Err(error) = result {
            self.error = Some(error);
        }
    }

    fn process_events(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.receiver.try_recv() {
            self.busy = false;
            match event {
                Event::Monitors(Ok(monitors)) => {
                    self.monitors = monitors;
                    self.selected = 0;
                    self.image = None;
                    if self.monitors.is_empty() {
                        self.error = Some("No se encontraron pantallas.".to_owned());
                    }
                }
                Event::Capture(Ok(image)) => {
                    self.image = Some(ctx.load_texture("pantalla", image, Default::default()));
                }
                Event::Monitors(Err(error)) | Event::Capture(Err(error)) => {
                    self.error = Some(error);
                }
            }
        }
        while let Ok(event) = self.network_receiver.try_recv() {
            match event {
                network::Event::Listening(invitation) => {
                    if self.connection.as_ref().is_some_and(|connection| {
                        !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                    }) {
                        if let Some(discovery) = &mut self.discovery {
                            if let Err(error) = network::invite_address(&invitation)
                                .and_then(|address| discovery.advertise(address))
                            {
                                self.discovery_error = Some(error);
                            }
                        }
                        self.invitation = invitation;
                        self.network_status = "Esperando conexión".into();
                    }
                }
                network::Event::Request { peer, reply } => {
                    if self.connection.as_ref().is_some_and(|connection| {
                        !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                    }) {
                        self.request = Some((peer, reply));
                        self.request_clipboard = false;
                        self.request_mouse = false;
                        self.network_status = "Solicitud de acceso".into();
                    }
                }
                network::Event::RequestEnded => self.request = None,
                network::Event::Status(status) => {
                    if self.connection.as_ref().is_some_and(|connection| {
                        !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                    }) {
                        self.network_status = status;
                    }
                }
                network::Event::Sharing { peer, clipboard } => {
                    if self.connection.as_ref().is_some_and(|connection| {
                        !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                    }) {
                        self.network_status = format!("Compartiendo con {peer}");
                        self.invitation.clear();
                        self.clipboard_authorized = clipboard;
                        self.clipboard_enabled = clipboard;
                    }
                    if let Some(discovery) = &mut self.discovery {
                        if let Err(error) = discovery.unadvertise() {
                            self.discovery_error = Some(error);
                        }
                    }
                }
                network::Event::ClipboardAuthorized(authorized) => {
                    self.clipboard_authorized = authorized;
                }
                network::Event::ClipboardAvailable(available) => {
                    self.clipboard_available = available;
                }
                network::Event::ClipboardReceived(text) => {
                    if !self.connection.as_ref().is_some_and(|connection| {
                        !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                    }) {
                        continue;
                    }
                    if self.clipboard_authorized && self.clipboard_enabled {
                        if let Err(error) = self.clipboard().and_then(|clipboard| {
                            clipboard.set_text(text).map_err(|error| {
                                format!("No se pudo escribir el portapapeles: {error}")
                            })
                        }) {
                            self.error = Some(error);
                        }
                    } else {
                        self.error =
                            Some("Se recibió texto sin permiso para el portapapeles".into());
                    }
                }
                network::Event::FeaturesAvailable => {
                    if self.connection.as_ref().is_some_and(|connection| {
                        !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                    }) {
                        self.features_available = true;
                    }
                }
                network::Event::MouseAuthorized(authorized) => {
                    if self.connection.as_ref().is_some_and(|connection| {
                        !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                    }) {
                        self.mouse_authorized = authorized;
                    }
                }
                network::Event::MouseRevoked => {
                    self.mouse_authorized = false;
                    self.mouse_enabled = false;
                    self.mouse_pressed = [false; 3];
                    self.pending_mouse_move = None;
                }
                network::Event::FileOffer { name, size } => {
                    if self.connection.as_ref().is_some_and(|connection| {
                        !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                    }) {
                        self.file_offer = Some((name, size));
                    }
                }
                network::Event::TransferStatus(status) => self.transfer_status = status,
                network::Event::FeatureError(error) => self.error = Some(error),
                network::Event::Finished(result) => {
                    let partial_file = self.transfer_status == "Recibiendo archivo";
                    self.connection = None;
                    self.role = None;
                    self.invitation.clear();
                    self.request = None;
                    self.request_clipboard = false;
                    self.request_mouse = false;
                    self.clipboard_authorized = false;
                    self.clipboard_enabled = false;
                    self.clipboard_available = false;
                    self.features_available = false;
                    self.mouse_authorized = false;
                    self.mouse_enabled = false;
                    self.mouse_pressed = [false; 3];
                    self.last_mouse_move = None;
                    self.pending_mouse_move = None;
                    self.file_offer = None;
                    self.transfer_status.clear();
                    if let Err(error) = self.frames.take() {
                        self.error = Some(error);
                    }
                    self.image = None;
                    self.network_status = match &result {
                        Ok(network::EndReason::ConnectionEnded) => {
                            "El otro equipo se desconectó o se perdió la conexión".into()
                        }
                        _ => "Sin conexión".into(),
                    };
                    if let Some(discovery) = &mut self.discovery {
                        if let Err(error) = discovery.unadvertise() {
                            self.discovery_error = Some(error);
                        }
                    }
                    if let Err(error) = result {
                        self.error = Some(error);
                    }
                    if partial_file {
                        let warning = "La transferencia se interrumpió; el archivo incompleto permanece en el destino.";
                        self.error = Some(match self.error.take() {
                            Some(error) => format!("{error} {warning}"),
                            None => warning.into(),
                        });
                    }
                }
            }
        }
        match self.frames.take() {
            Ok(Some(frame)) => {
                if let Some(texture) = &mut self.image {
                    texture.set(frame, Default::default());
                } else {
                    self.image = Some(ctx.load_texture("pantalla", frame, Default::default()));
                }
            }
            Ok(None) => {}
            Err(error) => self.error = Some(error),
        }
        if let Some(discovery) = &mut self.discovery {
            if let Err(error) = discovery.poll() {
                self.discovery_error = Some(error);
                self.discovery = None;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_secs(1));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Color32;
    use std::{
        net::Ipv4Addr,
        time::{Duration, Instant},
    };

    pub(super) fn desktop_without_monitor_events() -> Desktop {
        let (sender, receiver) = mpsc::channel();
        let (network_sender, network_receiver) = mpsc::channel();
        let frames = network::LatestFrame::default();
        Desktop {
            monitors: Vec::new(),
            selected: 0,
            image: None,
            busy: false,
            error: None,
            sender,
            receiver,
            network_sender,
            network_receiver,
            frames,
            connection: None,
            role: None,
            discovery: None,
            discovery_error: None,
            addresses: Vec::new(),
            selected_address: 0,
            invitation: String::new(),
            remote_invitation: String::new(),
            request: None,
            request_clipboard: false,
            request_mouse: false,
            clipboard_authorized: false,
            clipboard_enabled: false,
            clipboard_available: false,
            clipboard: None,
            features_available: false,
            mouse_authorized: false,
            mouse_enabled: false,
            mouse_pressed: [false; 3],
            last_mouse_move: None,
            pending_mouse_move: None,
            file_offer: None,
            transfer_status: String::new(),
            network_status: "Sin conexión".into(),
        }
    }

    #[test]
    fn network_events_are_processed_without_monitor_events() {
        let ctx = egui::Context::default();
        let mut desktop = desktop_without_monitor_events();
        let (unused_tx, _unused_rx) = mpsc::channel();
        desktop.connection = Some(network::host(
            Ipv4Addr::LOCALHOST,
            0,
            unused_tx,
            ctx.clone(),
        ));
        let (reply, _receiver) = mpsc::channel();
        desktop
            .network_sender
            .send(network::Event::Listening("invitación".into()))
            .unwrap();
        desktop
            .network_sender
            .send(network::Event::Request {
                peer: "127.0.0.1:1234".parse().unwrap(),
                reply,
            })
            .unwrap();
        desktop
            .frames
            .put(egui::ColorImage::filled([1, 1], Color32::WHITE))
            .unwrap();
        desktop.process_events(&ctx);
        assert_eq!(desktop.invitation, "invitación");
        assert_eq!(desktop.network_status, "Solicitud de acceso");
        assert!(desktop.request.is_some());
        assert!(desktop.image.is_some());

        desktop
            .network_sender
            .send(network::Event::Finished(Ok(network::EndReason::Local)))
            .unwrap();
        desktop.process_events(&ctx);
        assert!(desktop.invitation.is_empty());
        assert!(desktop.request.is_none());
        assert!(desktop.image.is_none());
        assert_eq!(desktop.network_status, "Sin conexión");
    }

    #[test]
    fn disconnecting_host_restores_disconnected_state() {
        let ctx = egui::Context::default();
        let mut desktop = desktop_without_monitor_events();
        desktop.connection = Some(network::host(
            Ipv4Addr::LOCALHOST,
            0,
            desktop.network_sender.clone(),
            ctx.clone(),
        ));
        let deadline = Instant::now() + Duration::from_secs(10);
        while desktop.invitation.is_empty() && Instant::now() < deadline {
            desktop.process_events(&ctx);
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !desktop.invitation.is_empty(),
            "El anfitrión no inició: {:?}",
            desktop.error
        );
        desktop.connection.as_ref().unwrap().cancel();
        desktop.network_status = "Desconectando...".into();
        while desktop.connection.is_some() && Instant::now() < deadline {
            desktop.process_events(&ctx);
            thread::sleep(Duration::from_millis(10));
        }
        assert!(desktop.connection.is_none());
        assert_eq!(desktop.network_status, "Sin conexión");
        assert!(desktop.invitation.is_empty());
    }

    #[test]
    fn queued_network_events_do_not_restore_a_cancelled_session() {
        let ctx = egui::Context::default();
        let mut desktop = desktop_without_monitor_events();
        let (unused_tx, _unused_rx) = mpsc::channel();
        desktop.connection = Some(network::host(
            Ipv4Addr::LOCALHOST,
            0,
            unused_tx,
            ctx.clone(),
        ));
        desktop.disconnect();
        let (reply, receiver) = mpsc::channel();
        desktop
            .network_sender
            .send(network::Event::Listening("old invitation".into()))
            .unwrap();
        desktop
            .network_sender
            .send(network::Event::Request {
                peer: "127.0.0.1:1234".parse().unwrap(),
                reply,
            })
            .unwrap();
        desktop
            .network_sender
            .send(network::Event::Status("Conectado".into()))
            .unwrap();
        desktop.process_events(&ctx);
        assert!(desktop.invitation.is_empty());
        assert!(desktop.request.is_none());
        assert_eq!(desktop.network_status, "Desconectando...");
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn remote_disconnect_is_shown_as_status_not_error() {
        let ctx = egui::Context::default();
        let mut desktop = desktop_without_monitor_events();
        desktop
            .network_sender
            .send(network::Event::Finished(Ok(
                network::EndReason::ConnectionEnded,
            )))
            .unwrap();
        desktop.process_events(&ctx);
        assert_eq!(
            desktop.network_status,
            "El otro equipo se desconectó o se perdió la conexión"
        );
        assert!(desktop.error.is_none());
    }

    #[test]
    fn clipboard_is_not_written_after_disconnect() {
        let ctx = egui::Context::default();
        let mut desktop = desktop_without_monitor_events();
        let (unused_tx, _unused_rx) = mpsc::channel();
        desktop.connection = Some(network::host(
            Ipv4Addr::LOCALHOST,
            0,
            unused_tx,
            ctx.clone(),
        ));
        desktop.clipboard_authorized = true;
        desktop.clipboard_enabled = true;
        desktop.disconnect();
        desktop
            .network_sender
            .send(network::Event::ClipboardReceived("ignored".into()))
            .unwrap();
        desktop.process_events(&ctx);
        assert!(desktop.clipboard.is_none());
        assert!(!desktop.clipboard_enabled);
    }
}
