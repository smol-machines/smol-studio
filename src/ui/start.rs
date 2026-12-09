use super::*;
use crate::navigation_ui::Destination;
use smol_studio::docker::Kind;

impl Studio {
    pub(super) fn start_page(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(design::palette(ui).base).inner_margin(28))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.set_max_width(ui.available_width().min(760.0));
                    ui.label(design::heading("What are you working on?", 26.0));
                    ui.add_space(6.0);
                    ui.label(RichText::new("Start something new, or pick up where you left off.")
                        .color(design::palette(ui).muted));
                    ui.add_space(22.0);

                    design::card(ui.ctx()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(design::heading("Give your agent a sandboxed machine", 17.0));
                        ui.label("Connect Claude Code, Codex or another MCP client. Your agent can create machines, run commands in them and move them to the cloud, and you can watch its work here.");
                        ui.add_space(10.0);
                        self.agent_connection(ui);
                    });
                    ui.add_space(12.0);

                    design::card(ui.ctx()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(design::heading("Virtual Machines", 17.0));
                        ui.label("Create a machine for your tools, terminal and files, or open an existing local or cloud machine.");
                        ui.add_space(10.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui.add_enabled(self.local_ready(), egui::Button::new("New machine…")).clicked() {
                                self.workspace = Workspace::Machines;
                                self.create = Some(crate::new_machine_ui::Editor::default());
                            }
                            if ui.button("Open machines").clicked() {
                                self.navigate(Destination::Machines);
                            }
                        });
                    });
                    ui.add_space(12.0);

                    if !cfg!(windows) {
                        design::card(ui.ctx()).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(design::heading("Run a Compose project", 17.0));
                            ui.label("Open your project folder. Studio finds its Compose configuration and runs the services on this computer.");
                            ui.add_space(10.0);
                            if ui.add_enabled(self.docker.can_navigate(), design::primary(ui, "Open project…")).clicked() {
                                self.navigate(Destination::Docker(Kind::Containers));
                                self.docker.open_project(frame, ui.ctx());
                            }
                        });

                        ui.add_space(12.0);
                        design::card(ui.ctx()).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(design::heading("Bring your work from Docker Desktop", 17.0));
                            ui.label("Choose containers and their data to copy into Smol. Review the import before anything changes.");
                            ui.add_space(10.0);
                            if ui.add_enabled(!self.docker.navigating(), egui::Button::new("Import from Docker Desktop or OrbStack…")).clicked() {
                                self.workspace = Workspace::Containers;
                                self.docker.import_desktop(&self.runtime);
                            }
                        });
                        ui.add_space(22.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Already running something?").color(design::palette(ui).muted));
                            if ui.add_enabled(self.docker.can_navigate(), egui::Button::new("Open containers")).clicked() {
                                self.navigate(Destination::Docker(Kind::Containers));
                            }
                        });
                        ui.add_space(12.0);
                    }

                });
            });
    }
}
