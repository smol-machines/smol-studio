use super::Studio;
use crate::{design, navigation_ui::Destination};
use eframe::egui::{self, RichText};
use smol_studio::docker::Kind;

impl Studio {
    pub(super) fn help_page(&mut self, ui: &mut egui::Ui) {
        design::page(ui, "help-page", |ui| {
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
                ui.label(
                    "Use the smol Docker context to list Studio containers from your terminal.",
                );
                ui.horizontal_wrapped(|ui| {
                    let command = "docker --context smol ps -a";
                    ui.code(command);
                    if ui.add(design::copy_button("Copy")).clicked() {
                        ui.ctx().copy_text(command.into());
                    }
                });
                if ui
                    .add_enabled(
                        !self.docker.navigating(),
                        egui::Link::new("Open containers"),
                    )
                    .clicked()
                {
                    self.navigate(Destination::Docker(Kind::Containers));
                }
            });
            ui.add_space(18.0);
            design::eyebrow(ui, "Documentation");
            const DOCS: &str = "https://www.smolmachines.com/docs";
            for (label, page) in [
                ("Smol documentation", ""),
                (
                    "Machines and lifecycle",
                    "/introduction/concepts/machines-and-lifecycle",
                ),
                ("Docker in a machine", "/guides/docker-in-a-machine"),
                ("Kubernetes in a microVM", "/guides/kubernetes-in-a-microvm"),
                (
                    "Isolation, networking, and credentials",
                    "/introduction/concepts/isolation-networking-credentials",
                ),
                ("Smol Cloud quick start", "/cloud"),
                ("smol CLI reference", "/local/smol-cli-reference"),
            ] {
                ui.hyperlink_to(RichText::new(label).size(14.0), format!("{DOCS}{page}"));
            }
            ui.add_space(18.0);
            design::eyebrow(ui, "Support");
            for (label, url) in [
                (
                    "Docker engine guide",
                    "https://github.com/smol-machines/smolvm/blob/main/docs/docker-engine.md",
                ),
                (
                    "smolvm on GitHub",
                    "https://github.com/smol-machines/smolvm",
                ),
                ("Smol community on Discord", "https://discord.gg/E5r8rEWY9J"),
            ] {
                ui.hyperlink_to(RichText::new(label).size(14.0), url);
            }
        });
    }
}
