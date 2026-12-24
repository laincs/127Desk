use eframe::egui::{self, Color32, RichText, Stroke, TextureHandle};

use super::{Desktop, SessionRole};

const BG: Color32 = Color32::from_rgb(18, 20, 25);
const PANEL: Color32 = Color32::from_rgb(29, 32, 39);
const BORDER: Color32 = Color32::from_rgb(52, 56, 67);
const MUTED: Color32 = Color32::from_rgb(163, 170, 183);
const RED: Color32 = Color32::from_rgb(197, 48, 53);

fn card(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(10)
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
    ui.label(RichText::new(text).size(12.0).color(MUTED));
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
            ui.set_min_height(260.0);
            label(ui, "ESTE DISPOSITIVO");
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
                label(ui, "INVITACIÓN PRIVADA");
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.invitation)
                            .password(true)
                            .interactive(false)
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
                ui.checkbox(
                    &mut self.request_clipboard,
                    "Permitir portapapeles de texto",
                );
                ui.checkbox(&mut self.request_mouse, "Permitir control del mouse");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(primary("Aceptar")).clicked() {
                        if let Err(error) = reply.send(crate::network::Approval {
                            accepted: true,
                            clipboard: self.request_clipboard,
                            mouse: self.request_mouse,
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

    fn connect_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) -> egui::Response {
        card(ui, |ui| {
            ui.set_min_height(260.0);
            label(ui, "OTRO DISPOSITIVO");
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

            ui.add_space(22.0);
            ui.separator();
            ui.add_space(12.0);
            label(ui, "EQUIPOS EN LA RED LOCAL");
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
        ui.horizontal_wrapped(|ui| {
            if self.role == Some(SessionRole::Viewer) {
                let previous = self.clipboard_enabled;
                if ui
                    .checkbox(&mut self.clipboard_enabled, "Permitir portapapeles")
                    .changed()
                {
                    let result = self
                        .connection
                        .as_ref()
                        .ok_or_else(|| "No hay una sesión activa".to_owned())
                        .and_then(|connection| {
                            connection.set_clipboard_permission(self.clipboard_enabled)
                        });
                    if let Err(error) = result {
                        self.clipboard_enabled = previous;
                        self.error = Some(error);
                    } else if !self.clipboard_enabled {
                        self.clipboard_available = false;
                    }
                }
            }
            if ui
                .add_enabled(
                    self.clipboard_available && self.clipboard_enabled,
                    egui::Button::new("Enviar portapapeles"),
                )
                .clicked()
            {
                self.send_clipboard();
            }
        });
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
            } else if self.mouse_authorized && ui.button("Revocar control del mouse").clicked() {
                if let Some(connection) = &self.connection {
                    match connection.revoke_mouse() {
                        Ok(()) => self.mouse_authorized = false,
                        Err(error) => self.error = Some(error),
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

    fn remote_pointer(&mut self, ui: &egui::Ui, rect: egui::Rect) {
        if !self.mouse_enabled || !self.mouse_authorized {
            return;
        }
        let events = ui.input(|input| input.events.clone());
        for event in events {
            match event {
                egui::Event::PointerMoved(pos)
                    if rect.contains(pos) || self.mouse_pressed.iter().any(|pressed| *pressed) =>
                {
                    self.pending_mouse_move = Some(pointer_coordinates(rect, pos));
                }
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
                    if (pressed && rect.contains(pos)) || (!pressed && self.mouse_pressed[index]) {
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
                        if rect.contains(pos) {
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
                    if let Some((x, y)) = self.pending_mouse_move {
                        let now = std::time::Instant::now();
                        let remaining =
                            self.last_mouse_move
                                .map_or(std::time::Duration::ZERO, |last| {
                                    std::time::Duration::from_millis(50)
                                        .saturating_sub(now.duration_since(last))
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
                egui::Event::WindowFocused(false) => self.release_mouse(),
                _ => {}
            }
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
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.process_events(ctx);

        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(18)
                    .stroke(Stroke::new(1.0_f32, BORDER)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("◆")
                            .color(Color32::from_rgb(240, 90, 90))
                            .size(22.0),
                    );
                    ui.heading("127Desk");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        label(ui, &self.network_status);
                    });
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(24))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    constrain_content_width(ui);
                    ui.heading(RichText::new("Escritorio remoto").size(26.0));
                    ui.add_space(18.0);

                    if self.role == Some(SessionRole::Viewer) {
                        card(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new("Pantalla remota").strong().size(18.0));
                                if ui.button("Desconectar").clicked() {
                                    self.disconnect();
                                }
                            });
                            self.clipboard_controls(ui);
                            self.feature_controls(ui);
                            if let Some(image) = &self.image {
                                ui.add_space(12.0);
                                let response = display_image(ui, image);
                                self.remote_pointer(ui, response.rect);
                            } else {
                                ui.add_space(20.0);
                                label(ui, &self.network_status);
                            }
                        });
                    } else {
                        self.home_cards(ui, ctx);
                        if self.connection.is_some() {
                            ui.add_space(12.0);
                            self.clipboard_controls(ui);
                            self.feature_controls(ui);
                            if ui.button("Desconectar").clicked() {
                                self.disconnect();
                            }
                        }
                        if let Some(image) = &self.image {
                            ui.add_space(16.0);
                            card(ui, |ui| {
                                label(ui, "VISTA PREVIA");
                                display_image(ui, image);
                            });
                        }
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
    fn pointer_coordinates_follow_and_clamp_to_image() {
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(200.0, 100.0));
        assert_eq!(pointer_coordinates(rect, rect.min), (0, 0));
        assert_eq!(pointer_coordinates(rect, rect.max), (u16::MAX, u16::MAX));
        assert_eq!(
            pointer_coordinates(rect, egui::pos2(-10.0, 200.0)),
            (0, u16::MAX)
        );
    }

    fn card_rects(width: f32, populated: bool) -> [egui::Rect; 2] {
        let ctx = egui::Context::default();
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
                assert!((share.height() - connect.height()).abs() < 1.0);
            }
        }
    }

    #[test]
    fn long_monitor_names_and_invitations_stay_inside_cards() {
        let [share, connect] = card_rects(750.0, true);
        assert!(share.right() <= connect.left());
        assert!(connect.right() <= 727.0);
    }
}
