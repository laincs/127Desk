use eframe::egui::{self, Color32, RichText, Stroke, TextureHandle};

use super::{Desktop, SessionRole};

const BG: Color32 = Color32::from_rgb(18, 20, 24);
const PANEL: Color32 = Color32::from_rgb(27, 30, 35);
const BORDER: Color32 = Color32::from_rgb(53, 57, 64);
const MUTED: Color32 = Color32::from_rgb(174, 180, 190);
const RED: Color32 = Color32::from_rgb(178, 57, 61);

pub(super) fn configure_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = BG;
    style.visuals.window_fill = PANEL;
    style.visuals.extreme_bg_color = Color32::from_rgb(21, 23, 28);
    style.visuals.selection.bg_fill = RED;
    style.visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    style.visuals.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(231, 234, 239);
    for widget in [
        &mut style.visuals.widgets.inactive,
        &mut style.visuals.widgets.hovered,
        &mut style.visuals.widgets.active,
        &mut style.visuals.widgets.open,
    ] {
        widget.corner_radius = 6.into();
        widget.bg_stroke = Stroke::new(1.0_f32, BORDER);
    }
    style.visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(39, 42, 48);
    style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(39, 42, 48);
    style.visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(53, 57, 64);
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(53, 57, 64);
    style.visuals.widgets.active.weak_bg_fill = Color32::from_rgb(61, 65, 73);
    style.visuals.widgets.active.bg_fill = Color32::from_rgb(61, 65, 73);
    style.visuals.widgets.open.weak_bg_fill = Color32::from_rgb(53, 57, 64);
    style.visuals.widgets.open.bg_fill = Color32::from_rgb(53, 57, 64);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.interact_size.y = 30.0;
    ctx.set_style(style);
}

fn card(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(8)
        .inner_margin(20)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            content(ui);
        })
        .response
}

fn constrain_content_width(ui: &mut egui::Ui) {
    ui.set_max_width(ui.available_width().min(1200.0));
}

fn label(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(13.0).color(MUTED));
}

fn eyebrow(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(11.0).strong().color(MUTED));
}

fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).strong().color(Color32::WHITE))
        .fill(RED)
        .min_size(egui::vec2(128.0, 36.0))
}

fn display_image(ui: &mut egui::Ui, image: &TextureHandle) -> egui::Response {
    let size = image.size_vec2();
    let scale = (ui.available_width() / size.x).min(1.0);
    ui.add(
        egui::Image::new(image)
            .fit_to_exact_size(size * scale)
            .sense(egui::Sense::click_and_drag()),
    )
}

impl Desktop {
    fn share_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) -> egui::Response {
        card(ui, |ui| {
            ui.set_min_height(310.0);
            eyebrow(ui, "ESTE DISPOSITIVO");
            ui.add_space(6.0);
            ui.heading("Compartir pantalla");
            ui.add_space(18.0);

            label(ui, "Pantalla");
            let selected_name = self
                .monitors
                .get(self.selected)
                .map(|monitor| monitor.name.as_str())
                .unwrap_or("Sin pantallas");
            let previous = self.selected;
            ui.add_enabled_ui(
                !self.busy && self.connection.is_none() && !self.monitors.is_empty(),
                |ui| {
                    egui::ComboBox::from_id_salt("monitors")
                        .width(ui.available_width())
                        .truncate()
                        .selected_text(selected_name)
                        .show_ui(ui, |ui| {
                            for (index, monitor) in self.monitors.iter().enumerate() {
                                ui.selectable_value(&mut self.selected, index, &monitor.name);
                            }
                        });
                },
            );
            if self.selected != previous {
                self.image = None;
            }
            ui.add_space(12.0);
            label(ui, "Dirección de red");
            let selected = self
                .addresses
                .get(self.selected_address)
                .map(ToString::to_string)
                .unwrap_or_else(|| "Sin interfaz disponible".into());
            ui.add_enabled_ui(self.connection.is_none(), |ui| {
                egui::ComboBox::from_id_salt("network_interface")
                    .width(ui.available_width())
                    .truncate()
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        for (index, address) in self.addresses.iter().enumerate() {
                            ui.selectable_value(
                                &mut self.selected_address,
                                index,
                                address.to_string(),
                            );
                        }
                    });
            });

            ui.add_space(18.0);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        self.connection.is_none()
                            && !self.busy
                            && self.unattended.is_none()
                            && !self.monitors.is_empty()
                            && !self.addresses.is_empty(),
                        primary("Crear invitación"),
                    )
                    .clicked()
                {
                    self.start_host(ctx);
                }
                if ui
                    .add_enabled(
                        !self.busy && self.connection.is_none(),
                        egui::Button::new("Actualizar").min_size(egui::vec2(0.0, 36.0)),
                    )
                    .clicked()
                {
                    self.refresh(ctx);
                }
                if ui
                    .add_enabled(
                        !self.busy && self.connection.is_none() && !self.monitors.is_empty(),
                        egui::Button::new("Vista previa").min_size(egui::vec2(0.0, 36.0)),
                    )
                    .clicked()
                {
                    self.capture(ctx);
                }
            });

            if !self.invitation.is_empty() {
                ui.add_space(18.0);
                ui.separator();
                ui.add_space(10.0);
                eyebrow(ui, "INVITACIÓN PRIVADA");
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.invitation)
                            .password(true)
                            .interactive(false)
                            .margin(egui::Margin::symmetric(10, 6))
                            .desired_width(200.0),
                    );
                    if ui.button("Copiar").clicked() {
                        ctx.copy_text(self.invitation.clone());
                    }
                });
                label(ui, "Compártela por un canal seguro.");
            }

            if let Some((peer, reply)) = self.request.take() {
                ui.add_space(16.0);
                ui.separator();
                ui.add_space(10.0);
                ui.label(RichText::new("Solicitud de acceso").strong().size(16.0));
                label(ui, &format!("{peer} solicita ver tu pantalla"));
                label(
                    ui,
                    "El portapapeles de texto se sincronizará automáticamente.",
                );
                ui.checkbox(&mut self.request_mouse, "Permitir control del mouse");
                ui.checkbox(&mut self.request_keyboard, "Permitir teclado remoto");
                ui.checkbox(
                    &mut self.request_switch_monitor,
                    "Permitir cambiar de pantalla",
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(primary("Aceptar")).clicked() {
                        if let Err(error) = reply.send(crate::network::Approval {
                            accepted: true,
                            clipboard: true,
                            mouse: self.request_mouse,
                            keyboard: self.request_keyboard,
                            switch_monitor: self.request_switch_monitor,
                        }) {
                            self.error =
                                Some(format!("La solicitud ya no está disponible: {error}"));
                        }
                    } else if ui.button("Rechazar").clicked() {
                        if let Err(error) = reply.send(false.into()) {
                            self.error =
                                Some(format!("La solicitud ya no está disponible: {error}"));
                        }
                    } else {
                        self.request = Some((peer, reply));
                    }
                });
            }
        })
    }

    fn unattended_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        card(ui, |ui| {
            ui.label(RichText::new("Acceso desatendido").strong());
            if self.unattended.is_none() {
                label(ui, "Una contraseña dará control completo sin aprobación. Guárdala en un lugar seguro.");
                ui.add_space(6.0);
                ui.add_enabled_ui(self.connection.is_none() && !self.busy, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut *self.setup_password)
                            .password(true)
                            .hint_text("Contraseña (mínimo 12 bytes)")
                            .margin(egui::Margin::symmetric(10, 6))
                            .desired_width(ui.available_width()),
                    );
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Carpeta para archivos").clicked() {
                            if let Some(directory) = rfd::FileDialog::new().pick_folder() {
                                self.download_directory = Some(directory);
                            }
                        }
                        if let Some(directory) = &self.download_directory {
                            label(ui, &directory.display().to_string());
                        } else {
                            label(ui, "Selecciona una carpeta.");
                        }
                    });
                    if ui.button("Activar acceso desatendido").clicked() {
                        self.enable_unattended(ctx);
                    }
                });
            } else {
                label(
                    ui,
                    "Activado: la invitación y la contraseña permiten control completo.",
                );
                let mut autostart = self.autostart_enabled;
                if ui
                    .checkbox(&mut autostart, "Iniciar con mi sesión de usuario")
                    .changed()
                {
                    self.set_autostart(autostart);
                }
                ui.horizontal_wrapped(|ui| {
                    if self.connection.is_none() && ui.button("Iniciar escucha").clicked() {
                        self.start_unattended(ctx);
                    }
                    if self.tray.is_some() && ui.button("Ocultar en bandeja").clicked() {
                        self.hide_in_tray(ctx);
                    }
                    if self.tray.is_none() && ui.button("Reintentar bandeja").clicked() {
                        self.tray_attempted = false;
                    }
                    if ui.button("Desactivar acceso desatendido").clicked() {
                        self.disable_unattended();
                    }
                });
            }
        });
    }

    fn connect_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) -> egui::Response {
        card(ui, |ui| {
            ui.set_min_height(310.0);
            eyebrow(ui, "OTRO DISPOSITIVO");
            ui.add_space(6.0);
            ui.heading("Conectar");
            ui.add_space(18.0);
            label(ui, "Invitación");
            ui.add_space(4.0);
            ui.add_enabled(
                self.connection.is_none(),
                egui::TextEdit::singleline(&mut self.remote_invitation)
                    .password(true)
                    .hint_text("Pega la invitación")
                    .margin(egui::Margin::symmetric(10, 6))
                    .desired_width(ui.available_width()),
            );
            ui.add_space(8.0);
            label(ui, "Contraseña de acceso desatendido (opcional)");
            ui.add_space(4.0);
            ui.add_enabled(
                self.connection.is_none(),
                egui::TextEdit::singleline(&mut *self.remote_password)
                    .password(true)
                    .hint_text("Contraseña")
                    .margin(egui::Margin::symmetric(10, 6))
                    .desired_width(ui.available_width()),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        self.connection.is_none() && !self.remote_invitation.trim().is_empty(),
                        primary("Conectar"),
                    )
                    .clicked()
                {
                    self.start_viewer(ctx);
                }
            });

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);
            eyebrow(ui, "EQUIPOS EN LA RED LOCAL");
            ui.add_space(6.0);
            if let Some(error) = &self.discovery_error {
                ui.colored_label(Color32::LIGHT_RED, error);
            } else if let Some(discovery) = &self.discovery {
                let mut found = false;
                for peer in discovery.peers() {
                    found = true;
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(&peer.name).strong());
                        label(ui, &peer.address.ip().to_string());
                    });
                }
                if !found {
                    label(ui, "No hay equipos disponibles.");
                }
                label(ui, "Para conectar necesitas su invitación.");
            }
        })
    }

    fn home_cards(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) -> [egui::Response; 2] {
        if ui.available_width() >= 700.0 {
            ui.columns(2, |columns| {
                [
                    self.share_card(&mut columns[0], ctx),
                    self.connect_card(&mut columns[1], ctx),
                ]
            })
        } else {
            let share = self.share_card(ui, ctx);
            ui.add_space(12.0);
            let connect = self.connect_card(ui, ctx);
            [share, connect]
        }
    }

    fn clipboard_controls(&mut self, ui: &mut egui::Ui) {
        if !self.clipboard_authorized {
            return;
        }
        if let Some(error) = &self.clipboard_error {
            ui.colored_label(Color32::LIGHT_RED, error);
            return;
        }
        label(
            ui,
            if self.clipboard_available {
                "Portapapeles de texto sincronizado automáticamente (máximo 64 KiB)."
            } else {
                "Esperando el portapapeles del otro equipo."
            },
        );
    }

    fn monitor_controls(&mut self, ui: &mut egui::Ui) {
        if let Some(error) = &self.monitor_error {
            ui.colored_label(Color32::LIGHT_RED, error);
        }
        let Some(current) = self.remote_monitor else {
            if self.monitor_error.is_some()
                && ui
                    .add_enabled(
                        !self.monitor_list_pending,
                        egui::Button::new("Reintentar pantallas"),
                    )
                    .clicked()
            {
                self.refresh_remote_monitors();
            }
            return;
        };
        let mut selected = current;
        ui.horizontal_wrapped(|ui| {
            ui.label("Pantalla remota");
            let name = self
                .remote_monitors
                .iter()
                .position(|monitor| monitor.id == current)
                .map(|index| format!("{}: {}", index + 1, self.remote_monitors[index].name))
                .unwrap_or_else(|| "No disponible".into());
            ui.add_enabled_ui(!self.monitor_pending && !self.monitor_list_pending, |ui| {
                egui::ComboBox::from_id_salt("remote-monitor")
                    .width(180.0)
                    .truncate()
                    .selected_text(name)
                    .show_ui(ui, |ui| {
                        for (index, monitor) in self.remote_monitors.iter().enumerate() {
                            ui.selectable_value(
                                &mut selected,
                                monitor.id,
                                format!("{}: {}", index + 1, monitor.name),
                            );
                        }
                    });
                if ui.button("Actualizar pantallas").clicked() {
                    self.refresh_remote_monitors();
                }
            });
        });
        if selected != current && !self.monitor_pending && !self.monitor_list_pending {
            self.release_mouse();
            self.release_keyboard();
            let result = self
                .connection
                .as_ref()
                .filter(|connection| !connection.stop.load(std::sync::atomic::Ordering::SeqCst))
                .ok_or_else(|| "No hay una sesión activa".to_owned())
                .and_then(|connection| connection.select_monitor(selected));
            match result {
                Ok(()) => {
                    self.monitor_pending = true;
                    self.monitor_error = None;
                    self.image = None;
                }
                Err(error) => self.monitor_error = Some(error),
            }
        }
        if self.monitor_pending {
            label(ui, "Cambiando de pantalla...");
        }
    }

    fn refresh_remote_monitors(&mut self) {
        let result = self
            .connection
            .as_ref()
            .ok_or_else(|| "No hay una sesión activa".to_owned())
            .and_then(|connection| connection.list_monitors());
        match result {
            Ok(()) => self.monitor_list_pending = true,
            Err(error) => self.monitor_error = Some(error),
        }
    }

    fn feature_controls(&mut self, ui: &mut egui::Ui) {
        if !self.features_available {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if self.role == Some(SessionRole::Viewer) {
                if self.mouse_authorized {
                    if ui
                        .checkbox(&mut self.mouse_enabled, "Controlar mouse")
                        .changed()
                        && !self.mouse_enabled
                    {
                        self.release_mouse();
                    }
                }
                if self.keyboard_authorized {
                    if ui
                        .checkbox(&mut self.keyboard_enabled, "Controlar teclado")
                        .changed()
                        && !self.keyboard_enabled
                    {
                        self.release_keyboard();
                    }
                    label(ui, "Haz clic en la pantalla para escribir.");
                }
                if ui.button("Enviar archivo").clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_title("Seleccionar archivo para enviar")
                        .pick_file()
                    {
                        if let Some(connection) = &self.connection {
                            if let Err(error) = connection.offer_file(path) {
                                self.error = Some(error);
                            }
                        }
                    }
                }
            } else {
                if self.mouse_authorized && ui.button("Revocar control del mouse").clicked() {
                    if let Some(connection) = &self.connection {
                        match connection.revoke_mouse() {
                            Ok(()) => self.mouse_authorized = false,
                            Err(error) => self.error = Some(error),
                        }
                    }
                }
                if self.keyboard_authorized && ui.button("Revocar teclado").clicked() {
                    if let Some(connection) = &self.connection {
                        match connection.revoke_keyboard() {
                            Ok(()) => self.keyboard_authorized = false,
                            Err(error) => self.error = Some(error),
                        }
                    }
                }
            }
        });
        if let Some((name, size)) = self.file_offer.clone() {
            ui.label(format!("Archivo solicitado: {name} ({size} bytes)"));
            ui.horizontal(|ui| {
                if ui.button("Elegir destino y aceptar").clicked() {
                    let path = rfd::FileDialog::new()
                        .set_title("Guardar archivo recibido")
                        .set_file_name(name)
                        .save_file();
                    if let Some(connection) = &self.connection {
                        match connection.file_decision(path) {
                            Ok(()) => self.file_offer = None,
                            Err(error) => self.error = Some(error),
                        }
                    }
                }
                if ui.button("Rechazar archivo").clicked() {
                    if let Some(connection) = &self.connection {
                        match connection.file_decision(None) {
                            Ok(()) => self.file_offer = None,
                            Err(error) => self.error = Some(error),
                        }
                    }
                }
            });
        }
        if !self.transfer_status.is_empty() {
            label(ui, &self.transfer_status);
        }
    }

    fn release_mouse(&mut self) {
        self.pending_mouse_move = None;
        for index in 0..3 {
            if self.mouse_pressed[index] {
                if let Some(connection) = &self.connection {
                    if let Err(error) = connection.mouse_button(index as u8, false) {
                        self.error = Some(error);
                        self.disconnect();
                        break;
                    }
                }
                self.mouse_pressed[index] = false;
            }
        }
    }

    fn hide_in_tray(&mut self, ctx: &egui::Context) {
        match super::tray::Tray::ensure_available() {
            Ok(()) if self.tray.is_some() => {
                self.window_hidden = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
            Ok(()) => self.error = Some("La bandeja no está activa".into()),
            Err(error) => {
                self.tray = None;
                self.error = Some(error);
                self.window_hidden = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            }
        }
    }

    fn release_keyboard(&mut self) {
        if self.keyboard_active {
            if let Some(connection) = &self.connection {
                if let Err(error) = connection.keyboard_release() {
                    self.error = Some(error);
                    self.disconnect();
                }
            }
        }
        self.keyboard_active = false;
        self.keyboard_modifiers = 0;
        self.keyboard_pressed.clear();
    }

    fn remote_keyboard(&mut self, ui: &egui::Ui, response: &egui::Response) {
        if !self.keyboard_enabled || !self.keyboard_authorized {
            return;
        }
        if response.clicked() {
            response.request_focus();
        }
        if !response.has_focus() || !ui.input(|input| input.focused) {
            self.release_keyboard();
            return;
        }
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
        self.keyboard_active = true;
        let events = ui.input(|input| input.events.clone());
        let mut skip_next_text = false;
        for event in events {
            if std::mem::take(&mut skip_next_text) && matches!(&event, egui::Event::Text(_)) {
                continue;
            }
            let result = match event {
                egui::Event::Text(text) if !text.is_empty() => self
                    .connection
                    .as_ref()
                    .ok_or_else(|| "No hay una sesión activa".to_owned())
                    .and_then(|connection| connection.keyboard_text(text)),
                event @ (egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_)) => {
                    let key = match event {
                        egui::Event::Copy => egui::Key::C,
                        egui::Event::Cut => egui::Key::X,
                        egui::Event::Paste(_) => egui::Key::V,
                        _ => unreachable!(),
                    };
                    let modifiers = ui.input(|input| input.modifiers);
                    let flags =
                        1 | (u8::from(modifiers.alt) << 1) | (u8::from(modifiers.shift) << 2);
                    let result = self
                        .connection
                        .as_ref()
                        .ok_or_else(|| "No hay una sesión activa".to_owned())
                        .and_then(|connection| {
                            if flags != self.keyboard_modifiers {
                                connection.keyboard_modifiers(flags)?;
                            }
                            connection.keyboard_key(key, true)?;
                            connection.keyboard_key(key, false)
                        });
                    if result.is_ok() {
                        self.keyboard_modifiers = flags;
                    }
                    result
                }
                egui::Event::Key {
                    key,
                    pressed,
                    modifiers,
                    ..
                } => {
                    let special = matches!(
                        key,
                        egui::Key::ArrowDown
                            | egui::Key::ArrowLeft
                            | egui::Key::ArrowRight
                            | egui::Key::ArrowUp
                            | egui::Key::Escape
                            | egui::Key::Tab
                            | egui::Key::Backspace
                            | egui::Key::Enter
                            | egui::Key::Insert
                            | egui::Key::Delete
                            | egui::Key::Home
                            | egui::Key::End
                            | egui::Key::PageUp
                            | egui::Key::PageDown
                            | egui::Key::F1
                            | egui::Key::F2
                            | egui::Key::F3
                            | egui::Key::F4
                            | egui::Key::F5
                            | egui::Key::F6
                            | egui::Key::F7
                            | egui::Key::F8
                            | egui::Key::F9
                            | egui::Key::F10
                            | egui::Key::F11
                            | egui::Key::F12
                    );
                    if crate::remote_keyboard::map_key(key).is_none()
                        || !(special
                            || (pressed && (modifiers.ctrl || modifiers.alt))
                            || (!pressed && self.keyboard_pressed.contains(&key)))
                    {
                        continue;
                    }
                    skip_next_text = pressed && !special && (modifiers.ctrl || modifiers.alt);
                    let flags = u8::from(modifiers.ctrl)
                        | (u8::from(modifiers.alt) << 1)
                        | (u8::from(modifiers.shift) << 2);
                    let result = self
                        .connection
                        .as_ref()
                        .ok_or_else(|| "No hay una sesión activa".to_owned())
                        .and_then(|connection| {
                            if flags != self.keyboard_modifiers {
                                connection.keyboard_modifiers(flags)?;
                            }
                            connection.keyboard_key(key, pressed)
                        });
                    if result.is_ok() {
                        self.keyboard_modifiers = flags;
                        if pressed && !self.keyboard_pressed.contains(&key) {
                            self.keyboard_pressed.push(key);
                        } else if !pressed {
                            self.keyboard_pressed.retain(|held| *held != key);
                        }
                    }
                    result
                }
                egui::Event::WindowFocused(false) => {
                    self.release_keyboard();
                    return;
                }
                _ => continue,
            };
            if let Err(error) = result {
                self.error = Some(error);
                self.disconnect();
                return;
            }
        }
        let modifiers = ui.input(|input| input.modifiers);
        let flags = u8::from(modifiers.ctrl)
            | (u8::from(modifiers.alt) << 1)
            | (u8::from(modifiers.shift) << 2);
        if flags != self.keyboard_modifiers {
            let result = self
                .connection
                .as_ref()
                .ok_or_else(|| "No hay una sesión activa".to_owned())
                .and_then(|connection| connection.keyboard_modifiers(flags));
            if let Err(error) = result {
                self.error = Some(error);
                self.disconnect();
            } else {
                self.keyboard_modifiers = flags;
            }
        }
    }
    fn remote_pointer(&mut self, ui: &egui::Ui, rect: egui::Rect, image_hovered: bool) {
        if !self.mouse_enabled || !self.mouse_authorized {
            return;
        }
        let events = ui.input(|input| input.events.clone());
        for event in events {
            match event {
                egui::Event::PointerMoved(pos)
                    if (image_hovered && rect.contains(pos))
                        || self.mouse_pressed.iter().any(|pressed| *pressed) =>
                {
                    self.pending_mouse_move = Some(pointer_coordinates(rect, pos));
                }
                egui::Event::PointerMoved(_) => self.pending_mouse_move = None,
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } => {
                    let index = match button {
                        egui::PointerButton::Primary => 0,
                        egui::PointerButton::Secondary => 1,
                        egui::PointerButton::Middle => 2,
                        _ => continue,
                    };
                    if (pressed && image_hovered && rect.contains(pos))
                        || (!pressed && self.mouse_pressed[index])
                    {
                        let (x, y) = pointer_coordinates(rect, pos);
                        if let Some(connection) = &self.connection {
                            let result = connection
                                .mouse_move(x, y)
                                .and_then(|_| connection.mouse_button(index as u8, pressed));
                            if let Err(error) = result {
                                self.error = Some(error);
                                self.disconnect();
                                return;
                            }
                        }
                        self.mouse_pressed[index] = pressed;
                        self.pending_mouse_move = None;
                        self.last_mouse_move = Some(std::time::Instant::now());
                    }
                }
                egui::Event::MouseWheel { delta, .. } if delta.y != 0.0 => {
                    if let Some(pos) = ui.input(|input| input.pointer.hover_pos()) {
                        if image_hovered && rect.contains(pos) {
                            let (x, y) = pointer_coordinates(rect, pos);
                            let steps = if delta.y > 0.0 { -1 } else { 1 };
                            if let Some(connection) = &self.connection {
                                let result = connection
                                    .mouse_move(x, y)
                                    .and_then(|_| connection.mouse_scroll(steps));
                                if let Err(error) = result {
                                    self.error = Some(error);
                                    self.disconnect();
                                    return;
                                }
                            }
                            self.pending_mouse_move = None;
                            self.last_mouse_move = Some(std::time::Instant::now());
                            ui.input_mut(|input| input.smooth_scroll_delta = egui::Vec2::ZERO);
                        }
                    }
                }
                egui::Event::WindowFocused(false) => self.release_mouse(),
                _ => {}
            }
        }
        if let Some((x, y)) = self.pending_mouse_move {
            let now = std::time::Instant::now();
            let remaining = self
                .last_mouse_move
                .map_or(std::time::Duration::ZERO, |last| {
                    std::time::Duration::from_millis(50).saturating_sub(now.duration_since(last))
                });
            if remaining.is_zero() {
                if let Some(connection) = &self.connection {
                    if let Err(error) = connection.mouse_move(x, y) {
                        self.error = Some(error);
                        self.disconnect();
                        return;
                    }
                }
                self.pending_mouse_move = None;
                self.last_mouse_move = Some(now);
            } else {
                ui.ctx().request_repaint_after(remaining);
            }
        }
    }

    fn viewer_session(&mut self, ui: &mut egui::Ui) -> Option<egui::Rect> {
        ui.horizontal(|ui| {
            if ui
                .selectable_label(self.viewer_controls_open, "Controles")
                .clicked()
            {
                self.viewer_controls_open = !self.viewer_controls_open;
            }
            if ui.button("Desconectar").clicked() {
                self.disconnect();
            }
            let status = self
                .error
                .as_deref()
                .or(self.monitor_error.as_deref())
                .or(self.clipboard_error.as_deref())
                .or((!self.transfer_status.is_empty()).then_some(self.transfer_status.as_str()))
                .unwrap_or(&self.network_status);
            ui.add(egui::Label::new(RichText::new(status).color(MUTED)).truncate())
                .on_hover_text(status);
        });

        if self.viewer_controls_open {
            let mut open = true;
            egui::Window::new("Controles")
                .id(egui::Id::new("viewer-controls"))
                .open(&mut open)
                .default_pos(egui::pos2(8.0, 38.0))
                .default_width(340.0)
                .resizable(false)
                .show(ui.ctx(), |ui| {
                    egui::ScrollArea::vertical()
                        .max_height((ui.ctx().content_rect().height() - 100.0).max(100.0))
                        .show(ui, |ui| {
                            self.monitor_controls(ui);
                            self.feature_controls(ui);
                            self.clipboard_controls(ui);
                        });
                });
            self.viewer_controls_open = open;
        }

        let available = ui.available_size().max(egui::Vec2::ZERO);
        let (space, _) = ui.allocate_exact_size(available, egui::Sense::hover());
        if let Some(image) = self.image.clone() {
            let size = image.size_vec2();
            let scale = (space.width() / size.x).min(space.height() / size.y);
            if scale <= 0.0 {
                return None;
            }
            let rect = egui::Rect::from_center_size(space.center(), size * scale);
            let response = ui.put(
                rect,
                egui::Image::new(&image)
                    .fit_to_exact_size(rect.size())
                    .sense(egui::Sense::click_and_drag()),
            );
            self.remote_pointer(ui, response.rect, response.contains_pointer());
            self.remote_keyboard(ui, &response);
            Some(response.rect)
        } else {
            ui.painter().text(
                space.center(),
                egui::Align2::CENTER_CENTER,
                &self.network_status,
                egui::TextStyle::Body.resolve(ui.style()),
                MUTED,
            );
            None
        }
    }
}

fn pointer_coordinates(rect: egui::Rect, pos: egui::Pos2) -> (u16, u16) {
    let x = ((pos.x - rect.min.x) / rect.width()).clamp(0.0, 1.0);
    let y = ((pos.y - rect.min.y) / rect.height()).clamp(0.0, 1.0);
    (
        (x * f32::from(u16::MAX)).round() as u16,
        (y * f32::from(u16::MAX)).round() as u16,
    )
}

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.process_events(ctx);

        if self.unattended.is_some() && !self.tray_attempted {
            self.tray_attempted = true;
            match super::tray::Tray::new(ctx, frame) {
                Ok(tray) => {
                    self.tray = Some(tray);
                }
                Err(error) => {
                    self.error = Some(error);
                    self.start_in_tray = false;
                }
            }
        }
        if self.start_in_tray && self.tray.is_some() && !self.invitation.is_empty() {
            self.hide_in_tray(ctx);
            self.start_in_tray = false;
        }
        let action = match self.tray.as_ref().map(|tray| tray.poll()) {
            Some(Ok(action)) => action,
            Some(Err(error)) => {
                self.error = Some(error);
                self.tray = None;
                if self.window_hidden {
                    self.window_hidden = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                }
                None
            }
            None => None,
        };
        match action {
            Some(super::tray::Action::Show) => {
                self.window_hidden = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            Some(super::tray::Action::Disable) => {
                self.window_hidden = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                self.disable_unattended();
            }
            Some(super::tray::Action::Quit) => {
                self.exit_requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            None => {}
        }
        if ctx.input(|input| input.viewport().close_requested())
            && self.tray.is_some()
            && !self.exit_requested
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_in_tray(ctx);
        }
        if self.tray.is_some() {
            if self.tray_checked.elapsed() >= std::time::Duration::from_secs(5) {
                self.tray_checked = std::time::Instant::now();
                if let Err(error) = super::tray::Tray::ensure_available() {
                    self.tray = None;
                    self.error = Some(error);
                    if self.window_hidden {
                        self.window_hidden = false;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }

        if self.role != Some(SessionRole::Viewer) {
            egui::TopBottomPanel::top("header")
                .frame(
                    egui::Frame::new()
                        .fill(PANEL)
                        .inner_margin(egui::Margin::symmetric(24, 14))
                        .stroke(Stroke::new(1.0_f32, BORDER)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        egui::Frame::new()
                            .fill(RED)
                            .corner_radius(5)
                            .inner_margin(egui::Margin::symmetric(7, 4))
                            .show(ui, |ui| {
                                ui.label(RichText::new("127").strong().color(Color32::WHITE));
                            });
                        ui.label(RichText::new("127Desk").strong().size(18.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&self.network_status).size(13.0).color(MUTED),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&self.network_status);
                        });
                    });
                });
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(
                if self.role == Some(SessionRole::Viewer) {
                    0
                } else {
                    24
                },
            ))
            .show(ctx, |ui| {
                if self.role == Some(SessionRole::Viewer) {
                    self.viewer_session(ui);
                    return;
                }
                egui::ScrollArea::vertical().show(ui, |ui| {
                    constrain_content_width(ui);
                    ui.heading(RichText::new("Escritorio remoto").size(24.0));
                    label(
                        ui,
                        "Comparte tu pantalla o conéctate a otro equipo de tu red.",
                    );
                    ui.add_space(10.0);

                    self.home_cards(ui, ctx);
                    ui.add_space(12.0);
                    self.unattended_card(ui, ctx);
                    if self.connection.is_some() {
                        ui.add_space(12.0);
                        card(ui, |ui| {
                            ui.label(RichText::new("Sesión actual").strong());
                            self.clipboard_controls(ui);
                            self.feature_controls(ui);
                            if ui.button("Desconectar").clicked() {
                                self.disconnect();
                            }
                        });
                    }
                    if let Some(image) = &self.image {
                        ui.add_space(16.0);
                        card(ui, |ui| {
                            eyebrow(ui, "VISTA PREVIA");
                            display_image(ui, image);
                        });
                    }

                    if self.busy {
                        ui.add_space(10.0);
                        ui.spinner();
                    }
                    if let Some(error) = &self.error {
                        ui.add_space(12.0);
                        ui.colored_label(Color32::LIGHT_RED, error);
                    }
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_control_remains_visible_without_mouse_permission() {
        let ctx = egui::Context::default();
        let mut desktop = super::super::tests::desktop_without_monitor_events();
        desktop.role = Some(SessionRole::Viewer);
        desktop.features_available = true;
        desktop.keyboard_authorized = true;
        desktop.mouse_authorized = false;
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| desktop.feature_controls(ui));
        });
        assert!(output.shapes.iter().any(|shape| matches!(
            &shape.shape,
            egui::Shape::Text(text) if text.galley.job.text == "Controlar teclado"
        )));
    }

    #[test]
    fn pointer_coordinates_follow_and_clamp_to_image() {
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(200.0, 100.0));
        assert_eq!(pointer_coordinates(rect, rect.min), (0, 0));
        assert_eq!(pointer_coordinates(rect, rect.max), (u16::MAX, u16::MAX));
        assert_eq!(
            pointer_coordinates(rect, egui::pos2(-10.0, 200.0)),
            (0, u16::MAX)
        );
    }

    #[test]
    fn pointer_motion_flushes_without_wheel_and_after_throttling() {
        let ctx = egui::Context::default();
        let mut desktop = super::super::tests::desktop_without_monitor_events();
        desktop.mouse_authorized = true;
        desktop.mouse_enabled = true;
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200.0, 100.0));
        let input = |events| egui::RawInput {
            screen_rect: Some(rect),
            events,
            ..Default::default()
        };
        let _ = ctx.run(
            input(vec![egui::Event::PointerMoved(egui::pos2(20.0, 30.0))]),
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| desktop.remote_pointer(ui, rect, true));
            },
        );
        assert!(desktop.pending_mouse_move.is_none());
        assert!(desktop.last_mouse_move.is_some());

        desktop.last_mouse_move =
            Some(std::time::Instant::now() + std::time::Duration::from_secs(1));
        let _ = ctx.run(
            input(vec![egui::Event::PointerMoved(egui::pos2(40.0, 60.0))]),
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| desktop.remote_pointer(ui, rect, true));
            },
        );
        assert_eq!(
            desktop.pending_mouse_move,
            Some(pointer_coordinates(rect, egui::pos2(40.0, 60.0)))
        );
        desktop.last_mouse_move =
            Some(std::time::Instant::now() - std::time::Duration::from_millis(100));
        let _ = ctx.run(input(vec![]), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| desktop.remote_pointer(ui, rect, true));
        });
        assert!(desktop.pending_mouse_move.is_none());
    }

    #[test]
    fn remote_view_fits_window_and_uses_at_least_ninety_percent_for_matching_screens() {
        for size in [[1280.0, 720.0], [1920.0, 1080.0]] {
            let ctx = egui::Context::default();
            configure_theme(&ctx);
            let mut desktop = super::super::tests::desktop_without_monitor_events();
            desktop.image = Some(ctx.load_texture(
                "remote-test",
                egui::ColorImage::filled([160, 90], Color32::BLACK),
                Default::default(),
            ));
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size[0], size[1]));
            let mut rect = None;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(window),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new())
                        .show(ctx, |ui| rect = desktop.viewer_session(ui));
                },
            );
            let rect = rect.unwrap();
            assert!(window.contains_rect(rect), "{rect:?}");
            assert!(rect.width() >= size[0] * 0.9, "{rect:?}");
            assert!(rect.height() >= size[1] * 0.9, "{rect:?}");
            assert!(rect.area() >= window.area() * 0.9, "{rect:?}");
            assert!((rect.width() / rect.height() - 16.0 / 9.0).abs() < 0.01);
        }
    }

    #[test]
    fn viewer_handles_wheel_over_remote_image() {
        let ctx = egui::Context::default();
        let mut desktop = super::super::tests::desktop_without_monitor_events();
        desktop.mouse_authorized = true;
        desktop.image = Some(ctx.load_texture(
            "remote-wheel-test",
            egui::ColorImage::filled([160, 90], Color32::BLACK),
            Default::default(),
        ));
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let input = |events| egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let _ = ctx.run(
            input(vec![egui::Event::PointerMoved(egui::pos2(640.0, 360.0))]),
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new())
                    .show(ctx, |ui| {
                        desktop.viewer_session(ui);
                    });
            },
        );
        desktop.mouse_enabled = true;
        let _ = ctx.run(
            input(vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, -1.0),
                modifiers: egui::Modifiers::NONE,
            }]),
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new())
                    .show(ctx, |ui| {
                        desktop.viewer_session(ui);
                    });
            },
        );
        assert!(desktop.last_mouse_move.is_some());
    }

    #[test]
    fn open_controls_do_not_send_wheel_events_to_remote_screen() {
        let ctx = egui::Context::default();
        configure_theme(&ctx);
        let mut desktop = super::super::tests::desktop_without_monitor_events();
        desktop.role = Some(SessionRole::Viewer);
        desktop.features_available = true;
        desktop.mouse_authorized = true;
        desktop.mouse_enabled = true;
        desktop.image = Some(ctx.load_texture(
            "remote-menu-test",
            egui::ColorImage::filled([160, 90], Color32::BLACK),
            Default::default(),
        ));
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let mut frame = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new())
                        .show(ctx, |ui| {
                            desktop.viewer_session(ui);
                        });
                },
            )
        };
        let _ = frame(vec![]);
        let _ = frame(vec![egui::Event::PointerMoved(egui::pos2(40.0, 15.0))]);
        let _ = frame(vec![egui::Event::PointerButton {
            pos: egui::pos2(40.0, 15.0),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }]);
        let _ = frame(vec![egui::Event::PointerButton {
            pos: egui::pos2(40.0, 15.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        let output = frame(vec![]);
        assert!(
            output.shapes.iter().any(|shape| matches!(
                &shape.shape,
                egui::Shape::Text(text) if text.galley.job.text == "Controlar mouse"
            )),
            "shapes: {:?}",
            output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some((text.galley.job.text.as_str(), text.pos)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        );
        let _ = frame(vec![
            egui::Event::PointerMoved(egui::pos2(40.0, 48.0)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, -1.0),
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        assert!(desktop.last_mouse_move.is_none());
    }

    #[test]
    fn monitor_selector_opens_inside_controls() {
        let ctx = egui::Context::default();
        let mut desktop = super::super::tests::desktop_without_monitor_events();
        desktop.viewer_controls_open = true;
        desktop.remote_monitor = Some(0);
        desktop.remote_monitors = vec![
            crate::capture::MonitorInfo {
                id: 0,
                name: "Principal".into(),
            },
            crate::capture::MonitorInfo {
                id: 1,
                name: "Secundaria".into(),
            },
        ];
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let mut frame = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        desktop.viewer_session(ui);
                    });
                },
            )
        };
        let _ = frame(vec![]);
        let output = frame(vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == "1: Principal" => {
                    Some(text.pos + egui::vec2(5.0, 5.0))
                }
                _ => None,
            })
            .expect("No se encontró el selector de pantalla");
        let _ = frame(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            let _ = frame(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        let output = frame(vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == "2: Secundaria" => {
                    Some(text.pos + egui::vec2(5.0, 5.0))
                }
                _ => None,
            })
            .expect("No se abrió la lista de pantallas");
        let _ = frame(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            let _ = frame(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        assert_eq!(
            desktop.monitor_error.as_deref(),
            Some("No hay una sesión activa")
        );
    }

    fn card_rects(width: f32, populated: bool) -> [egui::Rect; 2] {
        let ctx = egui::Context::default();
        configure_theme(&ctx);
        let mut desktop = super::super::tests::desktop_without_monitor_events();
        if populated {
            desktop.monitors.push(crate::capture::MonitorInfo {
                id: 1,
                name: "Long monitor name ".repeat(30),
            });
            desktop.addresses.push("192.168.1.1".parse().unwrap());
            desktop.invitation = "127desk:".to_owned() + &"a".repeat(500);
        }
        let mut rects = None;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 700.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().inner_margin(24))
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        constrain_content_width(ui);
                        let [share, connect] = desktop.home_cards(ui, ctx);
                        rects = Some([share.rect, connect.rect]);
                    });
                });
        });
        rects.unwrap()
    }

    #[test]
    fn cards_fit_the_window_and_stack_when_narrow() {
        for width in [500.0, 750.0, 1000.0, 1600.0] {
            let [share, connect] = card_rects(width, false);
            assert!(share.right() <= width - 23.0, "share: {share:?}");
            assert!(connect.right() <= width - 23.0, "connect: {connect:?}");
            if width < 748.0 {
                assert!(connect.top() > share.bottom());
            } else {
                assert!((share.top() - connect.top()).abs() < 1.0);
                assert!(connect.left() >= share.right());
                assert!(
                    (share.height() - connect.height()).abs() < 1.0,
                    "width {width}: share {share:?}, connect {connect:?}"
                );
            }
        }
    }

    #[test]
    fn long_monitor_names_and_invitations_stay_inside_cards() {
        for width in [500.0, 750.0, 1000.0] {
            let [share, connect] = card_rects(width, true);
            assert!(share.right() <= width - 23.0);
            assert!(connect.right() <= width - 23.0);
            if width >= 748.0 {
                assert!(share.right() <= connect.left());
            }
        }
    }
}
