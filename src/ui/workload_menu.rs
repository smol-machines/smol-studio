use super::*;
use crate::desktop_menu::model::{Action, Entry, Snapshot, Target, Verb};

impl Studio {
    pub(super) fn receive_menu_app_failure(&mut self, ctx: &egui::Context) {
        let Some(request) = self.cloud.take_menu_app_failure() else {
            return;
        };
        if matches!(&request, smol_studio::app_routes::Request::Local { runtime, .. } if runtime != &self.runtime)
        {
            return;
        }
        self.workspace = Workspace::Machines;
        self.location = Location::All;
        self.query.clear();
        self.state_filter = None;
        match request {
            smol_studio::app_routes::Request::Local { name, .. } => {
                self.selected_cloud = false;
                self.selected = Some(name);
                self.tab = Tab::Overview;
            }
            smol_studio::app_routes::Request::Cloud { .. } => self.selected_cloud = true,
        }
        crate::desktop_menu::reveal(ctx);
    }

    pub(super) fn workload_menu(&self) -> Snapshot {
        let enabled = !self.modal_open() && !self.switcher.open && !self.docker.modal_open();
        let mut virtual_machines: Vec<_> = self
            .machines
            .iter()
            .map(|machine| {
                let target = Target::Local(self.runtime.clone(), machine.name.clone());
                let mut entry = Entry::new(&machine.name, "Local", &machine.state);
                let ready = enabled && self.local_ready() && !self.inventory.busy();
                entry.add("Open in Studio", &target, Verb::Open, enabled);
                if machine.can_start() {
                    entry.add("Start", &target, Verb::Start, ready);
                }
                if machine.can_stop() {
                    entry.add("Stop", &target, Verb::Stop, ready);
                    if machine.pid.is_some_and(|pid| pid > 1) {
                        entry.add(
                            "Force stop",
                            &target,
                            Verb::ForceStop,
                            ready || (enabled && self.stopping(&machine.name)),
                        );
                    }
                }
                if machine.state == "paused" {
                    entry.add("Resume", &target, Verb::Resume, ready);
                }
                if machine.state == "running" {
                    entry.add("Open terminal", &target, Verb::Terminal, ready);
                    entry.add("Browse files", &target, Verb::Files, ready);
                    for port in machine.port_mappings.as_deref().unwrap_or_default() {
                        if port.protocol.eq_ignore_ascii_case("tcp")
                            && port.host != 0
                            && port.guest != 0
                        {
                            entry.children.push(self.cloud.menu_app_entry(
                                smol_studio::app_routes::Request::Local {
                                    runtime: self.runtime.clone(),
                                    name: machine.name.clone(),
                                    pid: machine.pid,
                                    guest: port.guest,
                                },
                                ready && machine.pid.is_some(),
                            ));
                        }
                    }
                }
                entry.add("Show logs", &target, Verb::Logs, enabled);
                entry.add("Copy machine name", &target, Verb::Copy, enabled);
                entry
            })
            .collect();
        virtual_machines.extend(self.cloud.workload_menu(enabled));
        virtual_machines.sort_by_key(|e| e.title.to_lowercase());
        if self.inventory.busy() {
            virtual_machines.insert(0, Entry::notice("Updating virtual machines…"));
        }
        Snapshot {
            virtual_machines,
            containers: self.docker.workload_menu(&self.runtime, enabled),
            contexts: self.kubernetes.context_menu(enabled),
        }
    }

    pub(super) fn receive_workload_menu(&mut self, ctx: &egui::Context) {
        if self.desktop_menu.take_workload_refresh() {
            self.refresh_workload_menu(ctx);
        }
        for action in self.desktop_menu.take_workload_actions() {
            self.workload_menu_action(ctx, action);
        }
    }

    fn refresh_workload_menu(&mut self, ctx: &egui::Context) {
        if !self.modal_open() {
            self.kubernetes.refresh_contexts(ctx);
            self.refresh_inventory();
            self.docker.refresh_workload_menu(&self.runtime);
            self.cloud.refresh_workload_menu();
        }
    }

    pub(super) fn workload_menu_action(&mut self, ctx: &egui::Context, action: Action) -> bool {
        // Resolve the exact identity again after queued native input, account/runtime
        // changes, inventory completions and modal guards have been processed.
        if !self.workload_menu().permits(&action) {
            return false;
        }
        if let Target::KubernetesContext(selection) = &action.target {
            if action.verb != Verb::SelectContext {
                return false;
            }
            self.kubernetes.select_context(ctx, selection.clone());
            return true;
        }
        if let Target::MachineApp { request, .. } = &action.target {
            match action.verb {
                Verb::OpenApp | Verb::CopyApp => self
                    .cloud
                    .open_workload_app(request.clone(), action.verb == Verb::CopyApp),
                _ => return false,
            }
            return true;
        }
        if !action.verb.opens_studio()
            && let Target::App { url, .. } = &action.target
        {
            match action.verb {
                Verb::OpenApp => ctx.open_url(egui::OpenUrl::new_tab(url)),
                Verb::CopyApp => ctx.copy_text(url.clone()),
                _ => return false,
            }
            return true;
        }
        if action.verb == Verb::Copy {
            let value = match &action.target {
                Target::Local(_, value)
                | Target::Container(_, value)
                | Target::Project(_, value) => value,
                Target::Cloud { id, .. } => id,
                Target::App { .. } | Target::MachineApp { .. } | Target::KubernetesContext(_) => {
                    return false;
                }
            };
            ctx.copy_text(value.clone());
            return true;
        }
        match &action.target {
            Target::Local(_, name) => {
                self.workspace = Workspace::Machines;
                self.location = Location::All;
                self.query.clear();
                self.state_filter = None;
                self.selected_cloud = false;
                self.selected = Some(name.clone());
                self.logs.reset();
                self.tab = match action.verb {
                    Verb::Logs => Tab::Logs,
                    Verb::Files => Tab::Files,
                    _ => Tab::Overview,
                };
                match action.verb {
                    Verb::Start => self.submit(Operation::Start(name.clone())),
                    Verb::ForceStop => {
                        self.force_stop = self
                            .machines
                            .iter()
                            .find(|m| &m.name == name)
                            .map(|m| (m.name.clone(), m.pid))
                    }
                    Verb::Stop => self.submit(Operation::Stop(name.clone())),
                    Verb::Resume => self.submit(Operation::Resume(name.clone())),
                    Verb::Terminal => self.open_machine_console(ctx, name),
                    _ => {}
                }
            }
            Target::Cloud { .. } => {
                self.workspace = Workspace::Machines;
                self.location = Location::All;
                self.query.clear();
                self.state_filter = None;
                self.selected_cloud = true;
                self.cloud.workload_menu_action(ctx, &action);
            }
            Target::Container(..) | Target::Project(..) => {
                self.workspace = Workspace::Containers;
                self.docker
                    .workload_menu_action(ctx, &self.runtime, &action);
            }
            Target::App { .. } | Target::MachineApp { .. } | Target::KubernetesContext(_) => {
                return false;
            }
        }
        true
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
