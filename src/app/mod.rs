use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use eframe::egui::{self, TextureHandle};
use zeroize::{Zeroize, Zeroizing};

use crate::{
    capture::{self, MonitorInfo},
    discovery::Discovery,
    network, unattended,
};

mod tray;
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
    remote_password: Zeroizing<String>,
    setup_password: Zeroizing<String>,
    unattended: Option<unattended::Config>,
    unattended_path: Option<std::path::PathBuf>,
    download_directory: Option<std::path::PathBuf>,
    autostart_enabled: bool,
    tray: Option<tray::Tray>,
    tray_attempted: bool,
    tray_checked: std::time::Instant,
    window_hidden: bool,
    start_in_tray: bool,
    exit_requested: bool,
    request: Option<(std::net::SocketAddr, Sender<network::Approval>)>,
    request_mouse: bool,
    request_keyboard: bool,
    request_switch_monitor: bool,
    remote_monitors: Vec<MonitorInfo>,
    remote_monitor: Option<u32>,
    monitor_pending: bool,
    monitor_list_pending: bool,
    monitor_error: Option<String>,
    viewer_controls_open: bool,
    clipboard_authorized: bool,
    clipboard_available: bool,
    clipboard_error: Option<String>,
    features_available: bool,
    mouse_authorized: bool,
    mouse_enabled: bool,
    keyboard_authorized: bool,
    keyboard_enabled: bool,
    keyboard_active: bool,
    keyboard_modifiers: u8,
    keyboard_pressed: Vec<egui::Key>,
    mouse_pressed: [bool; 3],
    last_mouse_move: Option<std::time::Instant>,
    pending_mouse_move: Option<(u16, u16)>,
    file_offer: Option<(String, u64)>,
    transfer_status: String,
    network_status: String,
}

impl Desktop {
    pub(crate) fn new(ctx: &egui::Context) -> Self {
        view::configure_theme(ctx);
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
        let (unattended_path, unattended, config_error) = match unattended::config_path() {
            Ok(path) => match unattended::load(&path) {
                Ok(config) => (Some(path), config, None),
                Err(error) => (Some(path), None, Some(error)),
            },
            Err(error) => (None, None, Some(error)),
        };
        let (autostart_enabled, autostart_error) = match unattended::autostart_enabled() {
            Ok(enabled) => (enabled, None),
            Err(error) => (false, Some(error)),
        };
        let download_directory = unattended
            .as_ref()
            .map(|config| config.download_dir.clone())
            .or_else(|| {
                directories::UserDirs::new()
                    .and_then(|dirs| dirs.download_dir().map(std::path::Path::to_path_buf))
            });
        let mut desktop = Self {
            monitors: Vec::new(),
            selected: 0,
            image: None,
            busy: false,
            error: config_error.or(autostart_error).or(network_error),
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
            remote_password: Zeroizing::new(String::new()),
            setup_password: Zeroizing::new(String::new()),
            unattended,
            unattended_path,
            download_directory,
            autostart_enabled,
            tray: None,
            tray_attempted: false,
            tray_checked: std::time::Instant::now(),
            window_hidden: false,
            start_in_tray: std::env::args_os().any(|arg| arg == "--tray"),
            exit_requested: false,
            request: None,
            request_mouse: false,
            request_keyboard: false,
            request_switch_monitor: false,
            remote_monitors: Vec::new(),
            remote_monitor: None,
            monitor_pending: false,
            monitor_list_pending: false,
            monitor_error: None,
            viewer_controls_open: false,
            clipboard_authorized: false,
            clipboard_available: false,
            clipboard_error: None,
            features_available: false,
            mouse_authorized: false,
            mouse_enabled: false,
            keyboard_authorized: false,
            keyboard_enabled: false,
            keyboard_active: false,
            keyboard_modifiers: 0,
            keyboard_pressed: Vec::new(),
            mouse_pressed: [false; 3],
            last_mouse_move: None,
            pending_mouse_move: None,
            file_offer: None,
            transfer_status: String::new(),
            network_status: "Sin conexión".into(),
        };
        let startup_error = desktop.error.take();
        desktop.refresh(ctx);
        if startup_error.is_some() {
            desktop.error = startup_error;
        }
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
        self.connection = Some(network::viewer_with_password(
            std::mem::take(&mut self.remote_invitation),
            std::mem::take(&mut *self.remote_password),
            self.network_sender.clone(),
            self.frames.clone(),
            ctx.clone(),
        ));
    }

    fn start_unattended(&mut self, ctx: &egui::Context) {
        if let Err(error) = unattended::check_desktop() {
            self.error = Some(error);
            return;
        }
        let Some(config) = self.unattended.as_ref() else {
            return;
        };
        let mut matches = self
            .monitors
            .iter()
            .filter(|monitor| monitor.name == config.monitor_name);
        let Some(monitor) = matches.next() else {
            self.error =
                Some("La pantalla configurada para acceso desatendido no está disponible".into());
            return;
        };
        if matches.next().is_some() {
            self.error = Some("Hay varias pantallas con el mismo nombre; no se puede identificar la pantalla configurada".into());
            return;
        }
        self.error = None;
        self.role = Some(SessionRole::Host);
        self.network_status = "Iniciando acceso desatendido...".into();
        self.connection = Some(network::host_unattended(
            config.clone(),
            monitor.id,
            self.network_sender.clone(),
            ctx.clone(),
        ));
    }

    fn enable_unattended(&mut self, ctx: &egui::Context) {
        let result = (|| {
            unattended::check_desktop()?;
            let path = self
                .unattended_path
                .as_ref()
                .ok_or("No hay carpeta de configuración")?;
            let directory = self
                .download_directory
                .clone()
                .ok_or("Selecciona una carpeta para recibir archivos")?;
            let monitor = self
                .monitors
                .get(self.selected)
                .ok_or("Selecciona una pantalla")?;
            if self
                .monitors
                .iter()
                .filter(|item| item.name == monitor.name)
                .count()
                != 1
            {
                return Err("La pantalla seleccionada no tiene un nombre único".into());
            }
            let ip = *self
                .addresses
                .get(self.selected_address)
                .ok_or("Selecciona una dirección de red")?;
            let config = unattended::Config::create(
                ip,
                monitor.name.clone(),
                directory,
                &self.setup_password,
            )?;
            unattended::save(path, &config)?;
            Ok::<_, String>(config)
        })();
        self.setup_password.zeroize();
        match result {
            Ok(config) => {
                self.unattended = Some(config);
                self.tray_attempted = false;
                self.start_unattended(ctx);
            }
            Err(error) => self.error = Some(error),
        }
    }

    fn disable_unattended(&mut self) {
        let result = (|| {
            unattended::set_autostart(false)?;
            let path = self
                .unattended_path
                .as_ref()
                .ok_or("No hay carpeta de configuración")?;
            unattended::remove(path)
        })();
        match result {
            Ok(()) => {
                if self.role == Some(SessionRole::Host) {
                    self.disconnect();
                }
                self.unattended = None;
                self.autostart_enabled = false;
                self.tray = None;
                self.tray_attempted = false;
            }
            Err(error) => self.error = Some(error),
        }
    }

    fn set_autostart(&mut self, enabled: bool) {
        let result = unattended::set_autostart(enabled);
        match result {
            Ok(()) => self.autostart_enabled = enabled,
            Err(error) => self.error = Some(error),
        }
    }

    fn disconnect(&mut self) {
        if let Some(connection) = &self.connection {
            connection.cancel();
            self.request = None;
            self.invitation.clear();
            self.clipboard_available = false;
            self.clipboard_error = None;
            self.mouse_enabled = false;
            self.keyboard_enabled = false;
            self.keyboard_active = false;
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

    fn process_events(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.receiver.try_recv() {
            self.busy = false;
            match event {
                Event::Monitors(Ok(monitors)) => {
                    self.monitors = monitors;
                    self.selected = 0;
                    if let Some(config) = &self.unattended {
                        if let Some(index) = self
                            .monitors
                            .iter()
                            .position(|monitor| monitor.name == config.monitor_name)
                        {
                            self.selected = index;
                        }
                        if let Some(index) = self
                            .addresses
                            .iter()
                            .position(|address| address == config.address.ip())
                        {
                            self.selected_address = index;
                        }
                    }
                    self.image = None;
                    if self.monitors.is_empty() {
                        self.error = Some("No se encontraron pantallas.".to_owned());
                    } else if self.unattended.is_some() && self.connection.is_none() {
                        self.start_unattended(ctx);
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
                        self.request_mouse = false;
                        self.request_keyboard = false;
                        self.request_switch_monitor = false;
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
                        if self.unattended.is_none() {
                            self.invitation.clear();
                        }
                        self.clipboard_authorized = clipboard;
                    }
                    if let Some(discovery) = &mut self.discovery {
                        if let Err(error) = discovery.unadvertise() {
                            self.discovery_error = Some(error);
                        }
                    }
                }
                network::Event::ClipboardAuthorized(authorized) => {
                    if self.connection.as_ref().is_some_and(|connection| {
                        !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                    }) {
                        self.clipboard_authorized = authorized;
                    }
                }
                network::Event::ClipboardAvailable(available) => {
                    if self.clipboard_authorized
                        && self.connection.as_ref().is_some_and(|connection| {
                            !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                        })
                    {
                        self.clipboard_available = available;
                        if available {
                            self.clipboard_error = None;
                        }
                    }
                }
                network::Event::ClipboardError(error) => {
                    if self.clipboard_authorized
                        && self.connection.as_ref().is_some_and(|connection| {
                            !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                        })
                    {
                        self.clipboard_available = false;
                        self.clipboard_error = Some(error);
                    }
                }
                network::Event::ClipboardReceived(text) => {
                    drop(text);
                    if !self.connection.as_ref().is_some_and(|connection| {
                        !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                    }) {
                        continue;
                    }
                    self.clipboard_error =
                        Some("No se pudo sincronizar el portapapeles recibido".into());
                }
                network::Event::RemoteMonitors { monitors, active } => {
                    if self.role == Some(SessionRole::Viewer)
                        && self.connection.as_ref().is_some_and(|connection| {
                            !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                        })
                    {
                        self.remote_monitors = monitors;
                        self.remote_monitor = Some(active);
                        self.monitor_list_pending = false;
                        self.monitor_error = None;
                    }
                }
                network::Event::MonitorChanged(id) => {
                    if self.role == Some(SessionRole::Viewer)
                        && self.monitor_pending
                        && self.connection.as_ref().is_some_and(|connection| {
                            !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                        })
                    {
                        self.remote_monitor = Some(id);
                        self.monitor_pending = false;
                        self.monitor_error = None;
                        self.image = None;
                        if let Err(error) = self.frames.take() {
                            self.error = Some(error);
                        }
                    }
                }
                network::Event::MonitorError(error) => {
                    if self.role == Some(SessionRole::Viewer)
                        && self.connection.as_ref().is_some_and(|connection| {
                            !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                        })
                    {
                        self.monitor_pending = false;
                        self.monitor_list_pending = false;
                        self.monitor_error = Some(error);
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
                network::Event::KeyboardAuthorized(authorized) => {
                    if self.connection.as_ref().is_some_and(|connection| {
                        !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                    }) {
                        self.keyboard_authorized = authorized;
                    }
                }
                network::Event::KeyboardRevoked => {
                    self.keyboard_authorized = false;
                    self.keyboard_enabled = false;
                    self.keyboard_active = false;
                    self.keyboard_pressed.clear();
                    self.keyboard_modifiers = 0;
                }
                network::Event::UnattendedSession => {
                    if self.role == Some(SessionRole::Viewer) {
                        if let Some(connection) = &self.connection {
                            if !connection.stop.load(std::sync::atomic::Ordering::SeqCst) {
                                self.mouse_enabled = true;
                                self.keyboard_enabled = true;
                            }
                        }
                    }
                }
                network::Event::HostReady => {
                    if self.unattended.is_none()
                        || !self.connection.as_ref().is_some_and(|connection| {
                            !connection.stop.load(std::sync::atomic::Ordering::SeqCst)
                        })
                    {
                        continue;
                    }
                    self.clipboard_authorized = false;
                    self.clipboard_available = false;
                    self.clipboard_error = None;
                    self.mouse_authorized = false;
                    self.keyboard_authorized = false;
                    self.features_available = false;
                    self.file_offer = None;
                    if self.transfer_status.starts_with("Recibiendo archivo") {
                        self.error = Some("La transferencia se interrumpió; el archivo incompleto permanece en el destino.".into());
                    }
                    self.transfer_status.clear();
                    if let Some(discovery) = &mut self.discovery {
                        if let Err(error) = network::invite_address(&self.invitation)
                            .and_then(|address| discovery.advertise(address))
                        {
                            self.discovery_error = Some(error);
                        }
                    }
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
                    if self.start_in_tray {
                        self.start_in_tray = false;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    }
                    let partial_file = self.transfer_status.starts_with("Recibiendo archivo");
                    self.connection = None;
                    self.role = None;
                    self.invitation.clear();
                    self.request = None;
                    self.request_mouse = false;
                    self.request_keyboard = false;
                    self.request_switch_monitor = false;
                    self.remote_monitors.clear();
                    self.remote_monitor = None;
                    self.monitor_pending = false;
                    self.monitor_list_pending = false;
                    self.monitor_error = None;
                    self.viewer_controls_open = false;
                    self.clipboard_authorized = false;
                    self.clipboard_available = false;
                    self.clipboard_error = None;
                    self.features_available = false;
                    self.mouse_authorized = false;
                    self.mouse_enabled = false;
                    self.keyboard_authorized = false;
                    self.keyboard_enabled = false;
                    self.keyboard_active = false;
                    self.keyboard_modifiers = 0;
                    self.keyboard_pressed.clear();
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
            Ok(Some(frame)) if !self.monitor_pending => {
                if let Some(texture) = &mut self.image {
                    texture.set(frame, Default::default());
                } else {
                    self.image = Some(ctx.load_texture("pantalla", frame, Default::default()));
                }
            }
            Ok(_) => {}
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
            remote_password: Zeroizing::new(String::new()),
            setup_password: Zeroizing::new(String::new()),
            unattended: None,
            unattended_path: None,
            download_directory: None,
            autostart_enabled: false,
            tray: None,
            tray_attempted: false,
            tray_checked: std::time::Instant::now(),
            window_hidden: false,
            start_in_tray: false,
            exit_requested: false,
            request: None,
            request_mouse: false,
            request_keyboard: false,
            request_switch_monitor: false,
            remote_monitors: Vec::new(),
            remote_monitor: None,
            monitor_pending: false,
            monitor_list_pending: false,
            monitor_error: None,
            viewer_controls_open: false,
            clipboard_authorized: false,
            clipboard_available: false,
            clipboard_error: None,
            features_available: false,
            mouse_authorized: false,
            mouse_enabled: false,
            keyboard_authorized: false,
            keyboard_enabled: false,
            keyboard_active: false,
            keyboard_modifiers: 0,
            keyboard_pressed: Vec::new(),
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
    fn monitor_switch_discards_stale_frames_until_confirmation() {
        let ctx = egui::Context::default();
        let mut desktop = desktop_without_monitor_events();
        desktop.role = Some(SessionRole::Viewer);
        let (unused_tx, _unused_rx) = mpsc::channel();
        desktop.connection = Some(network::host(
            Ipv4Addr::LOCALHOST,
            0,
            unused_tx,
            ctx.clone(),
        ));
        desktop.remote_monitor = Some(0);
        desktop.monitor_pending = true;
        desktop
            .frames
            .put(egui::ColorImage::filled([1, 1], Color32::RED))
            .unwrap();
        desktop.process_events(&ctx);
        assert!(desktop.image.is_none());

        desktop
            .frames
            .put(egui::ColorImage::filled([1, 1], Color32::RED))
            .unwrap();
        desktop
            .network_sender
            .send(network::Event::MonitorChanged(1))
            .unwrap();
        desktop.process_events(&ctx);
        assert_eq!(desktop.remote_monitor, Some(1));
        assert!(!desktop.monitor_pending);
        assert!(desktop.image.is_none());

        desktop
            .frames
            .put(egui::ColorImage::filled([2, 2], Color32::BLUE))
            .unwrap();
        desktop.process_events(&ctx);
        assert_eq!(desktop.image.as_ref().unwrap().size(), [2, 2]);
    }

    #[test]
    fn unattended_session_enables_viewer_controls_only_while_connected() {
        let ctx = egui::Context::default();
        let mut desktop = desktop_without_monitor_events();
        desktop.role = Some(SessionRole::Viewer);
        let (unused_tx, _unused_rx) = mpsc::channel();
        desktop.connection = Some(network::host(
            Ipv4Addr::LOCALHOST,
            0,
            unused_tx,
            ctx.clone(),
        ));
        desktop
            .network_sender
            .send(network::Event::UnattendedSession)
            .unwrap();
        desktop.process_events(&ctx);
        assert!(desktop.mouse_enabled);
        assert!(desktop.keyboard_enabled);

        desktop.disconnect();
        desktop
            .network_sender
            .send(network::Event::UnattendedSession)
            .unwrap();
        desktop.process_events(&ctx);
        assert!(!desktop.mouse_enabled);
        assert!(!desktop.keyboard_enabled);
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
        desktop.disconnect();
        desktop
            .network_sender
            .send(network::Event::ClipboardReceived("ignored".into()))
            .unwrap();
        desktop.process_events(&ctx);
        assert!(desktop.error.is_none());
        assert!(desktop.clipboard_error.is_none());
    }
}
