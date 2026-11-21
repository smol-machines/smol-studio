use super::*;
use serde_json::Value;
use smol_studio::docker::{Action, DockerWorker, Kind, Output};

#[derive(Clone, Debug, Eq, PartialEq)]
enum Owner {
    Machine(String),
    Container { name: String, id: String },
}

impl Owner {
    fn name(&self) -> &str {
        match self {
            Self::Machine(name) | Self::Container { name, .. } => name,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Port {
    target: String,
    host: Option<String>,
}

#[derive(Clone, Debug)]
struct Workload {
    owner: Owner,
    networks: Vec<String>,
    ports: Vec<Port>,
}

fn container_workloads(rows: Vec<Value>) -> Result<Vec<Workload>, String> {
    let mut workloads = Vec::with_capacity(rows.len());
    for row in rows {
        let field = |key: &str| {
            row[key]
                .as_str()
                .ok_or("Incomplete container network inventory.")
        };
        let id = field("ID")?;
        smol_studio::docker::validate_container_id(id)?;
        let mut networks: Vec<String> = field("Networks")?
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect();
        networks.sort();
        let mut ports = vec![];
        for entry in field("Ports")?
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            let (host, target) = match entry.split_once("->") {
                Some((host, target)) => {
                    let binding = match host.rsplit_once(':') {
                        Some((ip, port)) if ip.contains(':') && !ip.starts_with('[') => {
                            format!("[{ip}]:{port}")
                        }
                        _ => host.to_owned(),
                    };
                    (Some(binding), target)
                }
                None => (None, entry),
            };
            ports.push(Port {
                host,
                target: target.to_owned(),
            });
        }
        workloads.push(Workload {
            owner: Owner::Container {
                name: field("Names")?.into(),
                id: id.into(),
            },
            networks,
            ports,
        });
    }
    Ok(workloads)
}

#[derive(Default)]
pub(super) struct View {
    worker: Option<DockerWorker>,
    schedule: RefreshSchedule,
    pending: bool,
    result: Option<Result<Vec<Workload>, String>>,
    filter: String,
}

impl View {
    pub(super) fn update(&mut self, ctx: &egui::Context, runtime: &Runtime, visible: bool) {
        if let Some(worker) = &self.worker
            && let Ok(done) = worker.events.try_recv()
        {
            self.pending = false;
            self.schedule.completed(Instant::now());
            self.result = Some(done.result.and_then(|output| match output {
                Output::Rows(Kind::Containers, rows) => container_workloads(rows),
                _ => Err("Unexpected container port inventory.".into()),
            }));
        }
        if self.schedule.due(Instant::now(), visible, self.pending) {
            let worker = self.worker.get_or_insert_with(|| {
                let ctx = ctx.clone();
                DockerWorker::new(move || ctx.request_repaint())
            });
            match worker.submit(runtime.clone(), Action::Networking) {
                Ok(()) => self.pending = true,
                Err(error) => {
                    self.result = Some(Err(error));
                    self.schedule.completed(Instant::now());
                }
            }
        }
    }
}

impl Studio {
    pub(super) fn networking_header(&mut self, ui: &mut egui::Ui) {
        use crate::navigation_ui::Destination;
        let overview = self.workspace == Workspace::Networking;
        egui::Panel::top("networking-header")
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).base)
                    .inner_margin(egui::Margin::symmetric(20, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(design::heading(
                        if overview {
                            "Networking"
                        } else {
                            "Network details"
                        },
                        24.0,
                    ));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if overview {
                            if ui
                                .add_enabled(
                                    !self.docker.navigating(),
                                    egui::Button::new("Inspect networks…"),
                                )
                                .clicked()
                            {
                                self.navigate(Destination::Docker(Kind::Networks));
                            }
                        } else if ui
                            .add_enabled(!self.modal_open(), egui::Button::new("Back to workloads"))
                            .clicked()
                        {
                            self.navigate(Destination::Networking);
                        }
                    });
                });
            });
    }

    pub(super) fn networking_overview(&mut self, ui: &mut egui::Ui) {
        design::workspace_search(
            ui,
            &mut self.networking.filter,
            "Find a workload, port or network…",
        );
        ui.add_space(12.0);
        let mut workloads = vec![];
        let mut complete = self.inventory_valid;
        if self.inventory_valid {
            for machine in self
                .machines
                .iter()
                .filter(|m| matches!(m.state.as_str(), "running" | "paused"))
            {
                let mappings = machine.port_mappings.as_deref().unwrap_or_default();
                if mappings.len() < machine.ports {
                    complete = false;
                    ui.weak(format!("{} has unreported port mappings.", machine.name));
                }
                workloads.push(Workload {
                    owner: Owner::Machine(machine.name.clone()),
                    networks: vec![],
                    ports: mappings
                        .iter()
                        .map(|m| Port {
                            host: Some(format!("localhost:{}", m.host)),
                            target: format!("{}/{}", m.guest, m.protocol),
                        })
                        .collect(),
                });
            }
        } else if self.refresh_error {
            ui.weak("Virtual machine ports unavailable.")
                .on_hover_text(self.error.as_deref().unwrap_or_default());
        } else {
            ui.weak("Loading virtual machine ports…");
        }
        match &self.networking.result {
            Some(Ok(rows)) => workloads.extend_from_slice(rows),
            Some(Err(error)) => {
                complete = false;
                ui.weak("Container networking unavailable.")
                    .on_hover_text(error);
            }
            None => {
                complete = false;
                ui.weak("Loading containers…");
            }
        }
        let query = self.networking.filter.trim().to_lowercase();
        let matches = |value: &str| value.to_lowercase().contains(&query);
        workloads.retain(|w| {
            matches(w.owner.name())
                || w.networks.iter().any(|n| matches(n))
                || w.ports
                    .iter()
                    .any(|p| matches(&p.target) || p.host.as_deref().is_some_and(matches))
        });
        workloads.sort_by(|a, b| {
            a.owner.name().cmp(b.owner.name()).then_with(|| {
                matches!(a.owner, Owner::Container { .. })
                    .cmp(&matches!(b.owner, Owner::Container { .. }))
            })
        });
        if workloads.is_empty() {
            if complete {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| {
                    if query.is_empty() {
                        design::empty_state(
                            ui,
                            Icon::Network,
                            "No active workloads",
                            "Start a virtual machine or container to see its networking.",
                        );
                    } else {
                        ui.label("No matching workloads");
                        if ui.button("Clear search").clicked() {
                            self.networking.filter.clear();
                        }
                    }
                });
            }
            return;
        }
        let mut open = None;
        egui::ScrollArea::both().show(ui, |ui| {
            egui::Grid::new("workload-network-inventory")
                .striped(true)
                .spacing([20.0, 10.0])
                .show(ui, |ui| {
                    for title in [
                        "Workload",
                        "Workload port",
                        "On this computer",
                        "Container networks",
                    ] {
                        ui.strong(title);
                    }
                    ui.end_row();
                    for w in &workloads {
                        ui.vertical(|ui| {
                            if ui
                                .add_enabled(
                                    !self.docker.navigating(),
                                    egui::Link::new(w.owner.name()),
                                )
                                .clicked()
                            {
                                open = Some(w.owner.clone());
                            }
                            ui.weak(match w.owner {
                                Owner::Machine(_) => "Virtual machine",
                                Owner::Container { .. } => "Container",
                            });
                        });
                        if let Some(port) = w.ports.first() {
                            ui.monospace(&port.target);
                            ui.monospace(port.host.as_deref().unwrap_or("Not published"));
                        } else {
                            ui.label("—").on_hover_text("No reported ports");
                            ui.label("—");
                        }
                        ui.label(if w.networks.is_empty() {
                            "—".into()
                        } else {
                            w.networks.join(", ")
                        });
                        ui.end_row();
                        for port in w.ports.iter().skip(1) {
                            ui.label("");
                            ui.monospace(&port.target);
                            ui.monospace(port.host.as_deref().unwrap_or("Not published"));
                            ui.label("");
                            ui.end_row();
                        }
                    }
                });
        });
        match open {
            Some(Owner::Machine(name)) => {
                self.workspace = Workspace::Machines;
                self.location = Location::Local;
                self.query.clear();
                self.state_filter = None;
                self.selected_cloud = false;
                self.selected = Some(name);
                self.tab = Tab::Overview;
                self.logs.reset();
            }
            Some(Owner::Container { id, .. }) => {
                self.workspace = Workspace::Containers;
                self.docker.open_resource_container(&self.runtime, &id);
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn container_ports_and_networks_stay_with_their_owner() {
        let rows = vec![
            serde_json::json!({"ID":"abcdef123456","Names":"web","Networks":"frontend,backend","Ports":"80/tcp, 127.0.0.1:1234->80/tcp, :::2000-2002->3000-3002/udp"}),
            serde_json::json!({"ID":"aaaa","Names":"worker","Networks":"backend","Ports":""}),
        ];
        let result = container_workloads(rows).unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].networks, ["backend", "frontend"]);
        assert_eq!(result[0].ports.len(), 3);
        assert_eq!(
            result[0].ports[0],
            Port {
                target: "80/tcp".into(),
                host: None
            }
        );
        assert_eq!(result[0].ports[1].host.as_deref(), Some("127.0.0.1:1234"));
        assert_eq!(
            result[0].ports[2],
            Port {
                target: "3000-3002/udp".into(),
                host: Some("[::]:2000-2002".into())
            }
        );
        assert!(result[1].ports.is_empty());
    }
}
