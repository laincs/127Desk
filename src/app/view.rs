use eframe::egui::{self, Color32, RichText, Stroke, TextureHandle};

use super::{Desktop, SessionRole};

const BG: Color32 = Color32::from_rgb(18, 20, 25);
const PANEL: Color32 = Color32::from_rgb(29, 32, 39);
const BORDER: Color32 = Color32::from_rgb(52, 56, 67);
const MUTED: Color32 = Color32::from_rgb(163, 170, 183);
const RED: Color32 = Color32::from_rgb(197, 48, 53);

fn card(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(10)
        .inner_margin(20)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            content(ui);
        });
}

fn label(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(12.0).color(MUTED));
}

fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).strong().color(Color32::WHITE))
        .fill(RED)
        .min_size(egui::vec2(128.0, 36.0))
}

fn display_image(ui: &mut egui::Ui, image: &TextureHandle) {
    let size = image.size_vec2();
    let scale = (ui.available_width() / size.x).min(1.0);
    ui.add(egui::Image::new(image).fit_to_exact_size(size * scale));
}

impl Desktop {
    fn share_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        card(ui, |ui| {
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
                        .width(ui.available_width().min(300.0))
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
                    .width(ui.available_width().min(300.0))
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
                        egui::Button::new("Actualizar"),
                    )
                    .clicked()
                {
                    self.refresh(ctx);
                }
                if ui
                    .add_enabled(
                        !self.busy && self.connection.is_none() && !self.monitors.is_empty(),
                        egui::Button::new("Vista previa"),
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
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(primary("Aceptar")).clicked() {
                        if let Err(error) = reply.send(true) {
                            self.error =
                                Some(format!("La solicitud ya no está disponible: {error}"));
                        }
                    } else if ui.button("Rechazar").clicked() {
                        if let Err(error) = reply.send(false) {
                            self.error =
                                Some(format!("La solicitud ya no está disponible: {error}"));
                        }
                    } else {
                        self.request = Some((peer, reply));
                    }
                });
            }
        });
    }

    fn connect_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        card(ui, |ui| {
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
            if ui
                .add_enabled(
                    self.connection.is_none() && !self.remote_invitation.trim().is_empty(),
                    primary("Conectar"),
                )
                .clicked()
            {
                self.start_viewer(ctx);
            }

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
        });
    }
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
                    ui.set_max_width(1200.0);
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
                            if let Some(image) = &self.image {
                                ui.add_space(12.0);
                                display_image(ui, image);
                            } else {
                                ui.add_space(20.0);
                                label(ui, &self.network_status);
                            }
                        });
                    } else {
                        if ui.available_width() >= 700.0 {
                            ui.columns(2, |columns| {
                                self.share_card(&mut columns[0], ctx);
                                self.connect_card(&mut columns[1], ctx);
                            });
                        } else {
                            self.share_card(ui, ctx);
                            ui.add_space(12.0);
                            self.connect_card(ui, ctx);
                        }
                        if self.connection.is_some() {
                            ui.add_space(12.0);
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
