use crate::file_picker::FilePicker;
use eframe::egui;
use smol_studio::{
    machine_access::{Access, Credential, LiveFolder},
    model::{Machine, Operation, SharedFolder},
    runtime::Runtime,
};

#[derive(Default)]
struct CommandSecret {
    variable: String,
    file: String,
}

#[derive(Default)]
pub struct Editor {
    target: Option<(Runtime, String, Option<u32>)>,
    picker: FilePicker,
    share: Option<SharedFolder>,
    folders: Option<Vec<LiveFolder>>,
    requested: bool,
    secret: Option<CommandSecret>,
}

impl Editor {
    pub fn select(&mut self, runtime: &Runtime, machine: &Machine) {
        let target = (runtime.clone(), machine.name.clone(), machine.pid);
        if self.target.as_ref() != Some(&target) {
            *self = Self {
                target: Some(target),
                ..Default::default()
            };
        }
    }

    pub fn receive(&mut self, name: &str, folders: Vec<LiveFolder>) {
        if self.target.as_ref().is_some_and(|(_, n, _)| n == name) {
            self.folders = Some(folders);
        }
    }

    pub fn changed(&mut self) {
        self.requested = false;
        self.folders = None;
        self.share = None;
    }

    pub fn connections(
        &mut self,
        ui: &mut egui::Ui,
        frame: &eframe::Frame,
        name: &str,
        enabled: bool,
    ) -> Option<Operation> {
        let mut action = None;
        ui.collapsing("Folders shared until stop", |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                if (!self.requested && enabled)
                    || crate::design::small_button(ui, "Reload folders").clicked()
                {
                    self.folders = None;
                    self.requested = true;
                    action = Some(Access::Folders);
                }
                if let Some(folders) = &self.folders {
                    if folders.is_empty() {
                        ui.weak("No temporary folders");
                    }
                    for folder in folders {
                        ui.horizontal_wrapped(|ui| {
                            ui.monospace(&folder.target).on_hover_text(&folder.source);
                            ui.weak(if folder.read_only {
                                "Read only"
                            } else {
                                "Read and write"
                            });
                            if crate::design::small_button(ui, "Unshare").clicked() {
                                action = Some(Access::Unshare(folder.target.clone()));
                            }
                        });
                    }
                }
                if let Some(folder) = &mut self.share {
                    if let Some(Some(files)) = self.picker.poll(ui.ctx())
                        && let Some(file) = files.first()
                    {
                        folder.host = file.path().display().to_string();
                    }
                    ui.label("Host folder");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut folder.host).desired_width(180.0));
                        if ui.button("Browse").clicked() {
                            self.picker.open_folder(frame, &folder.host, ui.ctx());
                        }
                    });
                    ui.label("Linux path");
                    ui.text_edit_singleline(&mut folder.guest);
                    ui.add(crate::design::Checkbox::new(
                        &mut folder.read_only,
                        "Read only",
                    ));
                    let mut cancel = false;
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !folder.host.is_empty() && folder.guest.starts_with('/'),
                                egui::Button::new("Share"),
                            )
                            .clicked()
                        {
                            action = Some(Access::Share(folder.clone()));
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                    if cancel {
                        self.picker = FilePicker::default();
                        self.share = None;
                    }
                } else if ui.button("Share folder").clicked() {
                    self.share = Some(SharedFolder {
                        host: String::new(),
                        guest: "/mnt/project".into(),
                        read_only: true,
                    });
                }
            });
        });
        ui.collapsing("Credentials", |ui| {
            ui.weak("Reload existing bindings from Studio’s host environment.");
            if ui
                .add_enabled(enabled, egui::Button::new("Refresh credentials"))
                .clicked()
            {
                action = Some(Access::RefreshCredentials);
            }
        });
        action.map(|action| Operation::Access {
            name: name.into(),
            action,
        })
    }

    pub fn command_secret(&mut self, ui: &mut egui::Ui) {
        let mut use_secret = self.secret.is_some();
        if ui
            .add(crate::design::Checkbox::new(
                &mut use_secret,
                "Use a secret for this command",
            ))
            .changed()
        {
            self.secret = use_secret.then(CommandSecret::default);
        }
        if let Some(secret) = &mut self.secret {
            secret_source(ui, secret);
            ui.weak("Only the exit status is shown.");
        }
    }

    pub fn command_ready(&self) -> bool {
        self.secret.as_ref().is_none_or(|c| {
            smol_studio::machine_access::variable_name(&c.variable)
                && (c.file.is_empty() || std::path::Path::new(&c.file).is_absolute())
        })
    }

    pub fn command(&mut self, name: String, command: String) -> Operation {
        if let Some(c) = self.secret.take() {
            Operation::SecretExec {
                name,
                command,
                variable: c.variable,
                file: c.file,
            }
        } else {
            Operation::ConsoleExec { name, command }
        }
    }
}

fn secret_source(ui: &mut egui::Ui, c: &mut CommandSecret) {
    ui.label("Environment variable");
    ui.add(egui::TextEdit::singleline(&mut c.variable).hint_text("API_TOKEN"));
    ui.label("Host secret file (optional)");
    ui.add(egui::TextEdit::singleline(&mut c.file).hint_text("Absolute path"));
    ui.weak("Leave the file empty to use Studio’s environment.");
}

pub fn bindings(ui: &mut egui::Ui, credentials: &mut Vec<Credential>) {
    egui::CollapsingHeader::new(format!("API credentials · {}", credentials.len()))
        .id_salt("credential-bindings")
        .show(ui, |ui| {
            let mut remove = None;
            for (i, c) in credentials.iter_mut().enumerate() {
                ui.push_id(i, |ui| {
                    ui.label("Host environment variable");
                    ui.add(egui::TextEdit::singleline(&mut c.variable).hint_text("API_TOKEN"));
                    ui.label("Allowed HTTPS host");
                    ui.add(egui::TextEdit::singleline(&mut c.host).hint_text("api.example.com"));
                    if crate::design::small_button(ui, "Remove credential").clicked() {
                        remove = Some(i);
                    }
                    ui.separator();
                });
            }
            if let Some(i) = remove {
                credentials.remove(i);
            }
            if ui.button("Add credential").clicked() {
                credentials.push(Credential::default());
            }
        });
}
