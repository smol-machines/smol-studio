use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Hash)]
pub(super) enum Tab {
    #[default]
    Overview,
    Containers,
}

fn icon(kind: Kind) -> design::Icon {
    match kind {
        Kind::Images => design::Icon::Image,
        Kind::Networks => design::Icon::Network,
        _ => design::Icon::Volume,
    }
}
fn key(kind: Kind) -> &'static str {
    if kind == Kind::Volumes { "Name" } else { "ID" }
}
fn field(details: &smol_studio::storage::Details, label: &str) -> String {
    details
        .fields
        .iter()
        .find(|(name, _)| name == label)
        .map(|(_, value)| value.clone())
        .unwrap_or_default()
}
fn metadata(ui: &mut egui::Ui, label: &str, value: &str, copy: bool) {
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(label)
                    .size(11.5)
                    .color(design::palette(ui).muted),
            );
            if copy && !value.is_empty() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("Copy")
                        .on_hover_text(format!("Copy {}", label.to_lowercase()))
                        .clicked()
                    {
                        ui.ctx().copy_text(value.to_owned());
                    }
                });
            }
        });
        ui.add(
            egui::Label::new(
                RichText::new(if value.is_empty() {
                    "Not reported"
                } else {
                    value
                })
                .size(12.5),
            )
            .wrap()
            .selectable(true),
        );
    });
}
fn image_reference(ui: &mut egui::Ui, reference: &str) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if reference != "Untagged"
                && ui
                    .small_button("Copy")
                    .on_hover_text("Copy image reference")
                    .clicked()
            {
                ui.ctx().copy_text(reference.to_owned());
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(
                    egui::Label::new(RichText::new(reference).size(12.5))
                        .wrap()
                        .selectable(true),
                );
            });
        });
    });
}
fn bool_label(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "Yes",
        Some(false) => "No",
        None => "Not reported",
    }
}

fn network_field(ui: &mut egui::Ui, label: &str, value: &str, copy: bool) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [90.0, 20.0],
            egui::Label::new(RichText::new(label).color(design::palette(ui).muted))
                .halign(egui::Align::Min),
        );
        if value.is_empty() {
            ui.label("—");
        } else if copy {
            let response = ui
                .add(
                    egui::Button::new(RichText::new(value).monospace())
                        .frame(false)
                        .truncate(),
                )
                .on_hover_text(format!("Copy {label}\n{value}"));
            if response.clicked() {
                ui.ctx().copy_text(value.to_owned());
            }
        } else {
            ui.add(egui::Label::new(value).truncate())
                .on_hover_text(value);
        }
    });
}

fn network_overview(ui: &mut egui::Ui, details: &smol_studio::network::Details) {
    ui.spacing_mut().item_spacing.y = 2.0;
    ui.spacing_mut().interact_size.y = 20.0;
    if details.subnets.is_empty() {
        network_field(ui, "Subnets", "None reported", false);
    }
    for (index, subnet) in details.subnets.iter().enumerate() {
        if index > 0 {
            ui.separator();
        }
        network_field(ui, "Subnet", &subnet.subnet, true);
        network_field(ui, "Gateway", &subnet.gateway, true);
        if !subnet.range.is_empty() {
            network_field(ui, "Address range", &subnet.range, true);
        }
    }
    ui.separator();
    network_field(ui, "Driver", &details.driver, false);
    network_field(ui, "Scope", &details.scope, false);
    network_field(ui, "Internal", bool_label(details.internal), false);
    network_field(ui, "IPv6 enabled", bool_label(details.ipv6), false);
    network_field(ui, "Network ID", &details.id, true);
}

impl DockerView {
    pub(super) fn resource_list(&mut self, ui: &mut egui::Ui, runtime: &Runtime) {
        egui::Panel::left("storage-list")
            .resizable(true)
            .default_size(248.0)
            .min_size(224.0)
            .max_size(380.0)
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).surface)
                    .inner_margin(12),
            )
            .show(ui, |ui| {
                design::workspace_search(
                    ui,
                    &mut self.query,
                    &format!("Search {}…", self.kind.label().to_lowercase()),
                );
                ui.add_space(12.0);
                let query = self.query.to_lowercase();
                let mut seen = std::collections::HashSet::new();
                let rows: Vec<_> = self
                    .rows
                    .iter()
                    .filter(|row| {
                        ["Name", "Repository", "Tag", "ID", "Driver"]
                            .iter()
                            .any(|key| text(row, key).to_lowercase().contains(&query))
                            || (self.kind == Kind::Images
                                && format!("{}:{}", text(row, "Repository"), text(row, "Tag"))
                                    .to_lowercase()
                                    .contains(&query))
                    })
                    .filter(|row| seen.insert(text(row, key(self.kind))))
                    .cloned()
                    .collect();
                design::eyebrow(
                    ui,
                    &format!("{}  /  {}", self.kind.label().to_uppercase(), rows.len()),
                );
                ui.add_space(8.0);
                // Filtering must not leave a hidden resource's destructive actions visible.
                if self.valid
                    && self.pending.is_none()
                    && !self
                        .storage_selected
                        .as_ref()
                        .is_some_and(|id| rows.iter().any(|r| text(r, key(self.kind)) == *id))
                {
                    self.select_resource(runtime, rows.first().map(|r| text(r, key(self.kind))));
                }
                if rows.is_empty() {
                    ui.label(
                        RichText::new(if !self.valid && self.pending.is_some() {
                            "Loading resources…"
                        } else if !self.valid {
                            "Refresh to load resources."
                        } else if self.query.is_empty() {
                            "Nothing here yet"
                        } else {
                            "No matches"
                        })
                        .small()
                        .color(design::palette(ui).muted),
                    );
                }
                ui.add_enabled_ui(self.pending.is_none(), |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt(("storage-list-scroll", self.kind.label()))
                        .show_rows(ui, 60.0, rows.len(), |ui, range| {
                            for row in &rows[range] {
                                let id = text(row, key(self.kind));
                                let title = if self.kind == Kind::Images
                                    && !matches!(text(row, "Repository").as_str(), "<none>" | "")
                                {
                                    format!("{}:{}", text(row, "Repository"), text(row, "Tag"))
                                } else if self.kind == Kind::Networks {
                                    text(row, "Name")
                                } else if self.kind == Kind::Images {
                                    "Untagged image".into()
                                } else {
                                    id.clone()
                                };
                                let subtitle = text(
                                    row,
                                    if self.kind == Kind::Images {
                                        "Size"
                                    } else {
                                        "Driver"
                                    },
                                );
                                if design::resource_row(
                                    ui,
                                    self.storage_selected.as_ref() == Some(&id),
                                    &title,
                                    &subtitle,
                                    "",
                                    icon(self.kind),
                                )
                                .clicked()
                                    && self.storage_selected.as_ref() != Some(&id)
                                {
                                    self.select_resource(runtime, Some(id));
                                }
                            }
                        });
                });
            });
    }
    fn select_resource(&mut self, runtime: &Runtime, id: Option<String>) {
        if self.storage_selected == id {
            return;
        }
        self.attach_volume = None;
        self.storage_selected = id.clone();
        self.volume_folder_error = None;
        self.storage = None;
        self.network = None;
        self.resource_tab = Tab::Overview;
        if let Some(id) = id {
            self.submit(
                runtime,
                if self.kind == Kind::Networks {
                    Action::NetworkInspect(id)
                } else {
                    Action::StorageInspect {
                        kind: self.kind,
                        id,
                    }
                },
            );
        }
    }
    pub(crate) fn open_resource_container(&mut self, runtime: &Runtime, id: &str) {
        self.kind = Kind::Containers;
        self.compose = false;
        self.compose_import = false;
        self.selected = Some(id.to_owned());
        self.details = None;
        self.rows.clear();
        self.list_entries.invalidate();
        self.valid = false;
        self.query.clear();
        self.live_logs.reset();
        self.container_tab = ContainerTab::Overview;
        self.refresh(runtime);
    }
    pub(super) fn resource_details(&mut self, ui: &mut egui::Ui, runtime: &Runtime) {
        if self.storage.is_none() && self.network.is_none() {
            ui.add_space((ui.available_height() * 0.16).min(64.0));
            ui.vertical_centered(|ui| {
                if self.pending.is_some() {
                    ui.spinner();
                    ui.label(RichText::new("Loading resources…").color(design::palette(ui).muted));
                    return;
                }
                let empty = self.valid && self.rows.is_empty();
                let unavailable = !self.valid || self.storage_selected.is_some();
                let filtered = !unavailable && !self.query.is_empty();
                let (title, message) = if unavailable {
                    (
                        "Resources unavailable",
                        "Refresh to try loading this workspace again.",
                    )
                } else if filtered {
                    ("No matching resources", "Try another name, tag, or ID.")
                } else if empty {
                    match self.kind {
                        Kind::Images => (
                            "Pull your first image",
                            "Images provide the filesystem and tools for your containers.",
                        ),
                        Kind::Volumes => (
                            "No volumes yet",
                            "Create a volume to store files on this computer.",
                        ),
                        _ => (
                            "No networks yet",
                            "Networks created by Docker or Compose appear here.",
                        ),
                    }
                } else {
                    (
                        "Select a resource",
                        if self.kind == Kind::Volumes {
                            "Choose a volume to see its files and attachments."
                        } else {
                            "Choose an item to see its configuration and containers."
                        },
                    )
                };
                design::empty_state(ui, icon(self.kind), title, message);
                ui.add_space(16.0);
                if filtered && ui.button("Clear search").clicked() {
                    self.query.clear();
                }
                if unavailable && ui.button("Refresh").clicked() {
                    self.refresh(runtime);
                }
                if empty
                    && !filtered
                    && matches!(self.kind, Kind::Images | Kind::Volumes)
                    && ui
                        .add(design::primary(
                            ui,
                            if self.kind == Kind::Images {
                                "Pull image…"
                            } else {
                                "Create volume…"
                            },
                        ))
                        .clicked()
                {
                    self.resource_input.clear();
                    self.resource_platform = smol_studio::storage::ImagePlatform::Default;
                    self.resource_error = None;
                    self.new_resource = Some(self.kind);
                }
            });
            return;
        }
        let enabled = self.pending.is_none() && self.valid;
        if self.kind == Kind::Networks {
            if let Some(details) = self.network.clone() {
                self.network_details(ui, runtime, &details, enabled);
            }
            return;
        }
        let Some(details) = self.storage.clone() else {
            return;
        };
        let local_volume = self
            .connection
            .as_ref()
            .is_some_and(smol_studio::volume_files::is_local);
        let title = if details.kind == Kind::Images {
            field(&details, "Tags")
                .lines()
                .next()
                .unwrap_or("Untagged image")
                .to_owned()
        } else {
            details.id.clone()
        };
        design::resource_heading(
            ui,
            icon(details.kind),
            &title,
            if details.kind == Kind::Images {
                "Container image"
            } else {
                "Persistent volume"
            },
        );
        let machines = details.machines.as_ref().and_then(|r| r.as_ref().ok());
        let references = machines.map_or(0, |rows| {
            rows.iter().filter(|m| !m.mounts.is_empty()).count()
        });
        let removable = details.users.is_empty()
            && references == 0
            && !matches!(details.machines, Some(Err(_)));
        self.resource_tabs(ui, details.users.len() + references);
        egui::ScrollArea::vertical().id_salt(("resource-details", self.kind.label(), &details.id, self.resource_tab)).auto_shrink([false, false]).show(ui, |ui| {
            match self.resource_tab {
                Tab::Overview => {
            if details.kind == Kind::Volumes {
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(enabled, egui::Button::new("Use in new container…")).clicked() {
                        self.open_run_container(runtime, None);
                        if let Some(form) = &mut self.run_container {
                            form.draft.volumes.push(smol_studio::container_run::VolumeMount {
                                name: details.id.clone(),
                                created: Some(details.created.clone()),
                                container: "/data".into(),
                                read_only: false,
                            });
                        }
                    }
                    if local_volume {
                        self.machine_volume_picker(ui, &details, enabled);
                    }
                });
                if let Some(Ok(rows)) = &details.machines {
                    self.machine_volume_form(ui, runtime, &details, rows, enabled);
                }
            }
            ui.horizontal_wrapped(|ui| {
                if details.kind == Kind::Volumes && ui.add_enabled(enabled && local_volume, design::primary(ui, smol_studio::volume_files::open_label())).on_disabled_hover_text("Opening a folder requires a local Smol connection.").clicked() {
                    self.volume_folder_error = None;
                    self.submit(runtime, Action::OpenVolumeFolder { name: details.id.clone(), created: details.created.clone() });
                }
                if details.kind == Kind::Images && ui.add_enabled(enabled, design::primary(ui, "Run…")).clicked() {
                    self.open_run_container(runtime,Some(smol_studio::container_run::Image {id:details.id.clone(),label:title.clone()}));
                }
                if details.kind == Kind::Images && ui.add_enabled(enabled, egui::Button::new("Tag image…")).clicked() {
                    self.tag_image = Some(super::image_tag::Form { source_id: details.id.clone(), source_label: title.clone(), reference: String::new(), plan: None, error: None, focus_reference: true });
                }
                if details.kind == Kind::Images && ui.add_enabled(enabled, egui::Button::new("Export…")).clicked() {
                    self.archive_image = Some(super::image_archive::Form::export(details.id.clone(), title.clone()));
                }
                if ui.button(if details.kind == Kind::Images { "Copy image ID" } else { "Copy volume name" }).clicked() { ui.ctx().copy_text(details.id.clone()); }
                ui.add_enabled_ui(enabled, |ui| {
                    ui.menu_button("More", |ui| {
                        if ui.add_enabled(removable, egui::Button::new(RichText::new("Remove…").color(design::palette(ui).red))).on_disabled_hover_text("Detach this resource from all machines and containers first.").clicked() {
                            self.confirm = Some(Action::StorageRemove { kind: details.kind, id: details.id.clone(), created: details.created.clone() });
                            ui.close();
                        }
                    });
                });
            });
                    ui.add_space(16.0);
                    if details.kind == Kind::Volumes {
                        if let Some(error) = &self.volume_folder_error {
                            let summary = error.lines().next().unwrap_or("The volume folder could not be opened.");
                            design::error_notice(ui, summary, error);
                            ui.add_space(12.0);
                        }
                        ui.label(design::heading("Files", 14.0)); ui.add_space(8.0);
                        design::card(ui.ctx()).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            metadata(ui, "Volume folder", &field(&details, "Storage path"), true);
                        });
                        ui.add_space(8.0);
                        ui.label(RichText::new(if local_volume { "Browse these files with your file manager. Changes here affect the volume directly." } else { "This folder is on the engine’s host. Connect to a local Smol engine to open it here." }).size(12.0).color(design::palette(ui).muted));
                        ui.add_space(20.0);
                        ui.label(design::heading("Details", 14.0)); ui.add_space(8.0);
                    }
                    design::card(ui.ctx()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for label in if details.kind == Kind::Images { ["Platform", "Image size", "Created"] } else { ["Driver", "Scope", "Created"] } {
                            let value = field(&details, label);
                            design::property(ui, label, if value.is_empty() { "Not reported" } else { &value });
                        }
                        ui.separator();
                        if ui.link(format!("{} →", if details.kind == Kind::Volumes {count(details.users.len() + references, "workload")} else { count(details.users.len(),"container") })).clicked() { self.resource_tab = Tab::Containers; }
                    });
                    ui.add_space(20.0);
                    if details.kind == Kind::Images {
                        ui.label(design::heading("Tags", 14.0)); ui.add_space(8.0);
                        design::card(ui.ctx()).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            for (index, tag) in field(&details, "Tags").lines().enumerate() {
                                if index > 0 { ui.separator(); }
                                ui.push_id(tag, |ui| { image_reference(ui, tag); });
                            }
                        });
                        ui.add_space(20.0);
                        design::card(ui.ctx()).show(ui, |ui| { ui.set_width(ui.available_width()); metadata(ui, "Image ID", &details.id, true); });
                    }
                }
                Tab::Containers => {
                    if details.kind == Kind::Volumes {
                        if let Some(machines) = machines {
                            for machine in machines.iter().filter(|m| !m.mounts.is_empty()) {
                                ui.strong(&machine.name);
                                for mount in &machine.mounts {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(format!("Virtual machine · {} · {}", mount.guest, mount.mode));
                                        if mount.exact && ui.add_enabled(enabled && matches!(machine.state.as_str(), "created" | "stopped"), egui::Button::new("Detach")).on_disabled_hover_text("Stop the machine to detach this volume.").clicked() {
                                            self.submit(runtime, Action::DetachVolume(smol_studio::machine_volumes::Attachment {volume: details.id.clone(), volume_created:details.created.clone(), machine: machine.name.clone(), machine_created:machine.created_at, guest:mount.guest.clone(), read_only:mount.mode=="ro"}));
                                        }
                                    });
                                }
                            }
                        }
                    } else {
                        ui.weak("Containers that reference this resource, including stopped containers.");
                    }
                    ui.add_space(12.0);
                    if details.users.is_empty() && references == 0 { if let Some(Err(e)) = &details.machines { ui.weak(e); } else if details.kind == Kind::Volumes { ui.weak("No saved attachments"); } else { Self::empty_connections(ui); } }
                    for user in &details.users {
                        ui.add_enabled_ui(enabled, |ui| {
                            if design::resource_row(ui, false, &user.name, &user.state, &user.state, design::Icon::Containers).clicked() { self.open_resource_container(runtime, &user.id); }
                        });
                    }
                }
            }
        });
    }
    fn machine_volume_picker(
        &mut self,
        ui: &mut egui::Ui,
        details: &smol_studio::storage::Details,
        enabled: bool,
    ) {
        let Some(result) = &details.machines else {
            return;
        };
        let rows = match result {
            Ok(rows) => rows,
            Err(reason) => {
                ui.weak(format!("Machine attachments unavailable: {reason}"));
                return;
            }
        };
        ui.add_enabled_ui(enabled, |ui| {
            ui.menu_button("Attach to virtual machine…", |ui| {
                if rows.is_empty() {
                    ui.label("No local virtual machines");
                }
                for row in rows {
                    let ready = matches!(row.state.as_str(), "created" | "stopped");
                    if ui
                        .add_enabled(ready, egui::Button::new(&row.name))
                        .on_disabled_hover_text("Stop this machine to attach a persistent volume.")
                        .clicked()
                    {
                        self.attach_to_machine = Some(row.name.clone());
                        self.attach_volume = None;
                        ui.close();
                    }
                }
            });
        });
    }

    fn machine_volume_form(
        &mut self,
        ui: &mut egui::Ui,
        runtime: &Runtime,
        details: &smol_studio::storage::Details,
        rows: &[smol_studio::machine_volumes::Target],
        enabled: bool,
    ) {
        if self.attach_volume.is_none()
            && let Some(row) = rows.iter().find(|r| {
                Some(&r.name) == self.attach_to_machine.as_ref()
                    && matches!(r.state.as_str(), "created" | "stopped")
            })
        {
            self.attach_volume = Some(smol_studio::machine_volumes::Attachment {
                volume: details.id.clone(),
                volume_created: details.created.clone(),
                machine: row.name.clone(),
                machine_created: row.created_at,
                guest: format!("/mnt/{}", details.id),
                read_only: false,
            });
        }
        let mut submit = None;
        let mut close = false;
        if let Some(form) = &mut self.attach_volume
            && form.volume == details.id
            && form.volume_created == details.created
        {
            ui.label(format!("Mount in {}", form.machine));
            let label = ui.label("Guest path");
            ui.text_edit_singleline(&mut form.guest)
                .labelled_by(label.id);
            ui.checkbox(&mut form.read_only, "Read only");
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(enabled, design::primary(ui, "Attach"))
                    .clicked()
                {
                    submit = Some(form.clone());
                }
                close = ui.button("Cancel").clicked();
            });
        }
        if let Some(request) = submit {
            self.submit(runtime, Action::AttachVolume(request));
        }
        if close {
            self.attach_to_machine = None;
            self.attach_volume = None;
        }
        ui.add_space(8.0);
    }

    fn resource_tabs(&mut self, ui: &mut egui::Ui, containers: usize) {
        ui.add_space(if self.kind == Kind::Networks {
            6.0
        } else {
            20.0
        });
        ui.horizontal(|ui| {
            for (tab, label) in [
                (Tab::Overview, "Overview".to_owned()),
                (
                    Tab::Containers,
                    if self.kind == Kind::Volumes {
                        format!("Used by ({containers})")
                    } else {
                        format!("Containers ({containers})")
                    },
                ),
            ] {
                if design::tab(ui, self.resource_tab == tab, &label).clicked() {
                    self.resource_tab = tab;
                }
            }
        });
        ui.separator();
        ui.add_space(if self.kind == Kind::Networks {
            4.0
        } else {
            16.0
        });
    }
    fn empty_connections(ui: &mut egui::Ui) {
        design::card(ui.ctx()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("No containers attached").size(13.0));
        });
    }
    fn network_details(
        &mut self,
        ui: &mut egui::Ui,
        runtime: &Runtime,
        details: &smol_studio::network::Details,
        enabled: bool,
    ) {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(24.0), egui::Sense::hover());
            design::icon(
                ui.painter(),
                rect,
                design::Icon::Network,
                design::palette(ui).muted,
            );
            if ui
                .add(
                    egui::Button::new(design::heading(&details.name, 20.0))
                        .frame(false)
                        .truncate(),
                )
                .on_hover_text(format!("Copy network name\n{}", details.name))
                .clicked()
            {
                ui.ctx().copy_text(details.name.clone());
            }
        });
        self.resource_tabs(ui, details.endpoints.len());
        egui::ScrollArea::vertical()
            .id_salt(("network-details", &details.id, self.resource_tab))
            .auto_shrink([false, false])
            .show(ui, |ui| match self.resource_tab {
                Tab::Overview => network_overview(ui, details),
                Tab::Containers => {
                    ui.label(
                        RichText::new("Attached endpoints reported by this network.")
                            .size(12.0)
                            .color(design::palette(ui).muted),
                    );
                    ui.add_space(12.0);
                    if details.endpoints.is_empty() {
                        Self::empty_connections(ui);
                    }
                    for endpoint in &details.endpoints {
                        ui.push_id(&endpoint.id, |ui| {
                            design::card(ui.ctx()).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui
                                            .add_enabled(
                                                enabled
                                                    && smol_studio::docker::validate_container_id(
                                                        &endpoint.id,
                                                    )
                                                    .is_ok(),
                                                egui::Button::new("View container"),
                                            )
                                            .clicked()
                                        {
                                            self.open_resource_container(runtime, &endpoint.id);
                                        }
                                            ui.with_layout(
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        egui::Label::new(design::heading(
                                                            &endpoint.name,
                                                            14.0,
                                                        ))
                                                        .truncate(),
                                                    )
                                                    .on_hover_text(&endpoint.name);
                                                },
                                            );
                                        },
                                    );
                                });
                                ui.add_space(8.0);
                                metadata(ui, "IPv4 address", &endpoint.ipv4, true);
                                if !endpoint.ipv6.is_empty() {
                                    ui.add_space(8.0);
                                    metadata(ui, "IPv6 address", &endpoint.ipv6, true);
                                }
                            });
                        });
                        ui.add_space(8.0);
                    }
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dual_stack_overview_fits_a_narrow_inspector_and_copies_the_full_id() {
        use smol_studio::network::{Details, Subnet};
        let details = Details {
            id: "0123456789abcdef".repeat(4),
            name: "dev".into(),
            driver: "bridge".into(),
            scope: "local".into(),
            internal: Some(false),
            ipv6: Some(true),
            subnets: vec![
                Subnet {
                    subnet: "10.0.0.0/24".into(),
                    gateway: "10.0.0.1".into(),
                    range: String::new(),
                },
                Subnet {
                    subnet: "fd42::/64".into(),
                    gateway: "fd42::1".into(),
                    range: "fd42::100/120".into(),
                },
            ],
            endpoints: vec![],
        };
        let ctx = egui::Context::default();
        design::theme(&ctx);
        let frame = |events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(340.0, 420.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let width = ui.available_width();
                    let rect = ui.scope(|ui| network_overview(ui, &details)).response.rect;
                    assert!(rect.width() <= width + 1.0, "{rect:?}");
                    assert!(rect.height() < 300.0, "{rect:?}");
                },
            );
            out.textures_delta.clear();
            out
        };
        let out = frame(vec![]);
        let id_label = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == "Network ID" => Some(t.pos),
                _ => None,
            })
            .expect("Network ID row");
        let pos = egui::pos2(150.0, id_label.y + 6.0);
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(pos), click(true)]);
        let output = frame(vec![click(false)]);
        assert!(output.platform_output.commands.iter().any(
            |cmd| matches!(cmd, egui::OutputCommand::CopyText(value) if value == &details.id)
        ));
    }
}
