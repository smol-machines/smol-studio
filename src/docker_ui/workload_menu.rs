use super::*;
use crate::desktop_menu::model::{Action as MenuAction, Entry, Target, Verb};

fn field<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or_default()
}

impl DockerView {
    pub fn refresh_workload_menu(&mut self, runtime: &Runtime) {
        if !self.connected() {
            self.menu_refresh_requested = false;
            return;
        }
        self.menu_refresh_requested = true;
        if self.pending.is_none() && !self.modal_open() {
            let endpoint = self.connection.as_ref().and_then(|c| c.endpoint.clone());
            if self.menu_runtime.as_ref() != Some(runtime) || self.menu_endpoint != endpoint {
                self.menu_rows.clear();
                self.menu_projects.clear();
            }
            self.menu_runtime = Some(runtime.clone());
            self.menu_endpoint = endpoint;
            self.menu_refresh_requested = false;
            self.menu_valid = false;
            self.menu_failed = false;
            self.submit(runtime, Action::MenuInventory);
        }
    }

    pub(super) fn remember_workload_menu(
        &mut self,
        runtime: &Runtime,
        inventory: &smol_studio::container_inventory::Inventory,
    ) {
        self.menu_rows = inventory.rows.clone();
        self.menu_projects = inventory.projects.clone();
        self.menu_runtime = Some(runtime.clone());
        self.menu_endpoint = self.connection.as_ref().and_then(|c| c.endpoint.clone());
        self.menu_valid = true;
        self.menu_failed = false;
        self.menu_refresh_requested = false;
    }

    pub(super) fn inventory_matches(&self, runtime: &Runtime) -> bool {
        self.connected()
            && self.menu_runtime.as_ref() == Some(runtime)
            && self.menu_endpoint.as_deref()
                == self.connection.as_ref().and_then(|c| c.endpoint.as_deref())
    }

    pub(super) fn show_cached_containers(&mut self) {
        self.rows.clone_from(&self.menu_rows);
        self.projects.clone_from(&self.menu_projects);
        self.projects_valid = self.menu_valid;
        self.valid = self.menu_valid;
        self.list_entries.invalidate();
    }

    pub fn workload_menu(&self, runtime: &Runtime, enabled: bool) -> Vec<Entry> {
        if !self.inventory_matches(runtime) {
            return vec![];
        }
        let ready = enabled && self.menu_valid && self.pending.is_none() && !self.modal_open();
        let mut app_links = std::collections::HashMap::<_, Vec<_>>::new();
        for link in self.local_apps.menu_links() {
            app_links
                .entry(link.container.clone())
                .or_default()
                .push(link);
        }
        let container = |row: &Value| {
            let id = field(row, "ID");
            let name = field(row, "Names");
            let state = field(row, "State");
            let target = Target::Container(runtime.clone(), id.into());
            let mut entry = Entry::new(name, "Container", state);
            if state == "running" {
                add_app_links(
                    &mut entry,
                    runtime,
                    id,
                    name,
                    app_links.get(id).map(Vec::as_slice).unwrap_or_default(),
                    ready,
                );
            }
            entry.add("Open in Studio", &target, Verb::Open, ready);
            if matches!(state, "created" | "exited") {
                entry.add("Start", &target, Verb::Start, ready);
            }
            if matches!(state, "running" | "paused" | "restarting") {
                entry.add("Stop", &target, Verb::Stop, ready);
                if state == "running" {
                    entry.add("Force stop…", &target, Verb::ForceStop, ready);
                }
            }
            if state == "paused" {
                entry.add("Resume", &target, Verb::Resume, ready);
            }
            if state == "running" {
                entry.add("Open terminal", &target, Verb::Terminal, ready);
                entry.add("Browse files", &target, Verb::Files, ready);
            }
            entry.add("Show logs", &target, Verb::Logs, ready);
            entry.add("Copy container ID", &target, Verb::Copy, enabled);
            entry
        };
        let mut grouped = std::collections::HashSet::new();
        let mut entries = Vec::new();
        for project in &self.menu_projects {
            let target = Target::Project(runtime.clone(), project.name.clone());
            let mut entry = Entry::new(&project.name, "Compose", project.state());
            entry.add("Open in Studio", &target, Verb::Open, ready);
            entry.add("Show logs", &target, Verb::Logs, ready);
            if project.containers.iter().any(|c| c.can_start()) {
                entry.add("Start containers", &target, Verb::Start, ready);
            }
            if project.containers.iter().any(|c| c.can_stop()) {
                entry.add("Stop containers", &target, Verb::Stop, ready);
            }
            for c in &project.containers {
                if let Some(row) = self.menu_rows.iter().find(|r| field(r, "ID") == c.id) {
                    grouped.insert(c.id.as_str());
                    entry.children.push(container(row));
                }
            }
            entries.push(entry);
        }
        entries.extend(
            self.menu_rows
                .iter()
                .filter(|r| !grouped.contains(field(r, "ID")))
                .map(container),
        );
        entries.sort_by_key(|e| e.title.to_lowercase());
        if matches!(self.pending, Some(Action::MenuInventory)) || self.menu_refresh_requested {
            entries.insert(0, Entry::notice("Updating containers…"));
        } else if self.menu_failed {
            entries.insert(
                0,
                Entry::notice("Could not refresh containers; reopen this menu to retry."),
            );
        }
        entries
    }

    pub fn workload_menu_action(
        &mut self,
        ctx: &egui::Context,
        runtime: &Runtime,
        action: &MenuAction,
    ) {
        self.kind = Kind::Containers;
        self.opened = true;
        self.query.clear();
        self.show_cached_containers();
        match &action.target {
            Target::Project(_, name) => {
                self.select_project(name.clone());
                match action.verb {
                    Verb::Start | Verb::Stop => self.submit(
                        runtime,
                        Action::Project {
                            name: name.clone(),
                            action: if action.verb == Verb::Start {
                                ProjectAction::Start
                            } else {
                                ProjectAction::Stop
                            },
                        },
                    ),
                    Verb::Logs => self.project_logs_open = true,
                    _ => {}
                }
            }
            Target::Container(_, id) => {
                if action.verb == Verb::Copy {
                    ctx.copy_text(id.clone());
                    return;
                }
                // Avoid a second worker submission: actions select their target, while
                // navigation loads details through the same inspector request as the list.
                match action.verb {
                    Verb::ForceStop => {
                        self.confirm = Some(Action::Kill(id.clone()));
                    }
                    Verb::Start | Verb::Stop | Verb::Resume => {
                        self.compose = false;
                        self.compose_import = false;
                        self.selected = Some(id.clone());
                        self.details = None;
                        self.live_logs.reset();
                        self.container_tab = ContainerTab::Overview;
                        self.submit(
                            runtime,
                            match action.verb {
                                Verb::Start => Action::Start(id.clone()),
                                Verb::Resume => Action::Resume(id.clone()),
                                _ => Action::Stop(id.clone()),
                            },
                        );
                    }
                    Verb::Terminal => {
                        let name = self
                            .menu_rows
                            .iter()
                            .find(|r| field(r, "ID") == id)
                            .map(|r| field(r, "Names").to_owned())
                            .unwrap_or_else(|| id.clone());
                        self.terminal_request = Some((id.clone(), name));
                        self.select_container(runtime, id.clone());
                    }
                    _ => {
                        self.select_container(runtime, id.clone());
                        self.container_tab = match action.verb {
                            Verb::Logs => ContainerTab::Logs,
                            Verb::Files => ContainerTab::Files,
                            _ => ContainerTab::Overview,
                        };
                    }
                }
            }
            _ => {}
        }
    }
}

fn add_app_links(
    entry: &mut Entry,
    runtime: &Runtime,
    id: &str,
    name: &str,
    links: &[crate::local_apps_ui::Link],
    enabled: bool,
) {
    let mut links: Vec<_> = links.iter().filter(|link| link.container == id).collect();
    links.sort_by(|a, b| {
        b.primary_for(name)
            .cmp(&a.primary_for(name))
            .then(a.url.cmp(&b.url))
    });
    for (index, link) in links.into_iter().enumerate() {
        let target = Target::App {
            runtime: runtime.clone(),
            container: id.into(),
            started_at: link.started_at.clone(),
            url: link.url.clone(),
        };
        if index == 0 {
            entry.add("Open app", &target, Verb::OpenApp, enabled);
            entry.add("Copy app URL", &target, Verb::CopyApp, enabled);
        } else {
            let mut alias = Entry::notice(&link.url);
            alias.add("Open in browser", &target, Verb::OpenApp, enabled);
            alias.add("Copy URL", &target, Verb::CopyApp, enabled);
            entry.children.push(alias);
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
