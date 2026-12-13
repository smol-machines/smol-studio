use crate::app_access_ui;
#[cfg(target_os = "macos")]
use crate::design;
use eframe::egui;
#[cfg(target_os = "macos")]
use eframe::egui::RichText;
#[cfg(target_os = "macos")]
use smol_studio::app_gateway::desktop::{Controller, Phase};
use smol_studio::{app_access::Endpoint, container_details::ContainerDetails};

mod menu;
#[cfg(target_os = "macos")]
mod project;
pub use menu::Link;

#[cfg(all(test, target_os = "macos"))]
mod tests;

pub struct View {
    #[cfg(target_os = "macos")]
    controller: Option<Controller>,
    #[cfg(target_os = "macos")]
    error: Option<String>,
    #[cfg(target_os = "macos")]
    setup_open: bool,
    restart: bool,
    #[cfg(target_os = "macos")]
    restart_consumed: bool,
}
impl View {
    /// Read the running gateway's already-published routes; never request setup,
    /// refresh certificates, or read credentials just to populate a menu.
    pub fn menu_links(&self) -> Vec<Link> {
        #[cfg(target_os = "macos")]
        if let Some(controller) = &self.controller
            && controller.phase() == &Phase::Ready
        {
            return controller
                .session()
                .as_ref()
                .map(menu::links)
                .unwrap_or_default();
        }
        vec![]
    }
    pub fn new(ctx: &egui::Context, machines: smol_studio::app_gateway::machines::Feed) -> Self {
        #[cfg(target_os = "macos")]
        let (controller, error) = {
            let ctx = ctx.clone();
            match Controller::native(machines, move || ctx.request_repaint()) {
                Ok(c) => (Some(c), None),
                Err(e) => (None, Some(e.to_string())),
            }
        };
        #[cfg(not(target_os = "macos"))]
        let _ = (ctx, machines);
        Self {
            #[cfg(target_os = "macos")]
            controller,
            #[cfg(target_os = "macos")]
            error,
            #[cfg(target_os = "macos")]
            setup_open: false,
            restart: false,
            #[cfg(target_os = "macos")]
            restart_consumed: false,
        }
    }
    pub fn update(&mut self, endpoint: Option<&str>) {
        #[cfg(target_os = "macos")]
        if let Some(controller) = &mut self.controller {
            controller.select(endpoint);
            controller.poll();
            if controller.phase() == &Phase::RestartRequired && !self.restart_consumed {
                self.restart = true;
                self.restart_consumed = true;
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = endpoint;
    }
    pub fn restart_requested(&self) -> bool {
        self.restart
    }
    pub fn setting_up(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.controller.as_ref().is_some_and(Controller::setting_up);
        #[cfg(not(target_os = "macos"))]
        false
    }
    pub fn restart_acknowledged(&mut self) {
        self.restart = false;
    }
    pub fn restart_failed(&mut self, error: String) {
        self.restart = false;
        #[cfg(target_os = "macos")]
        {
            self.error = Some(error);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = error;
    }
    pub fn modal_open(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.setup_open;
        #[cfg(not(target_os = "macos"))]
        false
    }
    pub fn agent_access(
        &self,
        details: &ContainerDetails,
    ) -> smol_studio::app_gateway::access::Access {
        use smol_studio::app_gateway::access::{Access, Status};
        #[cfg(target_os = "macos")]
        {
            match &self.controller {
                Some(controller) => controller.access(details),
                None => Access::unavailable(
                    Status::Failed,
                    self.error
                        .as_deref()
                        .unwrap_or("App addresses are unavailable."),
                ),
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = details;
            Access::unavailable(
                Status::Unsupported,
                "Automatic app addresses are not available on this platform; use published ports.",
            )
        }
    }
    /// Use the same setup and retry controls from environment app cards, so
    /// local/cloud machine users never have to visit the container workspace.
    pub fn machine_controls(&mut self, ui: &mut egui::Ui) {
        #[cfg(target_os = "macos")]
        {
            let phase = self
                .controller
                .as_ref()
                .map(|c| c.phase().clone())
                .unwrap_or(Phase::Waiting);
            let mut action = None;
            if phase == Phase::Ready {
                if let Some(problem) = self
                    .controller
                    .as_ref()
                    .and_then(Controller::machine_apps)
                    .and_then(|s| s.problem)
                {
                    ui.label(problem);
                    if ui.button("Retry addresses").clicked() {
                        action = Some(Action::Refresh);
                    }
                }
            } else {
                if let Some(error) = &self.error {
                    ui.colored_label(design::palette(ui).red, error);
                }
                action = preparation(
                    ui,
                    &Status {
                        phase: &phase,
                        session: None,
                        error: self.error.as_deref(),
                        restarting: self.restart,
                    },
                );
            }
            self.apply_action(action);
            self.setup_dialog(ui.ctx());
        }
        #[cfg(not(target_os = "macos"))]
        let _ = ui;
    }
    pub fn show(&mut self, ui: &mut egui::Ui, details: &ContainerDetails, published: &[Endpoint]) {
        #[cfg(not(target_os = "macos"))]
        app_access_ui::show(
            ui,
            "This computer",
            details.state == "running",
            published,
            "Publish a host port when creating the container to open your app here.",
        );
        #[cfg(target_os = "macos")]
        {
            let phase = self
                .controller
                .as_ref()
                .map(|c| c.phase().clone())
                .unwrap_or(Phase::Waiting);
            let state = self.controller.as_ref().and_then(Controller::session);
            let status = Status {
                phase: &phase,
                session: state.as_ref(),
                error: self.error.as_deref(),
                restarting: self.restart,
            };
            let action = app_card(ui, details, published, status);
            self.apply_action(action);
            self.setup_dialog(ui.ctx());
        }
    }
    pub fn show_project(&mut self, ui: &mut egui::Ui, project: &smol_studio::compose::Project) {
        #[cfg(target_os = "macos")]
        {
            let phase = self
                .controller
                .as_ref()
                .map(|c| c.phase().clone())
                .unwrap_or(Phase::Waiting);
            let state = self.controller.as_ref().and_then(Controller::session);
            let action = project::card(
                ui,
                project,
                Status {
                    phase: &phase,
                    session: state.as_ref(),
                    error: self.error.as_deref(),
                    restarting: self.restart,
                },
            );
            self.apply_action(action);
            self.setup_dialog(ui.ctx());
            ui.add_space(16.0);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (ui, project);
    }

    #[cfg(target_os = "macos")]
    fn apply_action(&mut self, action: Option<Action>) {
        match action {
            Some(Action::Setup) => self.setup_open = true,
            Some(Action::Retry) => {
                if let Some(c) = &mut self.controller {
                    c.retry();
                }
            }
            Some(Action::Refresh) => {
                if let Some(c) = &self.controller {
                    c.refresh();
                }
            }
            Some(Action::Restart) => {
                self.restart = true;
                self.error = None;
            }
            None => {}
        }
    }

    #[cfg(target_os = "macos")]
    fn setup_dialog(&mut self, ctx: &egui::Context) {
        if !self.setup_open {
            return;
        }
        let modal = egui::Modal::new(egui::Id::unique("local-app-setup")).backdrop_color(egui::Color32::TRANSPARENT).frame(design::card(ctx)).show(ctx,|ui| {
            ui.set_width(380.0);
            ui.label(design::heading("Enable local app addresses", 20.0));
            ui.add_space(12.0);
            ui.label("Your web apps will get addresses such as https://web.smol.localhost, accessible only from this computer.");
            ui.add_space(10.0);
            ui.label("macOS will ask to install a small socket helper and trust Studio’s local HTTPS certificate. The helper exits immediately; Studio serves the addresses.");
            ui.add_space(10.0);
            ui.label("Studio will restart to activate the addresses. Your containers and machines keep running.");
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.add(design::primary(ui,"Enable and restart")).clicked() {
                    if let Some(controller)=&mut self.controller {controller.setup();}
                    self.error=None;self.setup_open=false;self.restart_consumed=false;
                }
                if ui.button("Cancel").clicked(){self.setup_open=false;}
            });
        });
        if modal.should_close() {
            self.setup_open = false;
        }
    }
}
#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Setup,
    Retry,
    Refresh,
    Restart,
}

#[cfg(target_os = "macos")]
pub(crate) struct Status<'a> {
    pub phase: &'a Phase,
    pub session: Option<&'a smol_studio::app_gateway::session::State>,
    pub error: Option<&'a str>,
    pub restarting: bool,
}

/// Render one coherent snapshot; controller actions are applied after rendering.
#[cfg(target_os = "macos")]
pub(crate) fn app_card(
    ui: &mut egui::Ui,
    details: &ContainerDetails,
    published: &[Endpoint],
    status: Status<'_>,
) -> Option<Action> {
    let mut action = None;
    design::card(ui.ctx()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(design::heading("App access", 14.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new("This computer")
                        .size(11.5)
                        .color(design::palette(ui).muted),
                );
            });
        });
        ui.add_space(12.0);
        if let Some(error) = status.error {
            ui.colored_label(design::palette(ui).red, error);
        }
        match status.phase {
            Phase::Ready => {
                if let Some(state) = status.session {
                    if let Some(problem) = &state.problem {
                        ui.label(problem);
                        if ui.button("Retry addresses").clicked() {
                            action = Some(Action::Refresh);
                        }
                    } else if details.state != "running" {
                        ui.label(if details.state == "paused" {
                            "Resume this container to open its apps."
                        } else {
                            "Start this container to open its apps."
                        });
                    } else {
                        let apps: Vec<_> = state.snapshot.container_apps(details).collect();
                        if apps.is_empty() {
                            ui.label(if state.refreshing {
                                "Discovering web apps…"
                            } else {
                                "Addresses appear automatically when a web server starts listening."
                            });
                        } else {
                            let primary = smol_studio::app_gateway::discovery::container_address(
                                &details.name,
                            );
                            let first = apps.iter().position(|a| a.name == primary).unwrap_or(0);
                            app_row(ui, apps[first]);
                            if apps.len() > 1 {
                                ui.collapsing(
                                    format!("Other addresses ({})", apps.len() - 1),
                                    |ui| {
                                        for (i, app) in apps.iter().enumerate() {
                                            if i != first {
                                                app_row(ui, app);
                                            }
                                        }
                                    },
                                );
                            }
                        }
                        if let Some(problem) = state.snapshot.unavailable.get(&details.id) {
                            ui.label(
                                RichText::new(problem)
                                    .size(12.0)
                                    .color(design::palette(ui).muted),
                            );
                            if ui.button("Retry addresses").clicked() {
                                action = Some(Action::Refresh);
                            }
                        }
                    }
                } else {
                    ui.label("Loading app addresses…");
                }
            }
            _ => action = preparation(ui, &status),
        }
        if !published.is_empty() {
            ui.add_space(12.0);
            ui.collapsing("Published ports", |ui| {
                app_access_ui::rows(ui, "This computer", details.state == "running", published)
            });
        }
    });
    action
}

#[cfg(target_os = "macos")]
fn app_row(ui: &mut egui::Ui, app: &smol_studio::app_gateway::discovery::App) {
    let url = app.url();
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Open app").clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(&url));
            }
            if ui.add(design::copy_button("Copy URL")).clicked() {
                ui.ctx().copy_text(url.clone());
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(&url).monospace()).truncate())
                    .on_hover_text(&url);
            });
        });
    });
    ui.label(
        RichText::new(format!("HTTPS · container port {}", app.port))
            .size(11.5)
            .color(design::palette(ui).muted),
    );
}

#[cfg(target_os = "macos")]
fn preparation(ui: &mut egui::Ui, status: &Status<'_>) -> Option<Action> {
    let mut action = None;
    match status.phase {
        Phase::NeedsSetup => {
            ui.label("Give your apps private HTTPS addresses that work from this computer.");
            if ui
                .add(design::primary(ui, "Enable local app addresses"))
                .clicked()
            {
                action = Some(Action::Setup);
            }
        }
        Phase::Starting => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Preparing local app addresses…");
            });
        }
        Phase::RestartRequired => {
            if status.restarting {
                ui.label("Setup complete. Studio will restart when current operations finish.");
            } else {
                ui.label("Setup complete. Restart Studio to activate app addresses.");
                if ui.button("Restart Studio").clicked() {
                    action = Some(Action::Restart);
                }
            }
        }
        Phase::Failed(error) => {
            ui.label(error);
            ui.horizontal(|ui| {
                if ui.button("Try again").clicked() {
                    action = Some(Action::Retry);
                }
                if ui.button("Restart Studio").clicked() {
                    action = Some(Action::Restart);
                }
            });
        }
        Phase::Waiting => {
            ui.label("App addresses will appear when local workloads are ready.");
        }
        Phase::Unsupported => {
            ui.label("Automatic app addresses are unavailable for this engine.");
        }
        Phase::Ready => {}
    }
    action
}
