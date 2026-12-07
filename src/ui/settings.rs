use super::*;

#[derive(Clone, Copy)]
pub(super) enum Section {
    Appearance,
    Runtime,
    Account,
}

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
        self.open_settings_section(Section::Appearance);
    }

    pub(super) fn open_settings_section(&mut self, section: Section) {
        self.settings_scroll_to = Some(section);
        if self.workspace != Workspace::Settings && self.settings_candidate.is_none() {
            self.runtime_path = self.runtime.executable.to_string_lossy().into_owned();
            self.settings_error = None;
            self.settings_appearance_error = None;
            self.settings_agent_result = None;
            #[cfg(target_os = "macos")]
            {
                self.settings_menu_error = None;
            }
            self.settings_feedback = None;
            self.settings_scroll_error = false;
        }
        self.workspace = Workspace::Settings;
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

    pub(super) fn settings_page(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).base)
                    .inner_margin(22),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("studio-settings-page")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width().min(820.0));
                        let heading = ui.label(design::heading("Settings", 26.0));
                        if matches!(self.settings_scroll_to, Some(Section::Appearance)) {
                            heading.scroll_to_me(Some(egui::Align::TOP));
                        }
                        ui.add_space(18.0);
                        #[cfg(target_os = "linux")]
                        if self.installation.open {
                            self.installation.show(ui);
                            return;
                        }
                        self.settings_content(ui, frame);
                    });
            });
    }

    fn settings_content(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        let target = self.settings_scroll_to.take();
        design::card(ui.ctx()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.desktop_settings(ui);
        });
        ui.add_space(12.0);
        if matches!(target, Some(Section::Account)) {
            ui.scroll_to_cursor(Some(egui::Align::TOP));
        }
        design::card(ui.ctx()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.cloud.account_ui(ui);
        });
        ui.add_space(12.0);
        if matches!(target, Some(Section::Runtime)) {
            ui.scroll_to_cursor(Some(egui::Align::TOP));
        }
        design::card(ui.ctx()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.local_runtime_settings(ui, frame, matches!(target, Some(Section::Runtime)));
        });
        ui.add_space(12.0);
        design::card(ui.ctx()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(design::heading("Agent tools", 18.0));
            ui.label("Connect an MCP client to the open Studio app.");
            self.agent_connection(ui);
        });
    }

    /// Shared by Home and Settings so both report the same copy result.
    pub(super) fn agent_connection(&mut self, ui: &mut egui::Ui) {
        if let Some(error) = &self.agent_error {
            ui.label(error);
        } else if ui.button("Copy agent configuration").clicked() {
            self.settings_agent_result =
                Some(smol_studio::agents::configuration().map(|configuration| {
                    ui.ctx().copy_text(configuration);
                }));
        }
        match &self.settings_agent_result {
            Some(Ok(())) => {
                ui.label("Configuration copied. Paste it into your MCP client.");
            }
            Some(Err(error)) => {
                design::error_notice(ui, "Could not copy agent configuration.", error)
            }
            None => {}
        }
    }

    fn desktop_settings(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.label(design::heading("Appearance", 18.0));
        let previous = ctx.options(|options| options.theme_preference);
        let mut appearance = previous;
        ui.horizontal(|ui| {
            use egui::ThemePreference::{Dark, Light, System};
            let label = ui.label("Theme");
            egui::ComboBox::from_id_salt("settings-theme")
                .selected_text(match appearance {
                    System => "Follow system",
                    Light => "Light",
                    Dark => "Dark",
                })
                .show_ui(ui, |ui| {
                    for (theme, name) in
                        [(System, "Follow system"), (Light, "Light"), (Dark, "Dark")]
                    {
                        ui.selectable_value(&mut appearance, theme, name);
                    }
                })
                .response
                .labelled_by(label.id);
        });
        if appearance != previous {
            let saved =
                smol_studio::preferences::Preferences::load().and_then(|mut preferences| {
                    preferences.dark_mode = match appearance {
                        egui::ThemePreference::System => None,
                        egui::ThemePreference::Light => Some(false),
                        egui::ThemePreference::Dark => Some(true),
                    };
                    preferences.save()
                });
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
        if let Some(error) = &self.settings_appearance_error {
            design::error_notice(ui, "Could not save appearance.", error);
        }
        #[cfg(target_os = "macos")]
        {
            let mut visible = self.desktop_menu.status_visible();
            if ui
                .checkbox(&mut visible, "Show Smol Studio in the menu bar")
                .changed()
            {
                let result = (|| {
                    let mut preferences = smol_studio::preferences::Preferences::load()?;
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
        }
    }

    fn local_runtime_settings(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame, open_cli: bool) {
        let context = ui.ctx().clone();
        let ctx = &context;
        if let Some(Some(files)) = self.settings_picker.poll(ctx)
            && let Some(file) = files.first()
        {
            self.runtime_path = file.path().to_string_lossy().into_owned();
            self.settings_error = None;
            self.settings_feedback = None;
        }
        let checking = self.settings_candidate.is_some();
        let picking = self.settings_picker.is_open();
        ui.label(design::heading("Local runtime", 18.0));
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
        ui.label(
            RichText::new(status)
                .size(12.0)
                .color(design::palette(ui).muted),
        );
        ui.add_space(8.0);
        egui::CollapsingHeader::new("Configure Smol CLI")
            .open(open_cli.then_some(true))
            .show(ui, |ui| {
                ui.add_enabled_ui(!checking && !picking, |ui| {
                    ui.label(
                        RichText::new("Smol CLI path")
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
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Choose file…").clicked() {
                            self.settings_picker
                                .open_executable(frame, &self.runtime_path, ctx);
                        }
                        if ui.button("Use detected CLI").clicked() {
                            self.runtime_path = Runtime::discover()
                                .executable
                                .to_string_lossy()
                                .into_owned();
                            self.settings_error = None;
                            self.settings_feedback = None;
                        }

                        if ui.small_button("Copy path").clicked() {
                            ctx.copy_text(self.runtime_path.clone());
                        }
                    });
                });
            });
        ui.add_space(6.0);
        let changed = std::path::Path::new(self.runtime_path.trim()) != self.runtime.executable;
        let connect = ui
            .horizontal_wrapped(|ui| {
                let clicked = ui
                    .add_enabled(
                        self.pending.is_none() && !picking && !self.runtime_path.trim().is_empty(),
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
                if checking {
                    ui.spinner();
                    ui.label(
                        RichText::new("Checking CLI…")
                            .size(11.5)
                            .color(design::palette(ui).muted),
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
                clicked
            })
            .inner;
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
                    egui::Label::new(RichText::new(path.to_string_lossy()).monospace().size(11.5))
                        .wrap(),
                );
            }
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
    }
}
