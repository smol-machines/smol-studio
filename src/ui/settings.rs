use super::*;

impl Studio {
    pub(super) fn installation_mutating(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.installation.mutating()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }
    pub(super) fn open_settings(&mut self) {
        if !self.settings {
            self.runtime_path = self.runtime.executable.to_string_lossy().into_owned();
            self.settings_error = None;
            self.settings_appearance_error = None;
            #[cfg(target_os = "macos")]
            {
                self.settings_menu_error = None;
            }
            self.settings_feedback = None;
            self.settings_scroll_error = false;
            self.settings = true;
        }
    }

    pub(super) fn finish_settings_check(
        &mut self,
        candidate: Runtime,
        result: Result<Payload, String>,
    ) {
        let result = (|| {
            let Payload::Machines(machines) = result? else {
                return Err("The CLI did not return a machine inventory.".into());
            };
            let changed = candidate != self.runtime;
            if changed && self.docker.agent_active() {
                return Err(
                    "Wait for the agent operation to finish before changing runtimes.".into(),
                );
            }
            if changed && self.kubernetes.mutating() {
                return Err(
                    "Wait for the Kubernetes operation to finish before changing runtimes.".into(),
                );
            }
            if changed {
                let mut preferences = smol_studio::preferences::Preferences::load()?;
                preferences.smol_cli = Some(candidate.executable.clone());
                self.cloud.set_local_runtime(candidate.clone())?;
                if let Err(error) = preferences.save() {
                    self.cloud.set_local_runtime(self.runtime.clone())?;
                    return Err(error);
                }
            }
            Ok((machines, changed))
        })();
        match result {
            Ok((machines, changed)) => {
                self.runtime = candidate;
                self.inventory.accept_snapshot();
                self.inventory_valid = true;
                self.machines = machines;
                self.schedule.completed(Instant::now());
                self.last_refresh = Some(Instant::now());
                if changed {
                    self.machine_consoles = Default::default();
                    self.selected = self.machines.first().map(|m| m.name.clone());
                    self.output = None;
                    self.console_machine = None;
                    self.console_snapshot = None;
                    self.logs.reset();
                    self.tab = Tab::Overview;
                } else if !self
                    .machines
                    .iter()
                    .any(|m| Some(&m.name) == self.selected.as_ref())
                {
                    self.selected = self.machines.first().map(|m| m.name.clone());
                    self.logs.reset();
                    self.tab = Tab::Overview;
                }
                self.error = None;
                self.refresh_error = false;
                self.settings_error = None;
                self.settings_feedback = Some(
                    if changed {
                        "Saved and connected."
                    } else {
                        "Connection verified."
                    }
                    .into(),
                );
                self.activity = "Ready".into();
            }
            Err(error) => {
                self.settings_error = Some(error);
                self.settings_scroll_error = true;
                self.settings_feedback = None;
                self.activity = "CLI connection check failed".into();
            }
        }
    }

    pub(super) fn settings_dialog(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if !self.settings {
            return;
        }
        #[cfg(target_os = "linux")]
        if self.installation.open {
            if self.installation.show(ctx) {
                self.settings = false;
            }
            return;
        }
        if let Some(Some(files)) = self.settings_picker.poll(ctx)
            && let Some(file) = files.first()
        {
            self.runtime_path = file.path().to_string_lossy().into_owned();
            self.settings_error = None;
            self.settings_feedback = None;
        }
        let checking = self.settings_candidate.is_some();
        let picking = self.settings_picker.is_open();
        let changed = std::path::Path::new(self.runtime_path.trim()) != self.runtime.executable;
        let mut open = true;
        let mut close = false;
        let mut connect = false;
        let mut window = egui::Window::new("Settings")
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .default_width(510.0);
        if !checking && !picking {
            window = window.open(&mut open);
        }
        window.show(ctx, |ui| {
            ui.set_width(510.0);
            let previous = ctx.options(|options| options.theme_preference);
            let mut appearance = previous;
            ui.horizontal(|ui| {
                ui.label(design::heading("Appearance", 16.0));
                ui.add_space(12.0);
                design::segmented(
                    ui,
                    &mut appearance,
                    &[
                        (egui::ThemePreference::System, "System"),
                        (egui::ThemePreference::Light, "Light"),
                        (egui::ThemePreference::Dark, "Dark"),
                    ],
                );
            });
            if appearance != previous {
                let saved = smol_studio::preferences::Preferences::load().and_then(
                    |mut preferences| {
                        preferences.dark_mode = match appearance {
                            egui::ThemePreference::System => None,
                            egui::ThemePreference::Light => Some(false),
                            egui::ThemePreference::Dark => Some(true),
                        };
                        preferences.save()
                    },
                );
                match saved {
                    Ok(()) => {
                        ctx.set_theme(appearance);
                        // Earlier panels still carry the old style in this pass.
                        ctx.request_discard("appearance changed");
                        self.settings_appearance_error = None;
                    }
                    Err(error) => self.settings_appearance_error = Some(error),
                }
            }
            ui.label(
                RichText::new("System follows your computer’s light or dark appearance automatically.")
                    .size(12.0)
                    .color(design::palette(ui).muted),
            );
            if let Some(error) = &self.settings_appearance_error {
                design::error_notice(ui, "Could not save appearance.", error);
            }
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(12.0);
            ui.add_enabled_ui(!checking && !picking, |ui| {
                design::segmented(
                    ui,
                    &mut self.account_settings,
                    &[(false, "Runtime"), (true, "Account")],
                );
            });
            ui.add_space(16.0);
            if self.account_settings {
                egui::ScrollArea::vertical()
                    .id_salt("settings-account")
                    .max_height((ctx.content_rect().height() - 330.0).clamp(160.0, 400.0))
                    .show(ui, |ui| self.cloud.account_ui(ui));
                ui.add_space(16.0);
                ui.separator();
                if ui.button("Done").clicked() || self.cloud.modal_open() {
                    close = true;
                }
                return;
            }
            ui.add_space(8.0);
            ui.label(design::heading("Local runtime", 18.0));
            ui.label(
                RichText::new("Studio uses the Smol CLI to manage your local machines.")
                    .size(12.0)
                    .color(design::palette(ui).muted),
            );
            ui.add_space(16.0);
            egui::ScrollArea::vertical()
                .id_salt(("studio-settings", &self.runtime.executable))
                .max_height((ctx.content_rect().height() - 450.0).clamp(160.0, 300.0))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.label(design::heading("Agent tools", 16.0));
                    ui.label("Let your coding agent run projects, manage and move local and cloud machines, monitor transfers, read logs, and obtain private app URLs through Studio.");
                    if let Some(error) = &self.agent_error {
                        ui.label(error);
                    } else if ui.button("Copy agent configuration").clicked() {
                        match smol_studio::agents::configuration() {
                            Ok(configuration) => {
                                ctx.copy_text(configuration);
                                self.settings_feedback = Some("Copied MCP configuration; add it to your agent and keep Studio open.".into());
                            }
                            Err(error) => self.settings_error = Some(error),
                        }
                    }
                    ui.add_space(16.0);
                    #[cfg(target_os = "macos")]
                    {
                        let mut visible = self.desktop_menu.status_visible();
                        if ui
                            .checkbox(&mut visible, "Show Smol Studio in the menu bar")
                            .changed()
                        {
                            let result = (|| {
                                let mut preferences =
                                    smol_studio::preferences::Preferences::load()?;
                                preferences.hide_menu_bar = !visible;
                                preferences.save()
                            })();
                            match result {
                                Ok(()) => {
                                    self.desktop_menu.set_status_visible(visible);
                                    self.settings_menu_error = None;
                                }
                                Err(error) => {
                                    self.settings_menu_error = Some(error);
                                }
                            }
                        }
                        if let Some(error) = &self.settings_menu_error {
                            design::error_notice(ui, "Could not save the menu-bar setting.", error);
                        }
                        ui.add_space(16.0);
                    }
                    design::card(ui.ctx()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let status = if self.inventory_valid {
                            format!(
                                "Connected · {} {}",
                                self.machines.len(),
                                if self.machines.len() == 1 {
                                    "machine"
                                } else {
                                    "machines"
                                }
                            )
                        } else {
                            "Unavailable".into()
                        };
                        design::property(ui, "Current connection", &status);
                    });
                    ui.add_space(16.0);
                    ui.label(design::heading("Smol CLI", 14.0));
                    ui.add_space(8.0);
                    design::card(ui.ctx()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add_enabled_ui(!checking && !picking, |ui| {
                            ui.label(
                                RichText::new("Installation path")
                                    .size(11.5)
                                    .color(design::palette(ui).muted),
                            );
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.runtime_path)
                                        .desired_width(f32::INFINITY)
                                        .margin(egui::Margin::symmetric(10, 8))
                                        .hint_text("Path to smol"),
                                )
                                .changed()
                            {
                                self.settings_error = None;
                                self.settings_feedback = None;
                            }
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                if ui.button("Choose file…").clicked() {
                                    self.settings_picker.open_executable(
                                        frame,
                                        &self.runtime_path,
                                        ctx,
                                    );
                                }
                                if ui.button("Use detected CLI").clicked() {
                                    self.runtime_path = Runtime::discover()
                                        .executable
                                        .to_string_lossy()
                                        .into_owned();
                                    self.settings_error = None;
                                    self.settings_feedback = None;
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.small_button("Copy path").clicked() {
                                            ctx.copy_text(self.runtime_path.clone());
                                        }
                                    },
                                );
                            });
                        });
                    });
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Studio checks the CLI before saving a new connection.")
                            .size(11.5)
                            .color(design::palette(ui).muted),
                    );
                    ui.add_space(12.0);
                    #[cfg(target_os = "linux")]
                    if ui
                        .add_enabled(
                            !checking && !picking,
                            egui::Button::new("Installed Studio versions…"),
                        )
                        .clicked()
                    {
                        self.installation.open(ctx);
                    }
                    if let Some(error) = &self.settings_error {
                        design::error_notice(ui, "Could not use this CLI.", error);
                        if std::mem::take(&mut self.settings_scroll_error) {
                            ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                        }
                    } else if !self.inventory_valid
                        && let Some(error) = &self.error
                    {
                        design::error_notice(ui, "The current CLI is unavailable.", error);
                    }
                    ui.collapsing("Connection details", |ui| {
                        ui.label(
                            RichText::new("Your machines keep running when you close Studio.")
                                .size(12.0)
                                .color(design::palette(ui).muted),
                        );
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("Current CLI")
                                .size(11.5)
                                .color(design::palette(ui).muted),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(self.runtime.executable.to_string_lossy())
                                    .monospace()
                                    .size(11.5),
                            )
                            .wrap(),
                        );
                        if ui.small_button("Copy current path").clicked() {
                            ctx.copy_text(self.runtime.executable.to_string_lossy().into_owned());
                        }
                        if let Some(path) = &self.runtime.state_dir {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("Machine data folder")
                                    .size(11.5)
                                    .color(design::palette(ui).muted),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(path.to_string_lossy()).monospace().size(11.5),
                                )
                                .wrap(),
                            );
                        }
                    });
                });
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if checking {
                    ui.spinner();
                    ui.label(
                        RichText::new("Checking CLI…")
                            .size(11.5)
                            .color(design::palette(ui).muted),
                    );
                } else if self.settings_error.is_some() {
                    ui.label(
                        RichText::new("Connection failed")
                            .size(11.5)
                            .color(design::palette(ui).red),
                    );
                } else if let Some(message) = &self.settings_feedback {
                    ui.label(
                        RichText::new(message)
                            .size(11.5)
                            .color(design::palette(ui).green),
                    );
                } else if changed {
                    ui.label(
                        RichText::new("Unsaved change")
                            .size(11.5)
                            .color(design::palette(ui).muted),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    connect = ui
                        .add_enabled(
                            self.pending.is_none()
                                && !picking
                                && !self.runtime_path.trim().is_empty(),
                            design::primary(
                                ui,
                                if changed {
                                    "Save & connect"
                                } else {
                                    "Check connection"
                                },
                            ),
                        )
                        .clicked();
                    close = ui
                        .add_enabled(
                            !checking && !picking,
                            egui::Button::new(if changed { "Cancel" } else { "Done" }),
                        )
                        .clicked();
                });
            });
        });
        if connect {
            let candidate = Runtime {
                executable: self.runtime_path.trim().into(),
                state_dir: self.runtime.state_dir.clone(),
            };
            match self.worker.submit(candidate.clone(), Operation::Refresh) {
                Ok(()) => {
                    self.settings_candidate = Some(candidate);
                    self.pending = Some(Operation::Refresh);
                    self.settings_error = None;
                    self.settings_feedback = None;
                }
                Err(error) => {
                    self.settings_error = Some(error);
                    self.settings_scroll_error = true;
                }
            }
        }
        if !open || close {
            self.settings = false;
            self.settings_error = None;
            self.settings_feedback = None;
        }
    }
}
