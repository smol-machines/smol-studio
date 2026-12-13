use super::*;
use smol_studio::app_routes::Request;

impl CloudView {
    pub fn named_apps(&self) -> smol_studio::app_gateway::machines::Feed {
        self.worker.named_apps()
    }
    pub fn hold_local_apps(
        &self,
        runtime: &smol_studio::runtime::Runtime,
        name: &str,
    ) -> Result<smol_studio::app_routes::LocalHold, String> {
        self.worker.hold_local_apps(runtime, name)
    }
    pub fn set_local_runtime(&self, runtime: smol_studio::runtime::Runtime) -> Result<(), String> {
        self.worker.set_local_runtime(runtime)
    }
    pub fn reconcile_local_apps(
        &self,
        runtime: &smol_studio::runtime::Runtime,
        machines: &[smol_studio::model::Machine],
    ) {
        let _ = self.worker.reconcile_local_apps(runtime, machines);
    }
    pub fn local_app_access(
        &mut self,
        ui: &mut egui::Ui,
        runtime: &smol_studio::runtime::Runtime,
        machine: &smol_studio::model::Machine,
        enabled: bool,
        addresses: &mut crate::local_apps_ui::View,
    ) {
        let requests = machine
            .port_mappings
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter(|port| {
                port.protocol.eq_ignore_ascii_case("tcp") && port.host != 0 && port.guest != 0
            })
            .map(|port| Request::Local {
                runtime: runtime.clone(),
                name: machine.name.clone(),
                pid: machine.pid,
                guest: port.guest,
            })
            .collect();
        self.app_access(
            ui,
            enabled && machine.state == "running",
            requests,
            addresses,
        );
        if let Some(error) = &self.local_app_error {
            ui.colored_label(design::palette(ui).red, error);
        }
    }

    pub(super) fn app_access(
        &mut self,
        ui: &mut egui::Ui,
        running: bool,
        requests: Vec<Request>,
        addresses: &mut crate::local_apps_ui::View,
    ) {
        self.app_access_card(ui, running, requests, Some(addresses));
    }

    pub(super) fn transfer_app_access(
        &mut self,
        ui: &mut egui::Ui,
        requests: Vec<Request>,
        available: bool,
    ) {
        self.app_access_card(ui, available, requests, None);
    }

    pub(super) fn transfer_account_matches(&self, endpoint: &str, account: &str) -> bool {
        self.valid
            && self.snapshot.endpoint == endpoint
            && self
                .tenant
                .as_deref()
                .is_none_or(|selected| selected == account)
            && self.snapshot.identity.as_ref().is_some_and(|i| {
                i.tenant_id.as_deref() == Some(account)
                    && i.allows("machine:read")
                    && i.allows("machine:exec")
            })
    }

    fn app_access_card(
        &mut self,
        ui: &mut egui::Ui,
        running: bool,
        requests: Vec<Request>,
        addresses: Option<&mut crate::local_apps_ui::View>,
    ) {
        let mut selected = None;
        design::card(ui.ctx()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(design::heading("App access", 14.0));
            ui.add_space(12.0);
            if requests.is_empty() {
                ui.label(RichText::new("Publish a TCP port to open your app here.").size(12.0).color(design::palette(ui).muted));
            }
            for (index, request) in requests.iter().enumerate() {
                let guest = match request { Request::Local { guest, .. } | Request::Cloud { guest, .. } => guest };
                if index != 0 { ui.add_space(8.0); ui.separator(); ui.add_space(8.0); }
                ui.push_id(index, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("Port {guest}")).size(12.0).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add_enabled(running && !self.pending, design::copy_button("Copy URL")).clicked() { selected = Some((request.clone(), true)); }
                            if ui.add_enabled(running && !self.pending, egui::Button::new("Open app"))
                                .on_hover_text("Open this HTTP app at its private address on this computer.")
                                .on_disabled_hover_text("Start the machine and wait for the current operation to finish.")
                                .clicked() { selected = Some((request.clone(), false)); }
                        });
                    });
                    let background = self.cloud_app_status.iter().chain(&self.local_app_status).find(|status| same_app(&status.request, request));
                    if let Some(url) = background.map(|status| &status.url).or_else(|| self.app_links.iter().find(|(key, _)| key == request).map(|(_, url)| url)) {
                        let url = self.named_apps().ready_url(url).unwrap_or_else(|| url.clone());
                        ui.add(egui::Label::new(RichText::new(&url).monospace().size(11.5)).truncate()).on_hover_text(url);
                    } else {
                        ui.label(RichText::new("A private address is saved when you open or copy it.").size(11.5).color(design::palette(ui).muted));
                    }
                    if let Some((key, error)) = &self.app_error && key == request {
                        ui.colored_label(design::palette(ui).red, error);
                    } else if let Some(error) = background.and_then(|status| status.error.as_ref()) {
                        ui.colored_label(design::palette(ui).red, error);
                    }
                });
            }
            if !requests.is_empty() {
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(8.0);
                if let Some(addresses) = addresses {
                    addresses.machine_controls(ui);
                    ui.add_space(8.0);
                }
                ui.label(RichText::new("Saved addresses follow this environment between this computer and Smol Cloud, while Studio is open.").size(11.5).color(design::palette(ui).muted));
            }
        });
        if let Some((request, copy)) = selected {
            self.app_error = None;
            self.send(Action::OpenApp { request, copy });
        }
    }
}

fn same_app(a: &Request, b: &Request) -> bool {
    match (a, b) {
        (
            Request::Local {
                runtime: a,
                name: x,
                guest: p,
                ..
            },
            Request::Local {
                runtime: b,
                name: y,
                guest: q,
                ..
            },
        ) => a == b && x == y && p == q,
        _ => a == b,
    }
}
