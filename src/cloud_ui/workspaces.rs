use super::*;
use smol_studio::cloud::workspaces::Operation;
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct Panel {
    pub tenant: String,
    pub items: Option<Vec<smol_cloud::workspaces::Workspace>>,
    pub mounted: Vec<(String, PathBuf)>,
    pub message: Option<String>,
    pub status: std::collections::BTreeMap<String, String>,
    pub name: String,
    pub remember: bool,
}

impl CloudView {
    pub(super) fn workspaces_ui(&mut self, ui: &mut egui::Ui) {
        let Some(identity) = self
            .snapshot
            .identity
            .as_ref()
            .filter(|i| i.allows("volume:read"))
        else {
            return;
        };
        let Some(tenant) = identity.tenant_id.clone() else {
            return;
        };
        let writable = identity.allows("volume:create");
        let panel = &mut self.workspaces;
        if panel.tenant != tenant {
            *panel = Panel {
                tenant: tenant.clone(),
                ..Default::default()
            };
        }
        let mut op = None;
        ui.separator();
        ui.add_enabled_ui(!self.pending, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Portable workspaces");
                let label = if panel.items.is_none() {
                    "Load"
                } else {
                    "Refresh"
                };
                if ui.button(label).clicked() {
                    op = Some(Operation::List);
                }
            });
            if let Some(items) = &panel.items {
                ui.small("Keep Studio open while mounted. One machine can write at a time. Mounting for edits requests a transfer.");
                ui.checkbox(&mut panel.remember,"Reopen new mounts when Studio starts").on_hover_text("Unmount to forget a folder. Reopening never takes ownership from another machine.");
                if writable {
                    ui.horizontal_wrapped(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut panel.name)
                                .hint_text("Workspace name")
                                .desired_width(170.0),
                        );
                        let valid = smol_cloud::workspaces::validate(&panel.name).is_ok();
                        if ui.add_enabled(valid, egui::Button::new("Create")).clicked() {
                            op = Some(Operation::Create(panel.name.clone()));
                        }
                    });
                }
                for item in items {
                    let path = panel
                        .mounted
                        .iter()
                        .find(|(name, _)| *name == item.name)
                        .map(|(_, path)| path.as_path());
                    ui.push_id(&item.name, |ui| {
                        if let Some(action) = workspace_row(ui, item, path, writable,panel.remember,panel.status.get(&item.name).map(String::as_str)) {
                            op = Some(action);
                        }
                    });
                }
            }
            if let Some(msg) = &panel.message {
                ui.label(msg);
            }
        });
        if let Some(op) = op {
            panel.message = None;
            self.send(Action::Workspace(tenant, op));
        }
    }
}

fn workspace_row(
    ui: &mut egui::Ui,
    item: &smol_cloud::workspaces::Workspace,
    path: Option<&std::path::Path>,
    writable: bool,
    remember: bool,
    status: Option<&str>,
) -> Option<Operation> {
    let mut op = None;
    ui.horizontal_wrapped(|ui| {
        ui.strong(&item.name);
        ui.small(format!("{} bytes stored", item.stored_bytes));
        if let Some(path) = path {
            ui.label(path.display().to_string());
            let status = status.unwrap_or("Checking access…");
            ui.small(status);
            for (label, action) in [
                ("Make writable", "take"),
                ("Publish", "flush"),
                ("Unmount", "unmount"),
            ] {
                if (action == "take" && (!writable || !status.starts_with("Reader ·")))
                    || (action == "flush" && !status.starts_with("Writer ·"))
                {
                    continue;
                }
                if ui.button(label).clicked() {
                    op = Some(Operation::Control(item.name.clone(), action));
                }
            }
        } else {
            for (reader, label) in [(false, "Mount for edits…"), (true, "Read only…")] {
                if (reader && cfg!(windows)) || (!reader && !writable) {
                    continue;
                }
                if ui
                    .button(label)
                    .on_hover_text("Choose an empty folder. Mighty targets 20 GiB of local cache.")
                    .clicked()
                    && let Some(folder) = rfd::FileDialog::new()
                        .set_title("Choose an empty mount folder")
                        .pick_folder()
                {
                    op = Some(Operation::Mount(
                        item.name.clone(),
                        folder,
                        reader,
                        remember,
                    ));
                }
            }
        }
    });
    op
}
