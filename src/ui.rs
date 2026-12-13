mod agents;
mod help;
mod machines;
mod networking;
mod settings;
mod start;
mod workload_location;
mod workload_menu;
use crate::design::Location;

use eframe::egui::{self, Margin, RichText, Vec2};
use smol_studio::{
    inventory::Inventory,
    model::{Machine, Operation},
    runtime::{Payload, Runtime, Worker},
    schedule::{REFRESH_INTERVAL, RefreshSchedule},
};
use std::time::Instant;

use crate::design::{self, Icon, theme};
use crate::navigation_ui::Destination;
use smol_studio::docker::Kind;

#[derive(Clone, Copy, Debug, PartialEq, Hash)]
enum Tab {
    Overview,
    Usage,
    Files,
    Logs,
    Console,
}

#[derive(Clone, Copy, PartialEq)]
enum Workspace {
    Home,
    Help,
    Settings,
    Networking,
    ActivityMonitor,
    Kubernetes,
    Machines,
    Containers,
    WorkloadInventory(smol_studio::docker::Kind, Location),
}

pub struct Studio {
    agent_bridge: Option<smol_studio::agents::Bridge>,
    agent_error: Option<String>,
    machine_agent: Option<agents::Pending>,
    appearance: crate::appearance::Appearance,
    visibility: crate::visibility::Visibility,
    desktop_menu: crate::desktop_menu::DesktopMenu,
    switcher: crate::navigation_ui::Switcher,
    /// A container page chosen while a quiet load ran; opened when it ends.
    queued_destination: Option<Destination>,
    cloud: crate::cloud_ui::CloudView,
    workspace: Workspace,
    workload_selection: Option<(bool, String)>,
    terminals: crate::terminal_ui::Terminals,
    machine_consoles: crate::terminal_ui::Terminals,
    docker: crate::docker_ui::DockerView,
    kubernetes: crate::kubernetes_ui::KubernetesView,
    runtime: Runtime,
    worker: Worker,
    inventory: Inventory,
    networking: networking::View,
    usage: smol_studio::usage::Usage,
    activity_monitor: smol_studio::resource_monitor::Monitor,
    activity_monitor_view: crate::activity_monitor_ui::View,
    machines: Vec<Machine>,
    selected: Option<String>,
    selected_cloud: bool,
    selected_row_position: Option<usize>,
    location: Location,
    settings_scroll_to: Option<settings::Section>,
    state_filter: Option<String>,
    query: String,
    tab: Tab,
    logs: crate::live_logs_ui::LiveLogs,
    files: crate::files_ui::FilesView,
    pending: Option<Operation>,
    schedule: RefreshSchedule,
    last_refresh: Option<Instant>,
    inventory_valid: bool,
    error: Option<String>,
    refresh_error: bool,
    activity: String,
    close_notice: bool,
    relaunching: bool,
    create: Option<crate::new_machine_ui::Editor>,
    editing: Option<crate::machine_settings_ui::Editor>,
    settings_request: Option<String>,
    force_stop: Option<(String, Option<u32>)>,
    queued_force_stop: Option<Operation>,
    delete: Option<String>,
    #[cfg(target_os = "linux")]
    installation: crate::installation_ui::View,
    settings_error: Option<String>,
    settings_appearance_error: Option<String>,
    settings_agent_result: Option<Result<(), String>>,
    #[cfg(target_os = "macos")]
    settings_menu_error: Option<String>,
    settings_feedback: Option<String>,
    settings_scroll_error: bool,
    settings_candidate: Option<Runtime>,
    settings_picker: crate::file_picker::FilePicker,
    runtime_path: String,
    command: String,
    output: Option<(String, String)>,
    live_access: crate::live_access_ui::Editor,
    console_machine: Option<String>,
    console_revision: u64,
    console_snapshot: Option<smol_studio::command_progress::Snapshot>,
}

#[cfg(test)]
mod sidebar_tests;
#[cfg(all(test, target_os = "linux"))]
mod visibility_tests;

/// Sidebar groups in order; Help and Settings sit in the footer below them.
const NAV_GROUPS: [(&str, &[Destination]); 4] = [
    (
        "General",
        &[
            Destination::Home,
            Destination::ActivityMonitor,
            Destination::Networking,
        ],
    ),
    (
        crate::desktop_menu::model::VIRTUAL_MACHINES_SECTION,
        &[Destination::Machines],
    ),
    (
        "Containers",
        &[
            Destination::Docker(Kind::Containers),
            Destination::Docker(Kind::Images),
            Destination::Kubernetes,
        ],
    ),
    ("Storage", &[Destination::Docker(Kind::Volumes)]),
];
const NAV_FOOTER: [Destination; 2] = [Destination::Help, Destination::Settings];

enum SidebarClick {
    Switcher,
    Go(Destination),
}

fn sidebar_label(destination: Destination) -> (&'static str, Option<&'static str>) {
    match destination {
        Destination::Machines => (
            "Machines",
            Some("Virtual machines on this computer and in the cloud"),
        ),
        Destination::Docker(Kind::Containers) => (
            "Containers",
            Some("Local containers and image-based cloud workloads"),
        ),
        Destination::Docker(Kind::Images) => (
            "Images",
            Some("Local images and image references used in Smol Cloud"),
        ),
        Destination::Docker(Kind::Volumes) => ("Volumes", Some("Persistent data on this computer")),
        Destination::Kubernetes => ("Kubernetes", Some("Clusters, workloads and services")),
        other => (other.label(), None),
    }
}

/// The sidebar fits every row at the minimum window height, so it never scrolls:
/// each row is `NAV_ROW_HEIGHT` with 4 points between rows, and every group
/// heading has 10 points above and below it.
/// `row` says whether a destination's row is selected and enabled.
fn sidebar_panel(
    ui: &mut egui::Ui,
    row: impl Fn(Destination) -> (bool, bool),
) -> Option<SidebarClick> {
    let mut click = None;
    egui::Panel::left("navigation")
        .resizable(false)
        .default_size(design::SIDEBAR_WIDTH)
        .frame(
            egui::Frame::new()
                .fill(design::palette(ui).sidebar)
                .inner_margin(12),
        )
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            design::brand(ui);
            ui.add_space(8.0);
            let shortcut = ui.ctx().format_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND,
                egui::Key::K,
            ));
            if design::switcher_button(ui, &shortcut).clicked() {
                click = Some(SidebarClick::Switcher);
            }
            let mut nav_row = |ui: &mut egui::Ui, destination: Destination| {
                let (selected, enabled) = row(destination);
                let (label, hover) = sidebar_label(destination);
                ui.add_enabled_ui(enabled, |ui| {
                    let mut response = design::nav(ui, selected, destination.icon(), label);
                    if let Some(hover) = hover {
                        response = response.on_hover_text(hover);
                    }
                    if response.clicked() && !selected {
                        click = Some(SidebarClick::Go(destination));
                    }
                });
            };
            for (group, destinations) in NAV_GROUPS {
                ui.add_space(6.0);
                design::nav_group(ui, group);
                ui.add_space(6.0);
                for destination in destinations {
                    nav_row(ui, *destination);
                }
            }
            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                for destination in NAV_FOOTER.into_iter().rev() {
                    nav_row(ui, destination);
                }
                ui.add_space(4.0);
                ui.separator();
            });
        });
    click
}

impl Studio {
    fn shell_focused(&self, ctx: &egui::Context) -> bool {
        self.terminals.focused(ctx)
            || (self.workspace == Workspace::Machines
                && !self.selected_cloud
                && self.tab == Tab::Console
                && self.machine_consoles.focused(ctx))
    }
    fn update_desktop_menu(&self, ctx: &egui::Context) {
        self.desktop_menu.update(
            !self.modal_open() && !self.shell_focused(ctx),
            !self.docker.navigating(),
            !self.modal_open()
                && !self.pending.as_ref().is_some_and(Operation::is_mutation)
                && !self.cloud.mutating()
                && !self.docker.mutating()
                && !self.kubernetes.mutating()
                && !self.installation_mutating(),
        );
        if cfg!(target_os = "macos") {
            self.desktop_menu.workloads(self.workload_menu());
        }
    }

    pub fn new(cc: &eframe::CreationContext<'_>, runtime: Runtime) -> Self {
        let ctx = cc.egui_ctx.clone();
        theme(&ctx);
        let preferences = smol_studio::preferences::Preferences::load().unwrap_or_default();
        if let Some(dark) = preferences.dark_mode {
            ctx.set_theme(if dark {
                egui::ThemePreference::Dark
            } else {
                egui::ThemePreference::Light
            });
        }
        let worker = Worker::new(move || ctx.request_repaint());
        let ctx = cc.egui_ctx.clone();
        let inventory = Inventory::new(move || ctx.request_repaint());
        let ctx = cc.egui_ctx.clone();
        let usage = smol_studio::usage::Usage::new(move || ctx.request_repaint());
        let ctx = cc.egui_ctx.clone();
        let mut activity_monitor =
            smol_studio::resource_monitor::Monitor::new(move || ctx.request_repaint());
        activity_monitor.update_unfocused = preferences.activity_refresh_unfocused;
        if let Some(seconds) = preferences.activity_refresh_seconds {
            activity_monitor.set_refresh_seconds(seconds);
        }
        let runtime_path = runtime.executable.to_string_lossy().into_owned();
        let cloud = crate::cloud_ui::CloudView::new(&cc.egui_ctx, runtime.clone());
        let docker =
            crate::docker_ui::DockerView::with_machine_apps(&cc.egui_ctx, cloud.named_apps());
        let mut app = Self {
            agent_bridge: None,
            agent_error: None,
            machine_agent: None,
            appearance: crate::appearance::Appearance::new(&cc.egui_ctx),
            visibility: crate::visibility::Visibility::new(&cc.egui_ctx),
            desktop_menu: crate::desktop_menu::DesktopMenu::new(&cc.egui_ctx),
            switcher: crate::navigation_ui::Switcher::default(),
            queued_destination: None,
            cloud,
            workspace: Workspace::Home,
            workload_selection: None,
            terminals: crate::terminal_ui::Terminals::default(),
            machine_consoles: Default::default(),
            docker,
            kubernetes: crate::kubernetes_ui::KubernetesView::default(),
            runtime,
            worker,
            inventory,
            networking: Default::default(),
            usage,
            activity_monitor,
            activity_monitor_view: crate::activity_monitor_ui::View::default(),
            machines: Vec::new(),
            selected: None,
            selected_cloud: false,
            selected_row_position: None,
            location: Location::All,
            settings_scroll_to: None,
            state_filter: None,
            query: String::new(),
            tab: Tab::Overview,
            logs: crate::live_logs_ui::LiveLogs::default(),
            files: crate::files_ui::FilesView::default(),
            pending: None,
            schedule: RefreshSchedule::default(),
            last_refresh: None,
            inventory_valid: false,
            error: None,
            refresh_error: false,
            activity: "Connecting to Smol…".into(),
            close_notice: false,
            relaunching: false,
            create: None,
            editing: None,
            settings_request: None,
            force_stop: None,
            queued_force_stop: None,
            delete: None,
            #[cfg(target_os = "linux")]
            installation: crate::installation_ui::View::default(),
            settings_error: None,
            settings_appearance_error: None,
            settings_agent_result: None,
            #[cfg(target_os = "macos")]
            settings_menu_error: None,
            settings_feedback: None,
            settings_scroll_error: false,
            settings_candidate: None,
            settings_picker: crate::file_picker::FilePicker::default(),
            runtime_path,
            command: String::new(),
            output: None,
            live_access: Default::default(),
            console_machine: None,
            console_revision: 0,
            console_snapshot: None,
        };
        if !cfg!(windows) {
            app.docker.start_engine(&app.runtime);
        }
        app.cloud.restore();
        app.refresh_inventory();
        app
    }

    pub fn with_agents(mut self, ctx: &egui::Context) -> Self {
        let ctx = ctx.clone();
        match smol_studio::agents::Bridge::start(move || ctx.request_repaint()) {
            Ok(bridge) => self.agent_bridge = Some(bridge),
            Err(error) => self.agent_error = Some(error),
        }
        self
    }

    fn receive_agents(&mut self, ctx: &egui::Context) {
        while let Some(request) = self
            .agent_bridge
            .as_ref()
            .and_then(|bridge| bridge.requests.try_recv().ok())
        {
            let Some(request) = self.cloud.agent_transfer_control(request) else {
                continue;
            };
            if self.non_cloud_modal_open()
                || self.cloud.agent_modal_blocks(&request.operation)
                || self.pending.is_some()
                || self.kubernetes.mutating()
                || self.kubernetes.agent_active()
                || self.cloud.mutating()
                || self.docker.blocks_agent_requests()
                || self.docker.agent_active()
                || self.machine_agent.is_some()
                || self.settings_candidate.is_some()
            {
                request.complete(Err(
                    "Studio is busy; finish the current operation or dialog, then retry.".into(),
                ));
                continue;
            }
            if matches!(
                request.operation,
                smol_studio::agents::Operation::Kubernetes(_)
            ) {
                self.kubernetes.submit_agent(ctx, &self.runtime, request);
            } else if matches!(
                request.operation,
                smol_studio::agents::Operation::LocalMachine(_)
            ) {
                self.submit_machine_agent(request);
            } else if matches!(request.operation, smol_studio::agents::Operation::Cloud(_)) {
                self.cloud.submit_agent(request);
            } else if matches!(
                request.operation,
                smol_studio::agents::Operation::Transfer(_)
            ) {
                self.cloud.submit_transfer_agent(&self.runtime, request);
            } else {
                self.docker.submit_agent(&self.runtime, request);
            }
        }
    }

    fn submit(&mut self, op: Operation) {
        if self.pending.is_some() {
            return;
        }
        let app_source = match &op {
            Operation::Start(name)
            | Operation::ForceStop { name, .. }
            | Operation::Stop(name)
            | Operation::Delete(name)
            | Operation::Resume(name)
            | Operation::Pause(name) => Some(name.as_str()),
            Operation::UpdateSettings { original, .. } => Some(original.name.as_str()),
            _ => None,
        };
        let app_hold = match app_source
            .map(|name| self.cloud.hold_local_apps(&self.runtime, name))
            .transpose()
        {
            Ok(hold) => hold,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        self.close_notice = false;
        // Capture the previous report before queuing: the worker can begin or
        // finish the next command immediately after submit succeeds.
        let previous_revision = self.worker.console.snapshot_after(0).map(|s| s.revision);
        match self
            .worker
            .submit_with_app_hold(self.runtime.clone(), op.clone(), app_hold)
        {
            Ok(()) => {
                if op.is_mutation() {
                    self.inventory.invalidate();
                }
                if let Operation::ConsoleExec { name, .. } = &op {
                    self.console_machine = Some(name.clone());
                    self.console_revision = previous_revision.unwrap_or(0);
                    self.console_snapshot = None;
                }
                self.pending = Some(op);
            }
            Err(e) => {
                if matches!(op, Operation::Create(_))
                    && let Some(editor) = &mut self.create
                {
                    editor.error = Some(e);
                } else {
                    self.error = Some(e);
                }
            }
        }
    }

    fn receive(&mut self) {
        while let Ok(done) = self.worker.responses.try_recv() {
            self.pending = None;
            self.finish_machine_agent(&done.result);
            if self.pending.is_none()
                && let Some(force) = self.queued_force_stop.take()
            {
                self.submit(force);
                continue;
            }
            if matches!(done.operation, Operation::Refresh)
                && let Some(candidate) = self.settings_candidate.take()
            {
                self.finish_settings_check(candidate, done.result);
                continue;
            }
            match done.result {
                Ok(Payload::LiveFolders { name, folders }) => {
                    self.live_access.receive(&name, folders)
                }
                Ok(Payload::Files { name, listing }) => {
                    self.files.receive(&name, listing);
                }
                Ok(Payload::Settings(settings)) => {
                    if self.settings_request.as_ref() == Some(&settings.name)
                        && self.selected.as_ref() == Some(&settings.name)
                    {
                        self.editing = Some(crate::machine_settings_ui::Editor::new(*settings));
                    }
                    self.settings_request = None;
                }
                // Inventory has its own observer; command responses never replace the list.
                Ok(Payload::Machines(_)) => {}
                // The visible Logs tab owns its reader independently of the operation worker.
                Ok(Payload::Logs { .. }) => {}
                Ok(Payload::Output { name, text }) => {
                    self.output = Some((name, text));
                }
                Ok(Payload::Completed) => {
                    if matches!(
                        done.operation,
                        Operation::Access {
                            action: smol_studio::machine_access::Access::Share(_)
                                | smol_studio::machine_access::Access::Unshare(_),
                            ..
                        }
                    ) {
                        self.live_access.changed();
                    }
                    if let Operation::TransferFile {
                        name,
                        local,
                        upload,
                        ..
                    } = &done.operation
                    {
                        self.files.transferred(name, *upload, local);
                    }
                    if let Operation::SaveFolder { name, local, .. } = &done.operation {
                        self.files.transferred(name, false, local);
                    }
                    if let Operation::UploadFolder { name, local, .. } = &done.operation {
                        self.files.transferred(name, true, local);
                    }
                    if matches!(done.operation, Operation::UpdateSettings { .. }) {
                        self.editing = None;
                    }
                    self.error = None;
                    self.activity = format!(
                        "{} completed in {:.1}s",
                        done.operation.label(),
                        done.elapsed.as_secs_f64()
                    );
                    if let Operation::Create(m) = done.operation {
                        self.create = None;
                        self.selected = Some(m.name);
                        self.selected_cloud = false;
                        self.location = Location::All;
                        self.tab = Tab::Overview;
                        self.logs.reset();
                        self.query.clear();
                        self.state_filter = None;
                    }
                }
                Err(e) => {
                    if done.cancelled
                        && let Operation::TransferFile { name, upload, .. } = &done.operation
                    {
                        self.files.transfer_stopped(name, *upload);
                        self.error = None;
                        self.activity = "Transfer stopped.".into();
                        continue;
                    }
                    if done.cancelled
                        && let Operation::SaveFolder { name, .. } = &done.operation
                    {
                        self.files.transfer_stopped(name, false);
                        self.error = None;
                        self.activity = "Transfer stopped.".into();
                        continue;
                    }
                    if done.cancelled
                        && let Operation::UploadFolder { name, .. } = &done.operation
                    {
                        self.files.transfer_stopped(name, true);
                        self.error = None;
                        self.activity = "Transfer stopped.".into();
                        continue;
                    }
                    let mut shown_in_editor = false;
                    if matches!(done.operation, Operation::Create(_))
                        && let Some(editor) = &mut self.create
                    {
                        editor.error = Some(e.clone());
                        shown_in_editor = true;
                    }
                    if let Operation::ListFiles { name, .. }
                    | Operation::TransferFile { name, .. }
                    | Operation::UploadFolder { name, .. }
                    | Operation::SaveFolder { name, .. } = &done.operation
                    {
                        self.files.failed(name, e.clone());
                        shown_in_editor = true;
                    }
                    if matches!(
                        done.operation,
                        Operation::UpdateSettings { .. } | Operation::ReadSettings(_)
                    ) {
                        self.settings_request = None;
                        if let Some(editor) = &mut self.editing {
                            editor.error = Some(e.clone());
                            shown_in_editor = true;
                        }
                    }
                    if let Operation::ConsoleExec { name, .. } = &done.operation {
                        self.output = Some((name.clone(), format!("Command error: {e}")));
                        shown_in_editor = true;
                    }
                    self.refresh_error = false;
                    self.error = if shown_in_editor { None } else { Some(e) };
                }
            }
        }
    }

    fn confirm_force_stop(&mut self, name: String, pid: Option<u32>) {
        self.force_stop = None;
        let stopping = self.stopping(&name);
        let op = Operation::ForceStop { name, pid };
        if stopping {
            self.queued_force_stop = Some(op);
            self.worker.interrupt_graceful_stop();
        } else {
            self.submit(op);
        }
    }

    fn stopping(&self, name: &str) -> bool {
        matches!(&self.pending, Some(Operation::Stop(n)) if n == name)
    }

    fn local_ready(&self) -> bool {
        self.inventory_valid && self.inventory.current() && self.pending.is_none()
    }

    fn refresh_inventory(&mut self) {
        self.inventory.request();
        self.start_inventory();
    }

    fn start_inventory(&mut self) {
        // After an action, reconciliation may finish while its retry dialog is open.
        if self.pending.is_none()
            && (!self.modal_open() || !self.inventory.current())
            && let Err(error) = self.inventory.start(&self.runtime)
        {
            self.inventory_valid = false;
            self.refresh_error = true;
            self.error = Some(error);
        }
    }

    fn receive_inventory(&mut self) {
        if self.pending.is_some() || (self.modal_open() && self.inventory.current()) {
            return;
        }
        if let Some(result) = self.inventory.poll() {
            self.schedule.completed(Instant::now());
            match result {
                Ok(machines) => {
                    if self.refresh_error {
                        self.error = None;
                        self.refresh_error = false;
                    }
                    self.cloud.reconcile_local_apps(&self.runtime, &machines);
                    self.machines = machines;
                    self.inventory_valid = true;
                    self.last_refresh = Some(Instant::now());
                    if !self
                        .machines
                        .iter()
                        .any(|m| Some(&m.name) == self.selected.as_ref())
                    {
                        self.selected = self.machines.first().map(|m| m.name.clone());
                        self.logs.reset();
                        self.tab = Tab::Overview;
                    }
                    if self.activity == "Connecting to Smol…" {
                        self.activity = "Ready".into();
                    }
                }
                Err(error) => {
                    self.inventory_valid = false;
                    self.cloud.reconcile_local_apps(&self.runtime, &[]);
                    // Keep a user-command failure visible until a successful user action.
                    if self.error.is_none() || self.refresh_error {
                        self.error = Some(error);
                        self.refresh_error = true;
                    }
                }
            }
        }
        self.start_inventory();
    }

    /// Every page, then every machine, container, Compose project and cluster Studio knows.
    fn switcher_items(&self, ctx: &egui::Context) -> Vec<crate::navigation_ui::Item> {
        use crate::desktop_menu::model::{Entry, Target, Verb};
        use crate::navigation_ui::{Choice, Item};
        let docker_busy = self.docker.navigating();
        let mut items: Vec<_> = Item::pages(ctx, docker_busy).collect();
        let menu = self.workload_menu();
        let mut entries: Vec<&Entry> = menu
            .virtual_machines
            .iter()
            .chain(&menu.containers)
            .collect();
        while let Some(entry) = entries.pop() {
            entries.extend(&entry.children);
            let Some(open) = entry.choices.iter().find(|c| c.action.verb == Verb::Open) else {
                continue;
            };
            let (page, kind, icon, enabled) = match open.action.target {
                Target::Local(..) => (Destination::Machines, "Local machine", Icon::Machine, true),
                Target::Cloud { .. } => (Destination::Machines, "Cloud machine", Icon::Cloud, true),
                Target::Container(..) => (
                    Destination::Docker(Kind::Containers),
                    "Container",
                    Icon::Containers,
                    !docker_busy,
                ),
                Target::Project(..) => (
                    Destination::Docker(Kind::Containers),
                    "Compose project",
                    Icon::Project,
                    !docker_busy,
                ),
                _ => continue,
            };
            // Menu titles read "name · location · state".
            let name = entry.title.split(" · ").next().unwrap_or_default();
            let choice = Choice::Workload(page, open.action.clone());
            items.push(Item::object(name, kind, icon, enabled, choice));
        }
        items.extend(self.kubernetes.cluster_names().map(|name| {
            Item::object(
                name,
                "Kubernetes cluster",
                Icon::Kubernetes,
                true,
                Choice::Cluster(name.into()),
            )
        }));
        items
    }

    fn go_to(&mut self, ctx: &egui::Context, choice: crate::navigation_ui::Choice) {
        use crate::navigation_ui::Choice;
        match choice {
            Choice::Page(destination) => self.navigate(destination),
            Choice::Workload(page, action) => {
                if !self.workload_menu_action(ctx, action) {
                    self.navigate(page);
                }
            }
            Choice::Cluster(name) => {
                self.navigate(Destination::Kubernetes);
                self.kubernetes.open_cluster(ctx, &self.runtime, &name);
            }
        }
    }

    fn navigate(&mut self, destination: crate::navigation_ui::Destination) {
        use crate::navigation_ui::Destination;
        match destination {
            Destination::ActivityMonitor => self.workspace = Workspace::ActivityMonitor,
            Destination::Help => self.workspace = Workspace::Help,
            Destination::Home => self.workspace = Workspace::Home,
            Destination::Networking | Destination::Docker(smol_studio::docker::Kind::Networks) => {
                self.workspace = Workspace::Networking
            }
            Destination::Kubernetes => self.workspace = Workspace::Kubernetes,
            Destination::Machines => self.workspace = Workspace::Machines,
            Destination::Account => self.open_settings_section(settings::Section::Account),
            Destination::Settings => self.open_settings(),
            Destination::Docker(
                kind @ (smol_studio::docker::Kind::Containers | smol_studio::docker::Kind::Images),
            ) if matches!(self.workspace, Workspace::WorkloadInventory(_, _)) => {
                if let Workspace::WorkloadInventory(_, location) = self.workspace {
                    self.set_workload_location(kind, location);
                }
            }
            Destination::Docker(kind) if self.docker.can_navigate() => {
                if self.workspace != Workspace::Containers || self.docker.destination() != kind {
                    self.workspace = Workspace::Containers;
                    self.docker.navigate(&self.runtime, kind);
                }
            }
            Destination::Docker(_) if self.docker.loading_quietly() => {
                self.queued_destination = Some(destination);
            }
            Destination::Docker(_) => {}
        }
    }

    fn modal_open(&self) -> bool {
        self.non_cloud_modal_open() || self.cloud.modal_open()
    }

    fn non_cloud_modal_open(&self) -> bool {
        self.files.modal_open()
            || (self.workspace == Workspace::Kubernetes && self.kubernetes.modal_open())
            || self.create.is_some()
            || self.editing.is_some()
            || self.force_stop.is_some()
            || self.delete.is_some()
            || self.settings_picker.is_open()
            || self.installation_mutating()
            // A background Docker operation can finish with a retry dialog.
            // Its hidden form must not disable another workspace.
            || (self.workspace == Workspace::Containers && self.docker.modal_open())
    }

    fn nav_selected(&self, destination: Destination) -> bool {
        match destination {
            Destination::Home => self.workspace == Workspace::Home,
            Destination::ActivityMonitor => self.workspace == Workspace::ActivityMonitor,
            Destination::Networking => self.workspace == Workspace::Networking,
            Destination::Machines => self.workspace == Workspace::Machines,
            Destination::Kubernetes => self.workspace == Workspace::Kubernetes,
            Destination::Help => self.workspace == Workspace::Help,
            Destination::Settings => self.workspace == Workspace::Settings,
            Destination::Account => false,
            Destination::Docker(kind) => {
                matches!(self.workspace, Workspace::WorkloadInventory(active, _) if active == kind)
                    || (self.workspace == Workspace::Containers
                        && self.docker.destination() == kind)
            }
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let click = sidebar_panel(ui, |destination| {
            (
                self.nav_selected(destination),
                !matches!(destination, Destination::Docker(_))
                    || self.docker.can_navigate()
                    || self.docker.loading_quietly(),
            )
        });
        match click {
            Some(SidebarClick::Switcher) => self.switcher.open(),
            Some(SidebarClick::Go(destination)) => self.navigate(destination),
            None => {}
        }
    }

    fn open_machine_console(&mut self, ctx: &egui::Context, name: &str) {
        self.tab = Tab::Console;
        self.logs.set_visible(false);
        if let Err(error) = self.machine_consoles.open_inline(ctx, &self.runtime, name) {
            self.error = Some(error);
        }
    }

    fn machine_actions(&mut self, ui: &mut egui::Ui, m: &Machine, enabled: bool) {
        ui.horizontal_wrapped(|ui| {
            if m.state == "paused" {
                if ui
                    .add_enabled(enabled, design::primary(ui, "Resume"))
                    .clicked()
                {
                    self.submit(Operation::Resume(m.name.clone()));
                }
            } else if ui
                .add_enabled(enabled && m.can_start(), design::primary(ui, "Start"))
                .clicked()
            {
                self.submit(Operation::Start(m.name.clone()));
            }
            if ui
                .add_enabled(enabled && m.state == "running", egui::Button::new("Pause"))
                .on_hover_text("Save execution to disk so you can resume later.")
                .clicked()
            {
                self.submit(Operation::Pause(m.name.clone()));
            }
            if ui
                .add_enabled(enabled && m.can_stop(), egui::Button::new("Stop"))
                .on_hover_text("Shut down the machine. Its disk is kept for the next start.")
                .clicked()
            {
                self.submit(Operation::Stop(m.name.clone()));
            }
            if m.can_stop()
                && m.pid.is_some_and(|p| p > 1)
                && ui
                    .add_enabled(
                        enabled || self.stopping(&m.name),
                        egui::Button::new("Force stop"),
                    )
                    .clicked()
            {
                self.force_stop = Some((m.name.clone(), m.pid));
            }
            if m.state == "running"
                && ui
                    .add_enabled(enabled, egui::Button::new("Open terminal"))
                    .clicked()
            {
                self.open_machine_console(ui.ctx(), &m.name);
            }
            if m.can_offer_cloud_move()
                && ui
                    .add_enabled(
                        enabled && self.cloud.can_prepare_move(),
                        egui::Button::new("Move to cloud"),
                    )
                    .on_hover_text(
                        "Free resources on this computer by moving this environment to Smol Cloud.",
                    )
                    .clicked()
            {
                self.cloud
                    .prepare_move(self.runtime.clone(), m.name.clone());
            }
            ui.add_enabled_ui(enabled, |ui| {
                ui.menu_button("More", |ui| {
                    if ui.button("Copy machine name").clicked() {
                        ui.ctx().copy_text(m.name.clone());
                        ui.close();
                    }
                    if m.can_delete() {
                        ui.separator();
                        if ui
                            .button(RichText::new("Delete machine").color(design::palette(ui).red))
                            .clicked()
                        {
                            self.delete = Some(m.name.clone());
                            ui.close();
                        }
                    }
                });
            });
        });
    }

    fn details(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        let Some(m) = self
            .machines
            .iter()
            .find(|m| Some(&m.name) == self.selected.as_ref())
            .cloned()
        else {
            return;
        };
        let enabled = self.local_ready();
        self.live_access.select(&self.runtime, &m);
        design::workload_heading(
            ui,
            Icon::Machine,
            &m.name,
            &format!("Local VM · {}", m.workspace_label()),
            &m.state,
            None,
        );
        ui.add_space(10.0);
        self.machine_actions(ui, &m, enabled);
        if m.state == "frozen" {
            ui.label("This machine is a branch source for its children.");
        }
        if let Some(reason) = &m.state_reason {
            ui.add_space(8.0);
            design::notice(ui, reason);
        }
        ui.add_space(16.0);
        ui.horizontal_wrapped(|ui| {
            for (tab, label) in [
                (Tab::Overview, "Overview"),
                (Tab::Usage, "Usage"),
                (Tab::Files, "Files"),
                (Tab::Logs, "Logs"),
                (Tab::Console, "Console"),
            ] {
                if design::tab(ui, self.tab == tab, label).clicked() {
                    self.tab = tab;
                    self.logs.set_visible(tab == Tab::Logs);
                }
            }
        });
        ui.separator();
        ui.add_space(16.0);
        match self.tab {
            Tab::Usage => {
                let edge = design::reach_panel_edge(ui, design::PAGE_MARGIN);
                egui::ScrollArea::vertical()
                    .id_salt(("machine-detail", &m.name, self.tab))
                    .auto_shrink([false, false])
                    .content_margin(edge)
                    .show(ui, |ui| crate::usage_ui::show(ui, &self.usage, &m));
            }
            Tab::Files => {
                if let Some(action) = self.files.show(ui, frame, &self.runtime, &m, enabled) {
                    self.submit(action);
                }
            }
            Tab::Console => {
                if self
                    .machine_consoles
                    .inline_contents(ui, &self.runtime, &m.name)
                {
                    return;
                }
                design::card(ui.ctx()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(design::heading("Run a command", 14.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add_enabled(
                                    enabled
                                        && m.state == "running"
                                        && self.live_access.command_ready()
                                        && !self.command.trim().is_empty(),
                                    design::primary(ui, "Run"),
                                )
                                .clicked()
                            {
                                self.output = None;
                                self.console_snapshot = None;
                                self.console_machine = None;
                                let op = self
                                    .live_access
                                    .command(m.name.clone(), self.command.clone());
                                self.submit(op);
                            }
                        });
                    });
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical()
                        .id_salt(("console-command", &m.name))
                        .max_height(96.0)
                        .min_scrolled_height(40.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut self.command)
                                    .desired_rows(2)
                                    .desired_width(f32::INFINITY)
                                    .font(egui::TextStyle::Monospace)
                                    .hint_text("uname -a"),
                            );
                        });
                    self.live_access.command_secret(ui);
                    ui.label(
                        RichText::new(if m.state == "running" {
                            "Shell command · 60 second limit"
                        } else {
                            "Start this machine to run commands."
                        })
                        .size(11.5)
                        .color(design::palette(ui).muted),
                    );
                });
                ui.add_space(16.0);
                let snapshot = self
                    .console_snapshot
                    .as_ref()
                    .filter(|_| self.console_machine.as_deref() == Some(&m.name));
                let finished = self.output.as_ref().filter(|(name, _)| name == &m.name);
                let text = finished
                    .map(|(_, text)| text.as_str())
                    .or_else(|| snapshot.map(|s| s.text.as_str()));
                ui.horizontal(|ui| {
                    ui.label(design::heading("Output", 14.0));
                    if let Some(snapshot) = snapshot {
                        use smol_studio::command_progress::Status;
                        let (label, color) = match snapshot.status {
                            Status::Running => ("Running", design::palette(ui).muted),
                            Status::Succeeded => ("Completed", design::palette(ui).green),
                            Status::Failed => ("Failed", design::palette(ui).red),
                        };
                        ui.label(RichText::new(label).size(11.5).color(color));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(text) = text.filter(|t| !t.is_empty())
                            && design::small_button(ui, "Copy output").clicked()
                        {
                            ui.ctx().copy_text(text.to_owned());
                        }
                    });
                });
                if snapshot.is_some_and(|s| s.discarded) {
                    ui.label(
                        RichText::new("Recent output · older output discarded")
                            .size(11.0)
                            .color(design::palette(ui).muted),
                    );
                }
                ui.add_space(8.0);
                if let Some(text) = text.filter(|t| !t.is_empty()) {
                    let lines: Vec<_> = text.lines().collect();
                    let row_height =
                        ui.fonts_mut(|fonts| fonts.row_height(&egui::FontId::monospace(11.5)));
                    egui::ScrollArea::both()
                        .id_salt(("console", &m.name, snapshot.map(|s| s.id)))
                        .auto_shrink([false, false])
                        .stick_to_bottom(true)
                        .show_rows(ui, row_height, lines.len(), |ui, range| {
                            for index in range {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(lines[index]).monospace().size(11.5),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Extend)
                                    .selectable(true),
                                );
                            }
                        });
                } else {
                    ui.label(RichText::new(if matches!(&self.pending, Some(Operation::ConsoleExec { name, .. }) if name == &m.name) { "Waiting for command output…" } else { "Command output will appear here." }).size(12.0).color(design::palette(ui).muted));
                }
            }

            Tab::Overview => {
                let edge = design::reach_panel_edge(ui, design::PAGE_MARGIN);
                egui::ScrollArea::vertical()
                    .id_salt(("machine-detail", &m.name, self.tab))
                    .auto_shrink([false, false])
                    .content_margin(edge)
                    .show(ui, |ui| self.machine_overview(ui, frame, &m, enabled));
            }

            Tab::Logs => {
                self.logs.show_machine(ui, &self.runtime, &m.name, enabled);
            }
        }
    }

    fn machine_overview(
        &mut self,
        ui: &mut egui::Ui,
        frame: &eframe::Frame,
        m: &Machine,
        enabled: bool,
    ) {
        self.cloud
            .local_app_access(ui, &self.runtime, m, enabled, self.docker.app_addresses());
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            ui.label(design::heading("Resources", 14.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        enabled && matches!(m.state.as_str(), "created" | "stopped"),
                        egui::Button::new("Edit settings"),
                    )
                    .on_disabled_hover_text(
                        "Stop this machine to change resources, saved folders and published ports.",
                    )
                    .clicked()
                {
                    self.settings_request = Some(m.name.clone());
                    self.submit(Operation::ReadSettings(m.name.clone()));
                }
            });
        });
        ui.add_space(8.0);
        design::card(ui.ctx()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let memory = design::memory(m.memory_mib);
            let (memory_value, memory_unit) = memory.split_once(' ').unwrap_or((&memory, ""));
            let cpu = m.cpus.to_string();
            let storage = m
                .storage_gb
                .map(|v| v.to_string())
                .unwrap_or_else(|| "—".into());
            let overlay = m
                .overlay_gb
                .map(|v| v.to_string())
                .unwrap_or_else(|| "—".into());
            let metrics = [
                (
                    "CPU limit",
                    cpu.as_str(),
                    if m.cpus == 1 { "core" } else { "cores" },
                ),
                ("Memory limit", memory_value, memory_unit),
                (
                    "Storage disk",
                    storage.as_str(),
                    if m.storage_gb.is_some() { "GiB" } else { "" },
                ),
                (
                    "Overlay disk",
                    overlay.as_str(),
                    if m.overlay_gb.is_some() { "GiB" } else { "" },
                ),
            ];
            let column_count = if ui.available_width() >= 420.0 { 4 } else { 2 };
            for (index, row) in metrics.chunks(column_count).enumerate() {
                if index > 0 {
                    ui.add_space(12.0);
                }
                let colors = design::palette(ui);
                ui.columns(column_count, |columns| {
                    for (column, (label, value, unit)) in columns.iter_mut().zip(row) {
                        design::metric(column, label, value, unit);
                        if *value == "—" {
                            column.label(
                                RichText::new("Not reported").size(11.0).color(colors.muted),
                            );
                        }
                    }
                });
            }
        });
        ui.add_space(16.0);
        ui.label(design::heading("Connections", 14.0));
        ui.add_space(8.0);
        design::card(ui.ctx()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            design::property(
                ui,
                "Outbound network",
                match m.network {
                    Some(true) => "Enabled",
                    Some(false) => "Disabled",
                    None => "Not reported",
                },
            );
            if let Some(values) = &m.allowed_hosts
                && !values.is_empty()
            {
                design::property(ui, "Allowed hosts", &values.join(", "));
            }
            if let Some(values) = &m.allowed_cidrs
                && !values.is_empty()
            {
                design::property(ui, "Allowed IP ranges", &values.join(", "));
            }
            if let Some(exceptions) = &m.block_private {
                design::property(ui, "Private networks", "Blocked");
                if !exceptions.is_empty() {
                    design::property(ui, "Private network exceptions", &exceptions.join(", "));
                }
            }
            ui.add_space(8.0);
            ui.separator();
            ui.label(
                RichText::new("Saved folders")
                    .size(12.0)
                    .color(design::palette(ui).muted),
            );
            if !cfg!(windows)
                && ui
                    .add_enabled(
                        enabled
                            && !self.docker.navigating()
                            && matches!(m.state.as_str(), "created" | "stopped"),
                        egui::Button::new("Attach volume"),
                    )
                    .on_disabled_hover_text("Stop this machine to attach a persistent volume.")
                    .clicked()
            {
                self.docker.choose_machine_volume(&self.runtime, &m.name);
                self.workspace = Workspace::Containers;
            }
            match &m.shared_folders {
                Some(folders) if !folders.is_empty() => {
                    for folder in folders {
                        ui.add_space(8.0);
                        for (label, path) in [("Guest", &folder.guest), ("Host", &folder.host)] {
                            ui.horizontal(|ui| {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if design::small_button(
                                            ui,
                                            format!("Copy {}", label.to_lowercase()),
                                        )
                                        .clicked()
                                        {
                                            ui.ctx().copy_text(path.clone());
                                        }
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(label)
                                                        .size(11.0)
                                                        .color(design::palette(ui).muted),
                                                );
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(path).monospace().size(12.0),
                                                    )
                                                    .truncate(),
                                                )
                                                .on_hover_text(path);
                                            },
                                        );
                                    },
                                );
                            });
                        }
                        ui.label(
                            RichText::new(match folder.mode.as_str() {
                                "ro" => "Read only",
                                "rw" => "Read and write",
                                "staged" => "Staged copy",
                                mode => mode,
                            })
                            .size(11.5)
                            .color(design::palette(ui).muted),
                        );
                    }
                }
                _ => {
                    ui.label(
                        RichText::new(if m.mounts == 0 {
                            "No saved folders".into()
                        } else {
                            format!("{} folders · details not reported", m.mounts)
                        })
                        .size(12.0)
                        .color(design::palette(ui).muted),
                    );
                }
            }
            if m.state == "running" {
                ui.separator();
                if let Some(action) = self.live_access.connections(ui, frame, &m.name, enabled) {
                    self.submit(action);
                }
            }
        });
        ui.add_space(16.0);
        ui.collapsing("Command line & process", |ui| {
            design::property(ui, "Workload type", "Virtual machine");
            if let Some(owner) = m.owner_label() {
                design::property(ui, "Created by", owner);
            }
            ui.label(RichText::new(m.image_label()).monospace().size(11.0))
                .on_hover_text("Machine image or local image source");
            if let Some(parent) = &m.parent_machine {
                design::property(ui, "Branched from", parent);
            }
            if let Some(pid) = m.pid {
                design::property(ui, "Process ID", &pid.to_string());
            }
            let command = format!("smol _engine machine exec --name {} -it -- /bin/sh", m.name);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if design::small_button(ui, "Copy").clicked() {
                        ui.ctx().copy_text(command.clone());
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&command)
                                    .monospace()
                                    .size(11.0)
                                    .color(design::palette(ui).muted),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&command);
                    });
                });
            });
        });
    }

    fn dialogs(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let interruption = self.worker.transfer_cancellation();
        if let Some(action) =
            self.files
                .dialog(ctx, self.pending.is_some(), interruption.as_deref())
        {
            self.submit(action);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape))
            && !self.files.modal_open()
            && !self.settings_picker.is_open()
            && self.settings_candidate.is_none()
            && !self.installation_mutating()
            && !self.editing.as_ref().is_some_and(|e| e.picking())
            && !self.create.as_ref().is_some_and(|e| e.picking())
            && !self.pending.as_ref().is_some_and(Operation::is_mutation)
        {
            self.editing = None;
            self.settings_request = None;
            self.create = None;
            self.force_stop = None;
            self.delete = None;
            return;
        }
        if let Some(mut editor) = self.editing.take() {
            let (close, action) = editor.show(ctx, frame, self.pending.is_some());
            if !close {
                self.editing = Some(editor);
            }
            if let Some(action) = action {
                if let Operation::ReadSettings(name) = &action {
                    self.settings_request = Some(name.clone());
                }
                self.submit(action);
            }
        }
        if let Some(mut editor) = self.create.take() {
            let (close, action) = editor.show(
                ctx,
                frame,
                &self.machines,
                self.pending.as_ref(),
                self.inventory_valid && self.inventory.current(),
            );
            if !close {
                self.create = Some(editor);
            }
            if let Some(action) = action {
                self.submit(action);
            }
        }
        if let Some((name, pid)) = self.force_stop.clone() {
            let mut open = true;
            egui::Window::new("Force stop machine?")
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .collapsible(false)
                .resizable(false)
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Power off {name} without syncing its filesystems? Pending writes and unsynced folder changes may be lost."
                    ));
                    let stopping = self.stopping(&name);
                    let allowed = stopping
                        || (self.local_ready()
                            && self
                                .machines
                                .iter()
                                .any(|m| m.name == name && m.pid == pid && m.can_stop()));
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                allowed,
                                egui::Button::new(
                                    RichText::new("Force stop")
                                        .color(design::on_fill(design::palette(ui).red)),
                                )
                                .fill(design::palette(ui).red),
                            )
                            .clicked()
                        {
                            self.confirm_force_stop(name, pid);
                        }
                        if ui.button("Cancel").clicked() {
                            self.force_stop = None;
                        }
                    });
                });
            if !open {
                self.force_stop = None;
            }
        }
        if let Some(name) = self.delete.clone() {
            let mut open = true;
            egui::Window::new("Delete machine?").anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).collapsible(false).resizable(false).default_width(420.0).open(&mut open).show(ctx, |ui| {
                ui.label(format!("Delete “{name}” and its machine disks?"));
                ui.label("Data stored inside this machine will be permanently removed. Shared host folders remain on your computer.");
                ui.add_space(16.0);
                let allowed = self.local_ready() && self.machines.iter().any(|m| m.name == name && m.can_delete());
                ui.horizontal(|ui| {
                    if ui.add_enabled(allowed, egui::Button::new(RichText::new("Delete machine").color(design::on_fill(design::palette(ui).danger_fill))).fill(design::palette(ui).danger_fill)).clicked() {
                        self.submit(Operation::Delete(name)); self.delete = None;
                    }
                    if ui.button("Cancel").clicked() { self.delete = None; }
                });
            });
            if !open {
                self.delete = None;
            }
        }
    }
}

impl eframe::App for Studio {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.visibility.input(raw);
        self.appearance.input(raw);
        if self.desktop_menu.input(raw) {
            if self.pending.as_ref().is_some_and(Operation::is_mutation)
                || self.cloud.mutating()
                || self.docker.mutating()
                || self.kubernetes.mutating()
                || self.modal_open()
            {
                self.close_notice = true;
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.relaunching {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        // AppKit hiding and window occlusion do not necessarily minimize the
        // viewport. Stop view-only observers whenever the window is not shown.
        let visible = ctx.input(|i| i.viewport().visible() != Some(false));
        self.terminals.update_visibility(visible);
        let visible_console = visible
            && self.workspace == Workspace::Machines
            && !self.selected_cloud
            && self.tab == Tab::Console;
        self.machine_consoles.inline_visibility(
            &self.runtime,
            self.selected.as_deref().filter(|_| visible_console),
        );
        self.receive();
        if let Some(snapshot) = self.worker.console.snapshot_after(self.console_revision) {
            self.console_revision = snapshot.revision;
            self.console_snapshot = Some(snapshot);
        }
        self.receive_inventory();
        self.logs.set_visible(
            self.workspace == Workspace::Machines
                && !self.selected_cloud
                && self.tab == Tab::Logs
                && self.inventory_valid
                && visible,
        );
        self.docker.logic(&self.runtime);
        if self.docker.can_navigate()
            && let Some(destination) = self.queued_destination.take()
        {
            self.navigate(destination);
        }
        self.receive_agents(ctx);
        self.receive_workload_menu(ctx);
        self.kubernetes.logic(
            ctx,
            &self.runtime,
            self.workspace == Workspace::Kubernetes && !self.switcher.open && visible,
        );
        if self.kubernetes.take_context_failure() {
            self.workspace = Workspace::Kubernetes;
            crate::desktop_menu::reveal(ctx);
        }
        let docker_visible = self.workspace == Workspace::Containers && visible;
        self.docker.logs_visibility(docker_visible);
        self.docker
            .sample_usage(ctx, &self.runtime, docker_visible, self.switcher.open);
        let watching_local = docker_visible
            || (visible
                && matches!(
                    self.workspace,
                    Workspace::WorkloadInventory(_, Location::All)
                ));
        self.docker
            .watch(ctx, &self.runtime, watching_local, self.switcher.open);
        if ctx.input(|i| i.viewport().close_requested())
            && (self.pending.as_ref().is_some_and(Operation::is_mutation)
                || self.cloud.mutating()
                || self.docker.mutating()
                || self.kubernetes.mutating()
                || self.installation_mutating())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_notice = true;
        }
        if self.docker.app_restart_requested()
            && !self.pending.as_ref().is_some_and(Operation::is_mutation)
            && !self.cloud.mutating()
            && !self.docker.mutating()
            && !self.kubernetes.mutating()
            && !self.installation_mutating()
        {
            let result = std::env::current_exe().and_then(|exe| {
                std::process::Command::new(exe)
                    .arg("--relaunch")
                    .arg("--cli")
                    .arg(&self.runtime.executable)
                    .spawn()
            });
            match result {
                Ok(_) => {
                    self.docker.app_restart_acknowledged();
                    self.relaunching = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Err(error) => self
                    .docker
                    .app_restart_failed(format!("Studio could not restart: {error}")),
            }
        }
        let active = visible && ctx.input(|i| i.viewport().focused == Some(true));
        let machine = self
            .machines
            .iter()
            .find(|m| self.selected.as_ref() == Some(&m.name));
        let usage_target = machine.map(|m| smol_studio::usage::Target {
            runtime: self.runtime.clone(),
            name: m.name.clone(),
            pid: m.pid,
        });
        let usage_active = active
            && self.workspace == Workspace::Machines
            && !self.selected_cloud
            && self.tab == Tab::Usage
            && machine.is_some_and(|m| m.state == "running")
            && self.local_ready()
            && !self.modal_open();
        let now = Instant::now();
        use smol_studio::resource_monitor::Sampling;
        let sampling = if !visible || self.workspace != Workspace::ActivityMonitor {
            Sampling::Background
        } else if (active || self.activity_monitor.update_unfocused) && !self.modal_open() {
            Sampling::Visible
        } else {
            Sampling::Paused
        };
        self.activity_monitor.update(&self.runtime, sampling, now);
        if let Some(after) = self.activity_monitor.repaint_after(now) {
            ctx.request_repaint_after(after);
        }
        self.usage.update(usage_target, usage_active, now);
        if let Some(after) = self.usage.repaint_after(now) {
            ctx.request_repaint_after(after);
        }

        self.cloud.logic(
            ctx,
            active
                && matches!(
                    self.workspace,
                    Workspace::Machines | Workspace::Settings | Workspace::WorkloadInventory(_, _)
                ),
        );
        self.receive_menu_app_failure(ctx);
        if self.cloud.take_local_change() {
            self.inventory.invalidate();
            self.start_inventory();
        }
        // A visible machine list must notice exits initiated outside Studio,
        // even when the user is working in another window.
        let ports_visible = visible && self.workspace == Workspace::Networking;
        self.networking.update(ctx, &self.runtime, ports_visible);
        let inventory_visible =
            visible && matches!(self.workspace, Workspace::Machines | Workspace::Networking);
        if self.schedule.due(
            Instant::now(),
            inventory_visible,
            self.pending.is_some()
                || self.inventory.busy()
                || self.files.modal_open()
                || self.switcher.open
                || self.create.is_some()
                || self.editing.is_some()
                || self.force_stop.is_some()
                || self.delete.is_some(),
        ) {
            self.refresh_inventory();
        }
        if inventory_visible {
            ctx.request_repaint_after(REFRESH_INTERVAL);
        }
        // Native menus must track completed work even while the window is hidden.
        self.update_desktop_menu(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.relaunching {
            ui.spinner();
            ui.label("Restarting Studio…");
            return;
        }
        let ctx = ui.ctx().clone();
        crate::search_ui::begin(&ctx);
        if !self.modal_open()
            && !self.shell_focused(&ctx)
            && !egui::Popup::is_any_open(&ctx)
            && let Some(destination) = self.switcher.shortcuts(&ctx)
        {
            self.navigate(destination);
        }
        let switching = self.switcher.open;
        if switching {
            let items = self.switcher_items(&ctx);
            if let Some(choice) = self.switcher.show(&ctx, &items, self.docker.navigating()) {
                self.go_to(&ctx, choice);
            }
        }
        if let Some((id, name)) = self.docker.take_terminal_request()
            && let Err(error) = self.terminals.open_container(&ctx, id, name)
        {
            self.terminals.show_error(error);
        }
        self.terminals.ui(&ctx, !self.modal_open() && !switching);
        if self.modal_open() || switching {
            design::disable_dialog_background(ui);
        }
        egui::Panel::bottom("status")
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).surface)
                    .inner_margin(Margin::symmetric(16, 1)),
            )
            .show(ui, |ui| {
                // Room for the compact Terminals button without the bar changing height.
                ui.spacing_mut().interact_size.y = design::SMALL_BUTTON_HEIGHT;
                ui.horizontal(|ui| {
                    self.terminals.status_button(ui);
                    let label = if self.close_notice {
                        if self.pending.as_ref().is_some_and(Operation::is_mutation)
                            || self.cloud.mutating()
                            || self.docker.mutating()
                            || self.kubernetes.mutating()
                        {
                            "Quit cancelled: an operation is still running.".to_owned()
                        } else if self.modal_open() {
                            "Quit cancelled: close the open dialog first.".to_owned()
                        } else {
                            "You can now close Studio.".to_owned()
                        }
                    } else if self.docker.agent_progress_active() {
                        format!("Agent · {}", self.docker.status())
                    } else if self.cloud.agent_progress_active() {
                        "Agent · Managing machines and transfers".into()
                    } else if self.kubernetes.agent_progress_active() {
                        format!("Agent · {}", self.kubernetes.status())
                    } else if self
                        .machine_agent
                        .as_ref()
                        .is_some_and(agents::Pending::reports_progress)
                    {
                        format!(
                            "Agent · {}",
                            self.pending
                                .as_ref()
                                .map(Operation::label)
                                .unwrap_or_else(|| "Managing local machine".into())
                        )
                    } else {
                        match self.workspace {
                            Workspace::Networking => "Networking".to_owned(),
                            Workspace::Settings => "Settings".to_owned(),
                            Workspace::Help => "Help".to_owned(),
                            Workspace::Home => "Your workspace".to_owned(),
                            Workspace::ActivityMonitor => {
                                crate::desktop_menu::model::ACTIVITY_MONITOR_TITLE.to_owned()
                            }
                            Workspace::WorkloadInventory(kind, _) => kind.label().to_owned(),
                            Workspace::Kubernetes => self.kubernetes.status().to_owned(),
                            Workspace::Containers => self.docker.status().to_owned(),
                            Workspace::Machines => self
                                .pending
                                .as_ref()
                                .filter(|operation| operation.is_mutation())
                                .map(Operation::label)
                                .unwrap_or_else(|| self.activity.clone()),
                        }
                    };
                    if self.docker.agent_progress_active()
                        || self.kubernetes.agent_progress_active()
                        || self.cloud.agent_progress_active()
                        || self
                            .machine_agent
                            .as_ref()
                            .is_some_and(agents::Pending::reports_progress)
                        || (self.workspace == Workspace::Machines
                            && self.pending.as_ref().is_some_and(Operation::is_mutation))
                    {
                        ui.spinner();
                    }
                    ui.label(
                        RichText::new(label)
                            .size(11.0)
                            .color(design::palette(ui).muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if matches!(
                            self.workspace,
                            Workspace::WorkloadInventory(_, Location::Cloud)
                        ) {
                            ui.label(
                                RichText::new("Smol Cloud")
                                    .size(10.0)
                                    .color(design::palette(ui).muted),
                            );
                            return;
                        }
                        ui.label(
                            RichText::new(if self.inventory_valid {
                                "Local engine connected"
                            } else {
                                "Local engine unavailable"
                            })
                            .size(10.0)
                            .color(design::palette(ui).muted),
                        )
                        .on_hover_text("Machines keep running when you close Studio.");
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(5.0), egui::Sense::hover());
                        ui.painter().circle_filled(
                            r.center(),
                            2.5,
                            if self.inventory_valid {
                                design::palette(ui).green
                            } else {
                                design::palette(ui).muted
                            },
                        );
                    });
                });
            });
        self.sidebar(ui);
        if self.workspace == Workspace::Networking {
            self.networking_header(ui);
        }
        match self.workspace {
            Workspace::ActivityMonitor => self
                .activity_monitor_view
                .show(ui, &mut self.activity_monitor),
            Workspace::Networking => {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(design::palette(ui).base)
                            .inner_margin(design::PAGE_MARGIN),
                    )
                    .show(ui, |ui| self.networking_overview(ui));
            }
            Workspace::Settings => self.settings_page(ui, frame),
            Workspace::Help => self.help_page(ui),
            Workspace::Home => self.start_page(ui, frame),
            Workspace::WorkloadInventory(kind, location) => {
                self.workload_inventory(ui, kind, location)
            }
            Workspace::Containers => {
                self.docker.ui(ui, &self.runtime, frame);
                if let Some(location) = self.docker.requested_location.take() {
                    self.set_workload_location(self.docker.destination(), location);
                }
            }
            Workspace::Kubernetes => {
                if self.kubernetes.ui(ui, &self.runtime, frame) {
                    self.open_settings_section(settings::Section::Runtime);
                }
            }
            Workspace::Machines => {
                design::page_header(ui, |ui| self.header(ui));
                design::inventory_panel(ui, |ui| {
                    design::location_filter(
                        ui,
                        &mut self.query,
                        "Search machines…",
                        &mut self.location,
                    );
                    self.machine_list(ui);
                });
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(design::palette(ui).base)
                            .inner_margin(design::PAGE_MARGIN),
                    )
                    .show(ui, |ui| {
                        if self.selected_cloud && self.cloud.selected().is_some() {
                            self.cloud
                                .details(ui, &self.runtime, self.docker.app_addresses());
                        } else if self.selected.is_some() && !self.selected_cloud {
                            self.details(ui, frame);
                        } else if !self.machines.is_empty() || !self.cloud.inventory().is_empty() {
                            ui.add_space(100.0);
                            ui.vertical_centered(|ui| {
                                design::empty_state(
                                    ui,
                                    Icon::Machine,
                                    "No matching machines",
                                    "Try a different name or clear your filters.",
                                );
                                ui.add_space(16.0);
                                if ui.button("Clear filters").clicked() {
                                    self.query.clear();
                                    self.state_filter = None;
                                    self.location = Location::All;
                                }
                            });
                        } else {
                            ui.add_space(100.0);
                            ui.vertical_centered(|ui| {
                                design::empty_state(
                                    ui,
                                    Icon::Machine,
                                    "Your workspace starts here",
                                    "Create a virtual machine, open a terminal, and get to work.",
                                );
                                ui.add_space(20.0);
                                if ui
                                    .add_enabled(
                                        self.local_ready(),
                                        design::primary(ui, "+  New machine"),
                                    )
                                    .clicked()
                                {
                                    self.create = Some(crate::new_machine_ui::Editor::default());
                                }
                            });
                        }
                    });
            }
        }
        self.dialogs(&ctx, frame);
        self.cloud.dialogs(&ctx);
        crate::search_ui::finish(
            &ctx,
            !self.modal_open() && !self.shell_focused(&ctx) && !egui::Popup::is_any_open(&ctx),
        );
        self.update_desktop_menu(&ctx);
    }
}
