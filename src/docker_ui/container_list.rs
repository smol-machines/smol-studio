use super::*;
use smol_studio::container_inventory::{Entry, Inventory};

impl DockerView {
    pub(super) fn receive_container_inventory(
        &mut self,
        runtime: &Runtime,
        inventory: Inventory,
        warning: Option<String>,
    ) {
        self.error = warning;
        self.rows = inventory.rows;
        self.projects = inventory.projects;
        self.list_entries.invalidate();
        self.valid = true;
        self.projects_valid = true;
        self.collapsed_projects
            .retain(|name| self.projects.iter().any(|p| &p.name == name));
        if self.compose && !self.compose_import {
            if self
                .projects
                .iter()
                .any(|p| Some(&p.name) == self.project_selected.as_ref())
            {
                return;
            }
            self.compose = false;
            self.project_selected = None;
            self.project_logs.reset();
            self.project_logs_open = false;
        }
        if self.compose_import && self.compose {
            return;
        }
        let previous = self.selected.clone();
        self.selected = self
            .selected
            .take()
            .filter(|id| self.rows.iter().any(|row| row["ID"].as_str() == Some(id)));
        if self.selected.is_none() {
            if let Some(project) = self.projects.first() {
                self.select_project(project.name.clone());
                return;
            }
            self.selected = self
                .rows
                .first()
                .and_then(|r| r["ID"].as_str())
                .map(str::to_owned);
        }
        if self.selected != previous {
            self.details = None;
            self.live_logs.reset();
            self.container_tab = ContainerTab::Overview;
        }
        if let Some(id) = self.selected.clone() {
            self.submit(runtime, Action::Inspect(id));
        } else {
            self.details = None;
        }
    }

    fn select_project(&mut self, name: String) {
        if self.project_selected.as_ref() != Some(&name) {
            self.project_logs_open = false;
            self.project_service = None;
            self.project_logs.reset();
        }
        self.compose = true;
        self.compose_import = false;
        self.project_selected = Some(name);
        self.live_logs.reset();
        self.text.clear();
    }

    fn select_container(&mut self, runtime: &Runtime, id: String) {
        self.compose = false;
        self.compose_import = false;
        self.selected = Some(id.clone());
        self.details = None;
        self.live_logs.reset();
        self.container_tab = ContainerTab::Overview;
        self.text.clear();
        self.submit(runtime, Action::Inspect(id));
    }

    pub(super) fn container_list(&mut self, ui: &mut egui::Ui, runtime: &Runtime) {
        egui::Panel::left("container-list")
            .resizable(true)
            .default_size(280.0)
            .min_size(248.0)
            .max_size(420.0)
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).surface)
                    .inner_margin(12),
            )
            .show(ui, |ui| {
                design::workspace_search(ui, &mut self.query, "Search apps and containers…");
                ui.add_space(12.0);
                design::eyebrow(ui, &format!("CONTAINERS  /  {}", self.rows.len()));
                ui.add_space(8.0);
                let visible = self.list_entries.get(
                    &self.rows,
                    &self.projects,
                    &self.collapsed_projects,
                    &self.query,
                );
                if visible.is_empty() && self.valid {
                    ui.label(
                        RichText::new(if self.rows.is_empty() && self.projects.is_empty() {
                            "No containers yet"
                        } else {
                            "No matching apps or containers"
                        })
                        .small()
                        .color(design::palette(ui).muted),
                    );
                }
                if self.pending.is_some() {
                    ui.disable();
                }
                egui::ScrollArea::vertical()
                    .id_salt("container-list-scroll")
                    .show_rows(ui, 60.0, visible.len(), |ui, range| {
                        for entry in &visible[range] {
                            match *entry {
                                Entry::Project(index) => {
                                    let project = &self.projects[index];
                                    let name = project.name.clone();
                                    let expanded = !self.collapsed_projects.contains(&name)
                                        || !self.query.trim().is_empty();
                                    let subtitle = format!(
                                        "Compose · {}",
                                        count(project.containers.len(), "container")
                                    );
                                    let state = project.state().to_owned();
                                    let has_containers = !project.containers.is_empty();
                                    ui.push_id(("project", &name), |ui| {
                                        ui.horizontal(|ui| {
                                            if ui
                                                .add_enabled(
                                                    has_containers && self.query.trim().is_empty(),
                                                    egui::Button::new(if expanded {
                                                        "⌄"
                                                    } else {
                                                        "›"
                                                    })
                                                    .frame(false),
                                                )
                                                .on_hover_text(if expanded {
                                                    "Collapse app"
                                                } else {
                                                    "Expand app"
                                                })
                                                .clicked()
                                            {
                                                if !self.collapsed_projects.remove(&name) {
                                                    self.collapsed_projects.insert(name.clone());
                                                }
                                                self.list_entries.invalidate();
                                            }
                                            if design::resource_row(
                                                ui,
                                                self.compose
                                                    && !self.compose_import
                                                    && self.project_selected.as_ref()
                                                        == Some(&name),
                                                &name,
                                                &subtitle,
                                                &state,
                                                design::Icon::Project,
                                            )
                                            .clicked()
                                            {
                                                self.select_project(name.clone());
                                            }
                                        });
                                    });
                                }
                                Entry::Container { index, grouped } => {
                                    let row = &self.rows[index];
                                    let id = text(row, "ID");
                                    let name = text(row, "Names");
                                    let image = text(row, "Image");
                                    let state = text(row, "State");
                                    ui.push_id(("container", &id), |ui| {
                                        ui.horizontal(|ui| {
                                            if grouped {
                                                ui.add_space(26.0);
                                            }
                                            if design::resource_row(
                                                ui,
                                                !self.compose
                                                    && self.selected.as_ref() == Some(&id),
                                                &name,
                                                &image,
                                                &state,
                                                design::Icon::Containers,
                                            )
                                            .clicked()
                                            {
                                                self.select_container(runtime, id.clone());
                                            }
                                        });
                                    });
                                }
                            }
                        }
                    });
            });
    }
}
