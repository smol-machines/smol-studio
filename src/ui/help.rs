use super::Studio;
use crate::{design, navigation_ui::Destination};
use eframe::egui::{self, RichText};
use smol_studio::docker::Kind;

impl Studio {
    pub(super) fn help_page(&mut self, ui: &mut egui::Ui) {
        let colors = design::palette(ui);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(colors.base).inner_margin(22))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.set_max_width(ui.available_width().min(680.0));
                    ui.label(design::heading("Help", 26.0));
                    ui.add_space(18.0);
                    design::eyebrow(ui, "Using Studio");
                    design::card(ui.ctx()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(design::heading("Open a machine terminal", 16.0));
                        ui.label("Select a running virtual machine, then open its Console tab.");
                        if ui.link("Open machines").clicked() {
                            self.navigate(Destination::Machines);
                        }
                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(6.0);
                        ui.label(design::heading("Find your containers", 16.0));
                        ui.label("Use the smol Docker context to list Studio containers from your terminal.");
                        ui.horizontal_wrapped(|ui| {
                            let command = "docker --context smol ps -a";
                            ui.code(command);
                            if ui.small_button("Copy").clicked() {
                                ui.ctx().copy_text(command.into());
                            }
                        });
                        if ui.add_enabled(!self.docker.navigating(), egui::Link::new("Open containers")).clicked() {
                            self.navigate(Destination::Docker(Kind::Containers));
                        }
                    });
                    ui.add_space(18.0);
                    design::eyebrow(ui, "Documentation and support");
                    for (label, url) in [
                        ("Smol documentation", "https://www.smolmachines.com/docs/"),
                        ("Docker engine guide", "https://github.com/smol-machines/smolvm/blob/main/docs/docker-engine.md"),
                        ("smolvm on GitHub", "https://github.com/smol-machines/smolvm"),
                        ("Smol community on Discord", "https://discord.gg/E5r8rEWY9J"),
                    ] {
                        ui.hyperlink_to(RichText::new(label).size(14.0), url);
                    }
                });
            });
    }
}
