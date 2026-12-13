use super::*;
use smol_studio::docker::Kind;

struct Row {
    cloud: bool,
    id: String,
    name: String,
    subtitle: String,
}

impl Studio {
    pub(super) fn set_workload_location(&mut self, kind: Kind, location: Location) {
        self.workload_selection = None;
        if location != Location::Cloud && self.docker.destination() != kind {
            if !self.docker.can_navigate() {
                return;
            }
            self.docker.navigate(&self.runtime, kind);
        }
        self.workspace = if location == Location::Local {
            Workspace::Containers
        } else {
            Workspace::WorkloadInventory(kind, location)
        };
    }

    pub(super) fn workload_inventory(&mut self, ui: &mut egui::Ui, kind: Kind, location: Location) {
        let images = kind == Kind::Images;
        let mut rows = Vec::new();
        if location == Location::All
            && let Some(local) = self.docker.inventory_rows(kind)
        {
            for item in local {
                let field = |key: &str| item[key].as_str().unwrap_or_default();
                let id = field("ID");
                let name = if images {
                    match field("Repository") {
                        "" | "<none>" => id.to_owned(),
                        repo => format!("{repo}:{}", field("Tag")),
                    }
                } else {
                    field("Names").trim_start_matches('/').to_owned()
                };
                rows.push(Row {
                    cloud: false,
                    id: id.into(),
                    name,
                    subtitle: "This computer".into(),
                });
            }
        }
        rows.extend(
            self.cloud
                .workload_rows(images)
                .into_iter()
                .map(|(id, name, subtitle)| Row {
                    cloud: true,
                    id,
                    name,
                    subtitle,
                }),
        );
        let colors = design::palette(ui);
        let tabs = images && self.docker.build_history_available();
        let mut open_history = false;
        design::page_header(ui, |ui| {
            design::section_title(
                ui,
                kind.label(),
                if location == Location::Cloud {
                    "Smol Cloud"
                } else {
                    "This computer and Smol Cloud"
                },
            );
            // The same tabs as the local Images page, so switching location keeps the header still.
            if tabs {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    design::tab(ui, true, "Images");
                    open_history = design::tab(ui, false, "Build history").clicked();
                });
            }
        });
        if open_history {
            self.set_workload_location(kind, Location::Local);
            if self.workspace == Workspace::Containers {
                self.docker.open_build_history();
            }
            ui.ctx().request_repaint();
            return;
        }
        let mut next = location;
        design::inventory_panel(ui, |ui| {
            let hint = if images {
                "Search images…"
            } else {
                "Search containers…"
            };
            design::location_filter(ui, &mut self.docker.query, hint, &mut next, true);
            let query = self.docker.query.trim().to_lowercase();
            rows.retain(|r| {
                [&r.name, &r.subtitle, &r.id]
                    .iter()
                    .any(|v| v.to_lowercase().contains(&query))
            });
            let mut seen = std::collections::HashSet::new();
            rows.retain(|r| seen.insert((r.cloud, r.id.clone())));
            design::eyebrow(
                ui,
                &format!("{}  /  {}", kind.label().to_uppercase(), rows.len()),
            );
            ui.add_space(8.0);
            if !rows.iter().any(|r| {
                self.workload_selection
                    .as_ref()
                    .is_some_and(|(cloud, id)| *cloud == r.cloud && id == &r.id)
            }) {
                self.workload_selection = rows.first().map(|r| (r.cloud, r.id.clone()));
            }
            if rows.is_empty() {
                design::note(
                    ui,
                    if query.is_empty() {
                        format!("No {} yet", kind.label().to_lowercase())
                    } else {
                        "No matches".to_owned()
                    },
                );
            }
            if location == Location::All && self.docker.inventory_rows(kind).is_none() {
                design::note(ui, "Local inventory unavailable");
            }
            let edge = design::reach_panel_edge(ui, design::LIST_MARGIN);
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .content_margin(edge)
                .show_rows(ui, 60.0, rows.len(), |ui, range| {
                    for r in &rows[range] {
                        let selected = self
                            .workload_selection
                            .as_ref()
                            .is_some_and(|(cloud, id)| *cloud == r.cloud && id == &r.id);
                        if design::resource_row(
                            ui,
                            selected,
                            &r.name,
                            &r.subtitle,
                            "",
                            if images {
                                Icon::Image
                            } else {
                                Icon::Containers
                            },
                        )
                        .clicked()
                        {
                            self.workload_selection = Some((r.cloud, r.id.clone()));
                        }
                    }
                });
        });
        if next != location {
            self.set_workload_location(kind, next);
            ui.ctx().request_repaint();
            return;
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(colors.base)
                    .inner_margin(design::PAGE_MARGIN),
            )
            .show(ui, |ui| {
                if let Some((false, id)) = &self.workload_selection {
                    let Some(row) = rows.iter().find(|r| !r.cloud && r.id == *id) else {
                        return;
                    };
                    design::section_title(ui, &row.name, "This computer");
                    if ui
                        .add_enabled(
                            !self.docker.navigating(),
                            egui::Button::new(if images {
                                "Open local image"
                            } else {
                                "Open local container"
                            }),
                        )
                        .clicked()
                    {
                        self.docker.query.clear();
                        self.docker.open_inventory_row(&self.runtime, id.clone());
                        self.workspace = Workspace::Containers;
                    }
                } else {
                    let selected = self.workload_selection.as_ref().map(|(_, id)| id.as_str());
                    if let Some(id) = self.cloud.workloads_ui(ui, kind, selected) {
                        self.workspace = Workspace::Machines;
                        self.location = Location::Cloud;
                        self.query.clear();
                        self.state_filter = None;
                        self.selected_cloud = true;
                        self.cloud.take_created_selection();
                        self.cloud.select(&id);
                    }
                }
            });
    }
}
