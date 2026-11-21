use crate::design;
use eframe::egui::{self, RichText};
use smol_studio::linux_install::{
    InstalledVersions, RestoreRequest, installed_versions, restore_version,
};
use std::sync::mpsc::{self, Receiver};

enum Outcome {
    Inventory(InstalledVersions),
    Restored(String),
}

#[derive(Default)]
pub struct View {
    pub open: bool,
    inventory: Option<InstalledVersions>,
    selected: Option<String>,
    job: Option<Receiver<Result<Outcome, String>>>,
    restoring: bool,
    review: bool,
    error: Option<String>,
    feedback: Option<String>,
}

impl View {
    pub fn mutating(&self) -> bool {
        self.restoring
    }

    pub fn open(&mut self, ctx: &egui::Context) {
        *self = Self {
            open: true,
            ..Self::default()
        };
        self.refresh(ctx);
    }

    fn start(
        &mut self,
        ctx: &egui::Context,
        operation: impl FnOnce() -> Result<Outcome, String> + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        self.job = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(operation());
            ctx.request_repaint();
        });
    }

    fn refresh(&mut self, ctx: &egui::Context) {
        self.error = None;
        self.review = false;
        self.start(ctx, || {
            installed_versions()
                .map(Outcome::Inventory)
                .map_err(|e| e.to_string())
        });
    }

    fn poll(&mut self) {
        let Some(job) = &self.job else {
            return;
        };
        let result = match job.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("The installation task stopped unexpectedly; refresh the version list.".into())
            }
        };
        self.job = None;
        self.restoring = false;
        match result {
            Ok(Outcome::Inventory(inventory)) => {
                if !inventory
                    .versions
                    .iter()
                    .any(|v| Some(&v.id) == self.selected.as_ref())
                {
                    self.selected = Some(inventory.current.clone());
                }
                self.inventory = Some(inventory);
            }
            Ok(Outcome::Restored(id)) => {
                if let Some(inventory) = &mut self.inventory {
                    inventory.current = id;
                }
                self.review = false;
                self.feedback = Some("Version selected. Quit and reopen Studio to use it.".into());
            }
            Err(error) => {
                self.error = Some(error);
                self.feedback = None;
                self.review = false;
            }
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.poll();
        let ctx = ui.ctx().clone();
        let mut back = false;
        let mut refresh = false;
        let mut restore = None;
        let busy = self.job.is_some();
        ui.label(design::heading("Installed versions", 18.0));
        ui.label(RichText::new("Restore an installed version of Studio.").size(13.0));
        ui.label(
            RichText::new(
                "Running workloads keep their current runtime. Saved data is not rolled back.",
            )
            .size(12.0)
            .color(design::palette(ui).muted),
        );
        ui.add_space(14.0);
        let before_error = ui.cursor().top();
        if let Some(error) = &self.error {
            design::error_notice(ui, "Could not finish the installation task.", error);
            ui.label("Refresh the list before trying again.");
            ui.add_space(8.0);
        }
        let error_height = ui.cursor().top() - before_error;
        egui::ScrollArea::vertical().id_salt("installed-studio-versions")
                .max_height((ctx.content_rect().height() - 340.0 - error_height).clamp(130.0, 300.0))
                .auto_shrink([false, false]).show(ui, |ui| {
                    if let Some(inventory) = &self.inventory {
                        for version in &inventory.versions {
                            design::card(ui.ctx()).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.add_enabled_ui(!busy, |ui| {
                                    let label = format!("{} · {}", version.version, &version.id[..12]);
                                    if ui.radio_value(&mut self.selected, Some(version.id.clone()), label).changed() {
                                        self.review = false;
                                        self.feedback = None;
                                    }
                                });
                                if version.id == inventory.current {
                                    ui.label(RichText::new("Selected for the next launch").size(11.5).color(design::palette(ui).muted));
                                }
                                if let Some(age) = version.installed.and_then(|t| t.elapsed().ok()) {
                                    let age = age.as_secs();
                                    let label = if age < 60 { "Installed just now".into() }
                                        else if age < 3600 { format!("Installed {} min ago", age / 60) }
                                        else if age < 86400 { format!("Installed {} hr ago", age / 3600) }
                                        else if age < 172800 { "Installed 1 day ago".into() }
                                        else { format!("Installed {} days ago", age / 86400) };
                                    ui.label(RichText::new(label).size(11.5).color(design::palette(ui).muted));
                                }
                            });
                            ui.add_space(8.0);
                        }
                        if inventory.versions.len() < 2 {
                            ui.label("Previous versions will appear here after you install an update.");
                        }
                        if !inventory.warnings.is_empty() {
                            ui.collapsing("Unavailable versions", |ui| {
                                for warning in &inventory.warnings { ui.label(warning); }
                            });
                        }
                    } else if !busy {
                        ui.label("Install the packaged Linux app with smol-studio --install to manage its versions here.");
                    }
                });
        ui.add_space(12.0);
        if self.review {
            ui.label(
                RichText::new("Use the selected version the next time Studio opens?").strong(),
            );
            ui.add_space(8.0);
        }
        if let Some(message) = &self.feedback {
            ui.label(RichText::new(message).color(design::palette(ui).green));
            ui.add_space(8.0);
        }
        ui.separator();
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            back = ui
                .add_enabled(!self.restoring, egui::Button::new("Back to Settings"))
                .clicked();
            refresh = ui
                .add_enabled(!busy, egui::Button::new("Refresh"))
                .clicked();
            if busy {
                ui.spinner();
                ui.label(if self.restoring {
                    "Verifying…"
                } else {
                    "Loading…"
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let choice = self.inventory.as_ref().and_then(|inventory| {
                    inventory
                        .versions
                        .iter()
                        .find(|v| {
                            Some(&v.id) == self.selected.as_ref() && v.id != inventory.current
                        })
                        .map(|v| RestoreRequest {
                            current: inventory.current.clone(),
                            target: v.id.clone(),
                        })
                });
                if ui
                    .add_enabled(
                        !busy && choice.is_some(),
                        design::primary(
                            ui,
                            if self.review {
                                "Restore version"
                            } else {
                                "Review restore"
                            },
                        ),
                    )
                    .clicked()
                {
                    if self.review {
                        restore = choice;
                    } else {
                        self.review = true;
                    }
                }
            });
        });
        if refresh {
            self.refresh(&ctx);
        }
        if let Some(request) = restore {
            self.restoring = true;
            self.error = None;
            self.feedback = None;
            self.start(&ctx, move || {
                restore_version(&request)
                    .map(|_| Outcome::Restored(request.target))
                    .map_err(|e| e.to_string())
            });
        }
        if back {
            self.open = false;
        }
    }
}
