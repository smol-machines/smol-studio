mod agents;
mod build_history;
mod build_image;
mod connection;
mod container_list;
mod diagnostics;
mod image_archive;
mod image_tag;
mod migration;
mod project_form;
mod registry_signins;
mod rename_container;
mod resources;
pub(crate) use resources::{network_members, network_overview};
mod run_container;
mod usage;
mod workload_menu;

use crate::design;
use eframe::egui::{self, RichText};
use serde_json::Value;
use smol_studio::{
    docker::{Action, DockerWorker, Kind, Output, ProjectAction},
    runtime::Runtime,
};
use std::time::Duration;

#[derive(Clone, Copy)]
enum PickMode {
    Folder,
    New,
    Replace,
    Append,
    Environment,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum ContainerTab {
    #[default]
    Overview,
    Logs,
    Files,
    Mounts,
    Terminal,
}

/// How long a read-only load may run before the page shows that it is busy.
const QUIET_LOAD: Duration = Duration::from_millis(400);

pub struct DockerView {
    agent: Option<agents::Pending>,
    worker: DockerWorker,
    local_apps: crate::local_apps_ui::View,
    progress: crate::command_progress_ui::ProgressView,
    connection: Option<smol_studio::docker_connection::Connection>,
    connection_open: bool,
    migration: Option<migration::Form>,
    migration_after_prepare: bool,
    registry_signins: Option<registry_signins::Form>,
    connection_error: Option<String>,
    terminal_tools_notice: Option<String>,
    refresh_after_check: bool,
    events: smol_studio::event_watch::EventWatch,
    kind: Kind,
    rows: Vec<Value>,
    menu_rows: Vec<Value>,
    menu_projects: Vec<smol_studio::compose::Project>,
    menu_refresh_requested: bool,
    menu_failed: bool,
    menu_runtime: Option<Runtime>,
    menu_endpoint: Option<String>,
    menu_valid: bool,
    storage_selected: Option<String>,
    storage: Option<smol_studio::storage::Details>,
    attach_to_machine: Option<String>,
    attach_volume: Option<smol_studio::machine_volumes::Attachment>,
    volume_folder_error: Option<String>,
    network: Option<smol_studio::network::Details>,
    resource_tab: resources::Tab,
    new_resource: Option<Kind>,
    tag_image: Option<image_tag::Form>,
    build_image: Option<build_image::Form>,
    build_history: Option<build_history::View>,
    built_tag: Option<String>,
    archive_image: Option<image_archive::Form>,
    run_container: Option<run_container::Form>,
    rename_container: Option<rename_container::Form>,
    run_warning: Option<(String, String)>,
    project_warning: Option<(String, String)>,
    resource_input: String,
    resource_platform: smol_studio::storage::ImagePlatform,
    resource_error: Option<String>,
    pending: Option<Action>,
    pending_since: std::time::Instant,
    subtitles: Vec<(Kind, String)>,
    queued_kill: Option<Action>,
    error: Option<String>,
    text: String,
    activity: String,
    compose_files: Vec<String>,
    compose_name: Option<String>,
    compose_env_files: Vec<String>,
    compose_profiles: String,
    compose_project_dir: String,
    compose_discovered: bool,
    pick_mode: PickMode,
    file_picker: crate::file_picker::FilePicker,
    file_error: Option<String>,
    projects: Vec<smol_studio::compose::Project>,
    project_selected: Option<String>,
    collapsed_projects: std::collections::HashSet<String>,
    list_entries: smol_studio::container_inventory::ViewEntries,
    project_logs_open: bool,
    project_service: Option<String>,
    project_logs: crate::live_logs_ui::LiveLogs,
    projects_valid: bool,
    compose_import: bool,
    confirm: Option<Action>,
    valid: bool,
    pub(crate) query: String,
    pub(crate) requested_location: Option<design::Location>,
    compose: bool,
    opened: bool,
    selected: Option<String>,
    details: Option<smol_studio::container_details::ContainerDetails>,
    usage: smol_studio::container_usage::Usage,
    container_tab: ContainerTab,
    live_logs: crate::live_logs_ui::LiveLogs,
    files: crate::files_ui::FilesView,
    /// Shells shown in a container's Terminal tab. They stay open while the user
    /// looks at another tab or another container.
    consoles: crate::terminal_ui::Terminals,
    console_error: Option<String>,
    /// A container whose Terminal tab was asked for before its details loaded.
    console_pending: Option<String>,
}
impl DockerView {
    fn select_compose_files(&mut self, paths: &[std::path::PathBuf]) {
        self.compose = true;
        self.compose_import = true;
        if matches!(self.pick_mode, PickMode::Folder)
            || (matches!(self.pick_mode, PickMode::New | PickMode::Replace)
                && paths.len() == 1
                && paths[0].is_dir())
        {
            self.compose_name = None;
            self.compose_env_files.clear();
            self.compose_profiles.clear();
            self.compose_project_dir.clear();
            self.compose_discovered = false;
            self.compose_files.clear();
            let source = paths
                .first()
                .filter(|_| paths.len() == 1)
                .ok_or_else(|| "Choose one project folder.".to_owned())
                .and_then(|path| smol_studio::compose::Source::from_directory(path));
            match source {
                Ok(source) => {
                    self.compose_files = source
                        .files
                        .iter()
                        .map(|p| p.to_str().unwrap().to_owned())
                        .collect();
                    self.compose_project_dir =
                        source.project_dir.unwrap().to_str().unwrap().to_owned();
                    self.file_error = None;
                }
                Err(error) => self.file_error = Some(error),
            }
            return;
        }
        if paths.is_empty()
            || paths.len() > 32
            || paths
                .iter()
                .any(|p| !p.is_absolute() || p.to_str().is_none())
        {
            self.file_error =
                Some("Choose up to 32 Compose files with absolute, UTF-8 paths.".into());
            return;
        }
        let files: Vec<_> = paths
            .iter()
            .map(|p| p.to_str().unwrap().to_owned())
            .collect();
        match self.pick_mode {
            PickMode::Folder => unreachable!("folder selections handled above"),
            PickMode::New => {
                self.compose_name = None;
                self.compose_env_files.clear();
                self.compose_profiles.clear();
                self.compose_project_dir.clear();
                self.compose_discovered = false;
                self.compose_files = files;
            }
            PickMode::Replace => self.compose_files = files,
            PickMode::Environment => {
                self.compose_env_files.retain(|p| !p.is_empty());
                for file in files {
                    if !self.compose_env_files.contains(&file) {
                        self.compose_env_files.push(file);
                    }
                }
            }
            PickMode::Append => {
                self.compose_files.retain(|p| !p.is_empty());
                for file in files {
                    if !self.compose_files.contains(&file) {
                        self.compose_files.push(file);
                    }
                }
            }
        }
        self.file_error = None;
    }

    fn compose_source(&self) -> smol_studio::compose::Source {
        smol_studio::compose::Source {
            files: self.compose_files.iter().map(Into::into).collect(),
            name: self.compose_name.clone(),
            project_dir: (!self.compose_project_dir.is_empty())
                .then(|| self.compose_project_dir.clone().into()),
            env_files: self.compose_env_files.iter().map(Into::into).collect(),
            profiles: self
                .compose_profiles
                .split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_owned)
                .collect(),
        }
    }

    #[cfg(test)]
    pub fn new(ctx: &egui::Context) -> Self {
        Self::with_machine_apps(ctx, Default::default())
    }
    pub fn app_addresses(&mut self) -> &mut crate::local_apps_ui::View {
        &mut self.local_apps
    }
    pub fn with_machine_apps(
        ctx: &egui::Context,
        machines: smol_studio::app_gateway::machines::Feed,
    ) -> Self {
        let repaint = ctx.clone();
        let ctx = ctx.clone();
        Self {
            agent: None,
            local_apps: crate::local_apps_ui::View::new(&ctx, machines),
            worker: DockerWorker::new(move || ctx.request_repaint()),
            progress: crate::command_progress_ui::ProgressView::default(),
            connection: None,
            connection_open: false,
            migration: None,
            migration_after_prepare: false,
            registry_signins: None,
            connection_error: None,
            terminal_tools_notice: None,
            refresh_after_check: false,
            events: smol_studio::event_watch::EventWatch::default(),
            kind: Kind::Containers,
            rows: vec![],
            menu_rows: vec![],
            menu_projects: vec![],
            menu_refresh_requested: false,
            menu_failed: false,
            menu_runtime: None,
            menu_endpoint: None,
            menu_valid: false,
            storage_selected: None,
            storage: None,
            attach_to_machine: None,
            attach_volume: None,
            volume_folder_error: None,
            network: None,
            resource_tab: resources::Tab::Overview,
            new_resource: None,
            tag_image: None,
            build_image: None,
            build_history: None,
            built_tag: None,
            archive_image: None,
            run_container: None,
            rename_container: None,
            run_warning: None,
            project_warning: None,
            resource_input: String::new(),
            resource_platform: smol_studio::storage::ImagePlatform::Default,
            resource_error: None,
            pending: None,
            pending_since: std::time::Instant::now(),
            subtitles: Vec::new(),
            queued_kill: None,
            error: None,
            text: String::new(),
            activity: "Local workloads".into(),
            compose_files: vec![String::new()],
            compose_name: None,
            compose_env_files: Vec::new(),
            compose_profiles: String::new(),
            compose_project_dir: String::new(),
            compose_discovered: false,
            pick_mode: PickMode::New,
            file_picker: crate::file_picker::FilePicker::default(),
            file_error: None,
            projects: vec![],
            project_selected: None,
            collapsed_projects: std::collections::HashSet::new(),
            list_entries: smol_studio::container_inventory::ViewEntries::default(),
            project_logs_open: false,
            project_service: None,
            project_logs: crate::live_logs_ui::LiveLogs::default(),
            projects_valid: false,
            compose_import: false,
            confirm: None,
            valid: false,
            requested_location: None,
            query: String::new(),
            compose: false,
            opened: false,
            selected: None,
            details: None,
            usage: smol_studio::container_usage::Usage::new(move || repaint.request_repaint()),
            container_tab: ContainerTab::Overview,
            live_logs: crate::live_logs_ui::LiveLogs::default(),
            files: crate::files_ui::FilesView::default(),
            consoles: Default::default(),
            console_error: None,
            console_pending: None,
        }
    }
    pub fn app_restart_requested(&self) -> bool {
        self.local_apps.restart_requested()
    }
    pub fn app_restart_acknowledged(&mut self) {
        self.local_apps.restart_acknowledged();
    }
    pub fn app_restart_failed(&mut self, error: String) {
        self.local_apps.restart_failed(error);
    }
    pub fn destination(&self) -> Kind {
        self.kind
    }

    pub(super) fn local_filter(&mut self, ui: &mut egui::Ui) {
        let mut location = design::Location::Local;
        let hint = if self.kind == Kind::Images {
            "Search images…"
        } else {
            "Search containers…"
        };
        let enabled = !self.mutating();
        design::location_filter(ui, &mut self.query, hint, &mut location, enabled);
        if location != design::Location::Local {
            self.requested_location = Some(location);
        }
    }

    /// Build history reads the local engine, so its tab shows only while it is connected.
    pub(crate) fn build_history_available(&self) -> bool {
        self.connected() && !cfg!(windows)
    }

    pub(crate) fn open_build_history(&mut self) {
        if self.kind == Kind::Images && self.build_history_available() {
            self.build_image = None;
            self.build_history.get_or_insert_with(Default::default);
        }
    }

    pub(crate) fn inventory_rows(&self, kind: Kind) -> Option<&[Value]> {
        (kind == self.kind && self.valid && self.connected()).then_some(&self.rows)
    }

    pub(crate) fn open_inventory_row(&mut self, runtime: &Runtime, id: String) {
        if self.navigating() {
            return;
        }
        if self.kind == Kind::Images {
            self.select_resource(runtime, Some(id));
        } else {
            self.select_container(runtime, id);
        }
    }

    pub fn navigating(&self) -> bool {
        self.pending.is_some()
    }

    /// While a list reloads, the header keeps the subtitle the page last loaded
    /// with, so switching pages does not flash a connection message.
    fn header_subtitle(&mut self) -> String {
        if self.valid {
            let status = match self.kind {
                Kind::Containers => format!(
                    "Local Smol machines · {} of {} running",
                    self.rows
                        .iter()
                        .filter(|row| text(row, "State") == "running")
                        .count(),
                    self.rows.len()
                ),
                Kind::Images => format!("This computer · {}", count(self.rows.len(), "image")),
                Kind::Volumes => count(self.rows.len(), "volume"),
                Kind::Networks => count(self.rows.len(), "network"),
            };
            self.subtitles.retain(|(kind, _)| *kind != self.kind);
            self.subtitles.push((self.kind, status.clone()));
            status
        } else if self.connected() && self.pending.as_ref().is_some_and(|a| !a.mutates()) {
            match self.subtitles.iter().find(|(kind, _)| *kind == self.kind) {
                Some((_, status)) => status.clone(),
                None if self.kind == Kind::Containers => "Local Smol machines".into(),
                None => "This computer".into(),
            }
        } else if matches!(
            self.pending,
            Some(Action::ContainerInventory | Action::Prepare)
        ) {
            "This computer".into()
        } else if self.pending.is_some() {
            "Connecting to the Smol engine…".into()
        } else {
            "Check the Smol engine connection".into()
        }
    }

    /// A read-only load younger than `QUIET_LOAD`: it blocks input but draws nothing,
    /// so a page switch that loads quickly does not dim the window.
    pub fn loading_quietly(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|action| !action.mutates())
            && self.pending_since.elapsed() < QUIET_LOAD
    }

    /// Whether controls draw as available: idle, or only loading quietly.
    fn looks_idle(&self) -> bool {
        self.pending.is_none() || self.loading_quietly()
    }

    pub fn can_navigate(&self) -> bool {
        self.pending.is_none()
            || (matches!(self.pending, Some(Action::Prepare)) && self.agent.is_none())
    }

    pub fn start_engine(&mut self, runtime: &Runtime) {
        self.submit(runtime, Action::Prepare);
    }

    fn can_choose_project(&self) -> bool {
        self.pending.is_none()
            || matches!(
                self.pending,
                Some(Action::Prepare | Action::Status | Action::ContainerInventory)
            )
    }

    pub fn open_project(&mut self, frame: &eframe::Frame, ctx: &egui::Context) {
        self.pick_mode = PickMode::Folder;
        self.file_picker.open_project(frame, ctx);
    }

    pub fn import_desktop(&mut self, runtime: &Runtime) {
        if self.pending.is_none() {
            self.navigate(runtime, Kind::Containers);
            self.migration_after_prepare = true;
        }
    }

    pub fn choose_machine_volume(&mut self, runtime: &Runtime, name: &str) {
        self.navigate(runtime, Kind::Volumes);
        self.attach_to_machine = Some(name.to_owned());
    }

    pub fn navigate(&mut self, runtime: &Runtime, destination: Kind) {
        if !self.can_navigate() {
            return;
        }
        self.migration_after_prepare = false;
        self.compose = false;
        self.compose_import = false;
        self.attach_volume = None;
        self.attach_to_machine = None;
        self.kind = destination;
        self.build_history = None;
        self.build_image = None;
        self.built_tag = None;
        self.query.clear();
        self.project_logs_open = false;
        self.project_service = None;
        self.project_logs.reset();
        self.storage = None;
        self.network = None;
        self.resource_tab = resources::Tab::Overview;
        self.storage_selected = None;
        self.live_logs.reset();
        self.container_tab = ContainerTab::Overview;
        if destination == Kind::Containers && self.menu_valid && self.inventory_matches(runtime) {
            self.show_cached_containers();
            self.selected = self
                .selected
                .take()
                .filter(|id| self.rows.iter().any(|row| row["ID"].as_str() == Some(id)));
            if self.details.as_ref().map(|d| &d.id) != self.selected.as_ref() {
                self.details = None;
            }
        } else {
            self.details = None;
            self.rows.clear();
            if destination == Kind::Containers {
                self.projects.clear();
                self.projects_valid = false;
                self.selected = None;
            }
            self.list_entries.invalidate();
            self.valid = false;
        }
        self.text.clear();
        self.opened = true;
        if !cfg!(windows) {
            self.refresh(runtime);
        }
    }

    pub fn modal_open(&self) -> bool {
        self.connection_open
            || self.migration.is_some()
            || self.run_container.is_some()
            || self.rename_container.is_some()
            || self.tag_image.is_some()
            || self.archive_image.as_ref().is_some_and(|f| !f.transferring)
            || self.confirm.is_some()
            || (self.new_resource.is_some()
                && !matches!(self.pending, Some(Action::PullImage { .. })))
            || self
                .build_image
                .as_ref()
                .is_some_and(|f| f.picker.is_open())
            || self.file_picker.is_open()
            || self.files.modal_open()
            || self.local_apps.modal_open()
    }
    pub fn mutating(&self) -> bool {
        self.pending.as_ref().is_some_and(Action::mutates) || self.local_apps.setting_up()
    }
    pub fn blocks_agent_requests(&self) -> bool {
        self.local_apps.setting_up()
            || (self.pending.as_ref().is_some_and(Action::mutates)
                && !matches!(self.pending, Some(Action::Prepare)))
    }
    pub fn status(&self) -> &str {
        if self.agent_observing() || self.loading_quietly() {
            return &self.activity;
        }
        match &self.pending {
            Some(Action::MenuInventory) => &self.activity,
            Some(Action::ScanDesktop(_)) => "Scanning source containers…",
            Some(Action::ReviewRegistrySignins) => "Checking registry sign-ins…",
            Some(Action::MigrateRegistrySignins(_)) => "Migrating registry sign-ins…",
            Some(Action::ImportDesktop(_)) => "Importing from Docker Desktop…",
            Some(Action::Status) => "Checking container engine…",
            Some(Action::Prepare) => "Preparing local workloads…",
            Some(Action::ContainerInventory | Action::Projects | Action::List(_)) => {
                "Refreshing container resources…"
            }
            Some(
                Action::Project {
                    action: ProjectAction::Start,
                    ..
                }
                | Action::Start(_),
            ) => "Starting containers…",
            Some(
                Action::Project {
                    action: ProjectAction::Stop,
                    ..
                }
                | Action::Stop(_),
            ) => "Stopping containers…",
            Some(Action::Kill(_)) => "Force stopping container…",
            Some(Action::Restart(_)) => "Restarting container…",
            Some(Action::Resume(_)) => "Resuming container…",
            Some(Action::Files(smol_studio::files::Request::List { .. })) => {
                "Reading container folder…"
            }
            Some(Action::Files(smol_studio::files::Request::SaveFolder { .. })) => {
                "Saving container folder…"
            }
            Some(Action::Files(smol_studio::files::Request::UploadFolder { .. })) => {
                "Uploading folder…"
            }
            Some(Action::Files(_)) => "Transferring file…",
            Some(Action::Rename { .. }) => "Renaming container…",
            Some(Action::Logs(_)) => "Loading logs…",
            Some(Action::ReviewImageTag { .. }) => "Checking image tag…",
            Some(Action::TagImage(_)) => "Tagging image…",
            Some(Action::BuildImage { .. }) => "Building image…",
            Some(Action::PullImage { .. }) => "Pulling image…",
            Some(Action::ReviewImageArchive(_)) => "Reviewing image archive…",
            Some(Action::TransferImageArchive(plan)) => {
                if plan.importing() {
                    "Importing images…"
                } else {
                    "Exporting image…"
                }
            }
            Some(Action::CreateVolume(_)) => "Creating volume…",
            Some(Action::StorageRemove { .. }) => "Removing resource…",
            Some(Action::OpenVolumeFolder { .. }) => "Opening volume folder…",
            Some(_) => "Working…",
            None if self.events.disconnected() => "Automatic updates interrupted · reconnecting…",
            None => &self.activity,
        }
    }
    fn submit(&mut self, runtime: &Runtime, action: Action) {
        if self.pending.is_some() {
            return;
        }
        if action.progress_title().is_some() {
            self.text.clear();
        }
        if matches!(action, Action::Logs(_)) {
            self.progress.dismiss_finished();
        }
        match self.worker.submit(runtime.clone(), action.clone()) {
            Ok(()) => {
                if matches!(
                    action,
                    Action::InstallTerminalTools | Action::RemoveTerminalTools
                ) {
                    self.connection_error = None;
                    self.terminal_tools_notice = None;
                }
                if action.mutates() {
                    self.menu_valid = false;
                }
                let menu_refresh = matches!(action, Action::MenuInventory);
                self.pending = Some(action);
                self.pending_since = std::time::Instant::now();
                if !menu_refresh && self.error.take().is_some() {
                    self.activity = "Local workloads".into();
                }
            }
            Err(_) if matches!(action, Action::MenuInventory) => self.menu_failed = true,
            Err(e) => self.error = Some(e),
        }
    }
    fn refresh(&mut self, runtime: &Runtime) {
        if !self.connected() {
            if matches!(self.pending, Some(Action::Prepare)) {
                self.refresh_after_check = true;
            } else if self.pending.is_none() {
                self.error = None;
                self.refresh_after_check = true;
                self.submit(runtime, Action::Prepare);
            }
            return;
        }
        self.submit(
            runtime,
            if self.kind == Kind::Containers {
                Action::ContainerInventory
            } else {
                Action::List(self.kind)
            },
        );
    }
    pub fn logic(&mut self, runtime: &Runtime) {
        while let Ok(done) = self.worker.events.try_recv() {
            self.pending = None;
            if let Some(kill) = self.queued_kill.take()
                && done.result.is_err()
            {
                if self.agent.is_some() {
                    self.finish_agent(runtime, done.result);
                }
                self.submit(runtime, kill);
                continue;
            }
            if self.agent.is_some() {
                self.finish_agent(runtime, done.result);
                continue;
            }
            match done.result {
                Ok(Output::VolumeFolderOpened(path)) => {
                    self.volume_folder_error = None;
                    self.error = None;
                    self.activity = format!("Opened {}", path.display());
                }
                Ok(Output::Files { id, listing }) => {
                    self.files.receive(&id, listing);
                }
                Ok(Output::FileTransferred { id, local, upload }) => {
                    self.files.transferred(&id, upload, &local);
                    self.activity = if upload {
                        if matches!(
                            done.action,
                            Action::Files(smol_studio::files::Request::UploadFolder { .. })
                        ) {
                            "Folder uploaded."
                        } else {
                            "File uploaded."
                        }
                    } else {
                        "Saved to your computer."
                    }
                    .into();
                }
                Ok(Output::RunVolumes(names)) => {
                    if let Some(form) = &mut self.run_container {
                        form.volume_names = names;
                        form.error = None;
                        if let Some(name) = form.volume_names.first() {
                            form.draft
                                .volumes
                                .push(smol_studio::container_run::VolumeMount {
                                    name: name.clone(),
                                    container: "/data".into(),
                                    ..Default::default()
                                });
                        } else {
                            form.error = Some("No volumes yet. Create one in Storage.".into());
                        }
                    }
                }
                Ok(Output::RunImages(images)) => {
                    if let Some(form) = &mut self.run_container {
                        if !images.iter().any(|i| i.id == form.draft.image) {
                            form.draft.image =
                                images.first().map(|i| i.id.clone()).unwrap_or_default();
                        }
                        form.images = images;
                        form.loaded = true;
                        form.error = None;
                    }
                }
                Ok(Output::ContainerCreated(created)) => {
                    self.run_container = None;
                    self.compose = false;
                    self.open_resource_container(runtime, &created.id);
                    self.activity = "Container created.".into();
                    self.run_warning = created.warning.map(|warning| (created.id, warning));
                }

                Ok(Output::Connection(connection)) => {
                    let ready = connection.state == smol_studio::docker_connection::State::Ready;
                    self.activity = connection.title().into();
                    self.connection = Some(connection);
                    if ready {
                        self.connection_error = None;
                    }
                    if std::mem::take(&mut self.refresh_after_check) && ready {
                        self.refresh(runtime);
                    }
                }
                Ok(Output::RegistrySignins(plan)) => {
                    if let Some(form) = &mut self.registry_signins {
                        form.plan = Some(std::sync::Arc::new(plan));
                        form.error = None;
                    }
                }
                Ok(Output::RegistrySigninsMigrated(message)) => {
                    if let Some(form) = &mut self.registry_signins {
                        form.complete = Some(message);
                        form.plan = None;
                    }
                }
                Ok(Output::DesktopPlan(plan)) => {
                    if let Some(form) = &mut self.migration {
                        form.plan = Some(std::sync::Arc::new(plan));
                        form.selected.clear();
                        form.error = None;
                    }
                }
                Ok(Output::DesktopImported(imported)) => {
                    if let Some(form) = &mut self.migration {
                        form.imported = Some(imported);
                    }
                    self.valid = false;
                    self.refresh(runtime);
                }
                Ok(Output::ImageArchivePlan(plan)) => {
                    if let Some(form) = &mut self.archive_image {
                        form.path = plan.path.to_string_lossy().into_owned();
                        form.plan = Some(plan);
                        form.error = None;
                        form.reveal_review = true;
                    }
                }
                Ok(Output::ImageTagPlan(plan)) => {
                    if let Some(form) = &mut self.tag_image
                        && form.source_id == plan.source_id
                    {
                        form.plan = Some(plan);
                        form.error = None;
                    }
                }
                Ok(Output::Network(details)) => {
                    if self.kind == Kind::Networks
                        && self.storage_selected.as_ref() == Some(&details.id)
                    {
                        self.network = Some(details);
                    }
                }
                Ok(Output::Storage(details)) => {
                    if self.kind == details.kind
                        && self.storage_selected.as_ref() == Some(&details.id)
                    {
                        self.storage = Some(details);
                    }
                }
                Ok(Output::ContainerInventory(inventory, warning)) => {
                    if matches!(done.action, Action::MenuInventory) {
                        self.remember_workload_menu(runtime, &inventory);
                    } else {
                        self.receive_container_inventory(runtime, inventory, warning);
                    }
                }
                Ok(Output::Projects(projects, warning)) => {
                    if let Some(warning) = warning {
                        self.error = Some(warning);
                    }
                    self.projects = projects;
                    self.list_entries.invalidate();
                    self.projects_valid = true;
                    let previous = self.project_selected.clone();
                    self.project_selected = self
                        .project_selected
                        .take()
                        .filter(|name| self.projects.iter().any(|p| &p.name == name))
                        .or_else(|| self.projects.first().map(|p| p.name.clone()));
                    if self.project_selected != previous {
                        self.project_logs_open = false;
                        self.project_service = None;
                        self.project_logs.reset();
                    }
                }
                Ok(Output::Rows(kind, rows)) => {
                    if self.kind == kind {
                        self.rows = rows;
                        self.list_entries.invalidate();
                        self.valid = true;
                        if matches!(kind, Kind::Images | Kind::Volumes | Kind::Networks) {
                            let key = if kind == Kind::Volumes { "Name" } else { "ID" };
                            if kind == Kind::Images
                                && let Some(tag) = self.built_tag.take()
                            {
                                self.storage_selected = self
                                    .rows
                                    .iter()
                                    .find(|r| {
                                        format!("{}:{}", text(r, "Repository"), text(r, "Tag"))
                                            == tag
                                    })
                                    .map(|r| text(r, "ID"));
                            }
                            let previous = self.storage_selected.clone();
                            self.storage_selected = self
                                .storage_selected
                                .take()
                                .filter(|id| self.rows.iter().any(|r| r[key].as_str() == Some(id)))
                                .or_else(|| {
                                    self.rows
                                        .first()
                                        .and_then(|r| r[key].as_str())
                                        .map(str::to_owned)
                                });
                            if self.storage_selected != previous {
                                self.storage = None;
                                self.network = None;
                            }
                            if let Some(id) = self.storage_selected.clone() {
                                self.submit(
                                    runtime,
                                    if kind == Kind::Networks {
                                        Action::NetworkInspect(id)
                                    } else {
                                        Action::StorageInspect { kind, id }
                                    },
                                );
                            }
                        }
                        if kind == Kind::Containers {
                            let previous = self.selected.clone();
                            self.selected = self
                                .selected
                                .take()
                                .filter(|id| self.rows.iter().any(|r| r["ID"].as_str() == Some(id)))
                                .or_else(|| {
                                    self.rows
                                        .first()
                                        .and_then(|r| r["ID"].as_str())
                                        .map(str::to_owned)
                                });
                            if self.selected != previous {
                                self.live_logs.reset();
                                self.container_tab = ContainerTab::Overview;
                            }
                            if let Some(id) = self.selected.clone() {
                                self.submit(runtime, Action::Inspect(id));
                            } else {
                                self.details = None;
                            }
                        }
                    }
                }
                Ok(Output::Details(details)) => {
                    if let Some(form) = &mut self.rename_container
                        && form.id == details.id
                    {
                        form.original = details.name.clone();
                    }
                    if self.selected.as_deref() == Some(&details.id) {
                        self.details = Some(*details);
                    }
                }
                Ok(Output::Stats { .. } | Output::NetworkInventory(_)) => {}
                Ok(Output::Text(text)) => self.text = text,
                Ok(Output::TerminalToolsChanged(message)) => {
                    self.activity = message.clone();
                    self.terminal_tools_notice = Some(message);
                    self.connection = None;
                    self.connection_open = true;
                    self.check_connection(runtime, true);
                }
                Ok(Output::DiscoveredSource(source)) => {
                    if source.name == self.project_selected {
                        self.compose_files = source
                            .files
                            .iter()
                            .map(|p| p.to_string_lossy().into_owned())
                            .collect();
                        self.compose_env_files = source
                            .env_files
                            .iter()
                            .map(|p| p.to_string_lossy().into_owned())
                            .collect();
                        self.compose_project_dir = source
                            .project_dir
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        self.compose_name = source.name;
                        self.compose_profiles.clear();
                        self.compose_discovered = true;
                        self.compose_import = true;
                        self.file_error = None;
                    }
                }
                Ok(Output::ComposeApplied { name, warning }) => {
                    // Kept apart from `error`, which every refresh clears and replaces.
                    self.project_warning = warning.map(|warning| (name.clone(), warning));
                    self.project_selected = Some(name);
                    self.compose_import = false;
                    self.query.clear();
                    self.activity = if matches!(done.action, Action::Compose { up: true, .. }) {
                        "Project applied."
                    } else {
                        "Containers removed; project files remembered."
                    }
                    .into();
                    self.text.clear();
                    self.refresh(runtime);
                }
                Ok(Output::Completed) => {
                    if let Action::Rename { id, .. } = &done.action {
                        self.rename_container = None;
                        self.selected = Some(id.clone());
                        self.query.clear();
                    }
                    if let Action::Start(id) | Action::Restart(id) | Action::Delete(id) =
                        &done.action
                        && self
                            .run_warning
                            .as_ref()
                            .is_some_and(|(target, _)| target == id)
                    {
                        self.run_warning = None;
                    }

                    if let Action::TransferImageArchive(plan) = &done.action {
                        self.archive_image = None;
                        self.activity = format!(
                            "{} {}",
                            if plan.importing() {
                                "Imported"
                            } else {
                                "Exported to"
                            },
                            plan.path.display()
                        );
                        self.valid = false;
                        self.storage = None;
                        self.refresh(runtime);
                        continue;
                    }
                    if let Action::BuildImage { reference, .. } = &done.action {
                        self.build_image = None;
                        self.build_history = None;
                        self.built_tag = Some(reference.clone());
                        self.query.clear();
                        self.resource_tab = resources::Tab::Overview;
                    }
                    if let Action::TagImage(plan) = &done.action {
                        self.tag_image = None;
                        self.storage_selected = Some(plan.source_id.clone());
                        self.query.clear();
                        self.resource_tab = resources::Tab::Overview;
                    }
                    if matches!(
                        done.action,
                        Action::PullImage { .. } | Action::CreateVolume(_)
                    ) {
                        self.new_resource = None;
                        self.resource_error = None;
                    }
                    if matches!(done.action, Action::PullImage { .. })
                        && self.run_container.is_some()
                    {
                        self.activity = "Image pulled.".into();
                        self.submit(runtime, Action::RunImages);
                        continue;
                    }
                    if let Action::CreateVolume(name) = &done.action {
                        self.storage_selected = Some(name.clone());
                        self.query.clear();
                    }
                    if matches!(done.action, Action::AttachVolume(_)) {
                        self.attach_to_machine = None;
                        self.attach_volume = None;
                    }
                    self.activity = match done.action {
                        Action::BuildImage { .. } => "Image built.",
                        Action::TagImage(_) => "Image tag updated.",
                        Action::PullImage { .. } => "Image pulled.",
                        Action::CreateVolume(_) => "Volume created.",
                        Action::StorageRemove {
                            kind: Kind::Images, ..
                        } => "Image removed from inventory; downloaded layers may remain cached.",
                        Action::StorageRemove { .. } => "Volume removed.",
                        Action::Compose { up: true, .. } => "Compose file applied.",
                        Action::Compose { up: false, .. } => {
                            "Compose project removed; named volumes retained."
                        }
                        Action::Project {
                            action: ProjectAction::Start,
                            ..
                        }
                        | Action::Start(_) => "Containers started.",
                        Action::Project {
                            action: ProjectAction::Stop,
                            ..
                        }
                        | Action::Stop(_) => "Containers stopped.",
                        Action::Delete(_) => "Container removed.",
                        Action::AttachVolume(_) => "Volume attached to machine.",
                        Action::DetachVolume(_) => "Volume detached from machine.",
                        Action::Kill(_) => "Container force stopped.",
                        Action::Restart(_) => "Container restarted.",
                        Action::Resume(_) => "Container resumed.",
                        Action::Rename { .. } => "Container renamed.",
                        Action::ForgetProject(_) => {
                            "Project forgotten; files and volumes retained."
                        }
                        _ => "Operation completed.",
                    }
                    .into();
                    self.details = None;
                    self.storage = None;
                    self.live_logs.reset();
                    self.text.clear();
                    self.refresh(runtime);
                }
                Err(e) => {
                    if matches!(done.action, Action::BuildImage { .. }) {
                        if let Some(form) = &mut self.build_image {
                            form.error = Some(e);
                        }
                        self.activity = "Image build failed.".into();
                        continue;
                    }
                    if matches!(done.action, Action::MenuInventory) {
                        self.menu_refresh_requested = false;
                        self.menu_valid = false;
                        self.menu_failed = true;
                        continue;
                    }
                    if let Action::OpenVolumeFolder { name, created } = &done.action {
                        if self.storage.as_ref().is_some_and(|details| {
                            details.kind == Kind::Volumes
                                && details.id == *name
                                && details.created == *created
                        }) {
                            self.volume_folder_error = Some(e);
                        }
                        self.activity = "Volume folder could not be opened.".into();
                        continue;
                    }
                    if let Action::Files(request) = &done.action {
                        if done.cancelled && request.mutates() {
                            let upload = request.uploads();
                            self.files.transfer_stopped(request.target(), upload);
                            self.activity = "Transfer stopped.".into();
                        } else {
                            self.files.failed(request.target(), e);
                            self.activity = "Container files need attention.".into();
                        }
                        continue;
                    }
                    if let Action::Rename { id, .. } = &done.action {
                        if let Some(form) = &mut self.rename_container
                            && &form.id == id
                        {
                            form.error = Some(e);
                        }
                        self.activity = "Container rename needs attention.".into();
                        self.refresh(runtime);
                        continue;
                    }
                    if matches!(
                        done.action,
                        Action::RunImages | Action::RunVolumes | Action::RunContainer(_)
                    ) {
                        if let Some(form) = &mut self.run_container {
                            form.reveal_error = true;
                            form.error = Some(e);
                        }
                        self.activity = "Container needs attention.".into();
                        continue;
                    }

                    if matches!(
                        done.action,
                        Action::ReviewRegistrySignins | Action::MigrateRegistrySignins(_)
                    ) {
                        if let Some(form) = &mut self.registry_signins {
                            form.error = Some(e);
                            form.plan = None;
                        }
                        continue;
                    }
                    if matches!(
                        done.action,
                        Action::ScanDesktop(_) | Action::ImportDesktop(_)
                    ) {
                        if let Some(form) = &mut self.migration {
                            form.error = Some(e);
                            if done.action.mutates() {
                                form.plan = None;
                            }
                        }
                        self.valid = false;
                        continue;
                    }
                    if matches!(
                        done.action,
                        Action::ReviewImageArchive(_) | Action::TransferImageArchive(_)
                    ) {
                        if let Some(form) = &mut self.archive_image {
                            form.error = Some(e);
                            form.plan = None;
                            form.transferring = false;
                            form.reveal_error = true;
                        }
                        self.activity = "Image transfer needs review.".into();
                        if done.action.mutates() {
                            self.valid = false;
                            self.refresh(runtime);
                        }
                        continue;
                    }
                    if matches!(
                        done.action,
                        Action::ReviewImageTag { .. } | Action::TagImage(_)
                    ) {
                        if let Some(form) = &mut self.tag_image {
                            form.error = Some(e);
                            form.plan = None;
                        }
                        self.activity = "Image tag needs review.".into();
                        if done.action.mutates() {
                            self.valid = false;
                            self.refresh(runtime);
                        }
                        continue;
                    }
                    if matches!(
                        done.action,
                        Action::InstallTerminalTools | Action::RemoveTerminalTools
                    ) {
                        self.connection_error = Some(e.clone());
                        self.connection_open = true;
                    }
                    if matches!(
                        done.action,
                        Action::PullImage { .. } | Action::CreateVolume(_)
                    ) {
                        self.resource_error = Some(e.clone());
                    }
                    if matches!(
                        done.action,
                        Action::List(_) | Action::Projects | Action::ContainerInventory
                    ) {
                        self.connection = None;
                        self.check_connection(runtime, false);
                    }
                    self.activity = "Container request failed; see details above.".into();
                    if matches!(done.action, Action::Projects | Action::ContainerInventory)
                        || done.action.mutates()
                    {
                        self.projects_valid = false;
                    }
                    if matches!(
                        done.action,
                        Action::ContainerInventory
                            | Action::Projects
                            | Action::Prepare
                            | Action::Status
                    ) {
                        self.menu_valid = false;
                    }
                    if matches!(done.action, Action::List(_) | Action::ContainerInventory)
                        || done.action.mutates()
                    {
                        self.valid = false;
                    }
                    if matches!(done.action, Action::Prepare) {
                        self.refresh_after_check = false;
                    } else if done.action.mutates() {
                        self.refresh(runtime);
                    }
                    self.error = Some(e);
                }
            }
        }
        if self.menu_refresh_requested && self.pending.is_none() && !self.modal_open() {
            self.refresh_workload_menu(runtime);
        }
        self.update_app_addresses();
        if self.migration_after_prepare && self.connected() && self.pending.is_none() {
            self.migration_after_prepare = false;
            self.open_migration(runtime);
        }
    }
    fn update_app_addresses(&mut self) {
        let endpoint = self
            .connection
            .as_ref()
            // Automatic private app URLs use the native engine's port-discovery API.
            .filter(|c| c.state == smol_studio::docker_connection::State::Ready && !c.shared_vm)
            .and_then(|c| c.endpoint.as_deref());
        self.local_apps.update(endpoint);
    }
    pub fn sample_usage(
        &mut self,
        ctx: &egui::Context,
        runtime: &Runtime,
        visible: bool,
        modal: bool,
    ) {
        let target = self
            .details
            .as_ref()
            .filter(|d| self.selected.as_ref() == Some(&d.id) && d.state == "running")
            .map(|d| smol_studio::container_usage::Target {
                runtime: runtime.clone(),
                id: d.id.clone(),
                started_at: d.started_at.clone(),
            });
        let active = visible
            && ctx.input(|i| i.viewport().focused == Some(true))
            && self.connected()
            && self.valid
            && !self.compose
            && self.kind == Kind::Containers
            && self.container_tab == ContainerTab::Overview
            && self.pending.is_none()
            && !self.modal_open()
            && !modal;
        let now = std::time::Instant::now();
        self.usage.update(target, active, now);
        if let Some(delay) = self.usage.repaint_after(now) {
            ctx.request_repaint_after(delay);
        }
    }

    pub fn watch(&mut self, ctx: &egui::Context, runtime: &Runtime, visible: bool, modal: bool) {
        let repaint = ctx.clone();
        let poll = self.events.poll(
            std::time::Instant::now(),
            visible && self.opened && self.connected() && !cfg!(windows),
            self.pending.is_some() || self.modal_open() || modal,
            matches!(
                self.pending,
                Some(Action::ContainerInventory | Action::List(_))
            ),
            move || repaint.request_repaint_after(std::time::Duration::from_millis(33)),
        );
        if poll.refresh {
            self.refresh(runtime);
        }
        if let Some(delay) = poll.wake_after {
            ctx.request_repaint_after(delay);
        }
    }
    /// Whether a container's shell in the Terminal tab holds the keyboard.
    pub fn console_focused(&self, ctx: &egui::Context) -> bool {
        self.container_tab == ContainerTab::Terminal && self.consoles.focused(ctx)
    }

    /// Stop every container shell from repainting except the one on screen.
    pub fn console_visibility(&self, page_visible: bool) {
        let shown = self.selected.as_deref().filter(|_| {
            page_visible
                && !self.compose
                && self.kind == Kind::Containers
                && self.container_tab == ContainerTab::Terminal
        });
        self.consoles.inline_container_visibility(shown);
    }

    /// Show a running container's shell in its Terminal tab.
    fn open_console(&mut self, ctx: &egui::Context, id: &str, name: &str) {
        self.container_tab = ContainerTab::Terminal;
        self.live_logs.set_visible(false);
        self.console_error = self.consoles.open_inline_container(ctx, id, name).err();
    }

    fn container_console(
        &mut self,
        ui: &mut egui::Ui,
        details: &smol_studio::container_details::ContainerDetails,
        enabled: bool,
    ) {
        if details.state != "running" {
            design::note(ui, "Start this container to open a shell in it.");
            return;
        }
        if self.consoles.inline_container_contents(ui, &details.id) {
            return;
        }
        if let Some(error) = &self.console_error {
            design::note(ui, error.clone());
            ui.add_space(8.0);
        }
        if ui
            .add_enabled(enabled, design::primary(ui, "Start shell"))
            .clicked()
        {
            self.open_console(ui.ctx(), &details.id, &details.name);
        }
    }
    fn resource_dialog(&mut self, ctx: &egui::Context, runtime: &Runtime) {
        if matches!(self.pending, Some(Action::PullImage { .. })) {
            return;
        }
        let Some(kind) = self.new_resource else {
            return;
        };
        let busy = self.pending.is_some();
        let pulling = kind == Kind::Images;
        let title = if pulling {
            "Pull an image"
        } else {
            "Create a volume"
        };
        let mut open = true;
        let mut submit = false;
        let mut cancel = false;
        let mut window = egui::Window::new(title)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .default_width(420.0);
        if !busy {
            window = window.open(&mut open);
        }
        window.show(ctx, |ui| {
            ui.add_space(8.0);
            design::note(
                ui,
                if pulling {
                    "Download an image to use with your local containers."
                } else {
                    "Keep application data across container restarts and replacements."
                },
            );
            ui.add_space(16.0);
            design::card(ui.ctx()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(design::caption(
                    ui,
                    if pulling {
                        "Image reference"
                    } else {
                        "Volume name"
                    },
                ));
                ui.add_enabled_ui(!busy, |ui| {
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.resource_input)
                                .desired_width(f32::INFINITY)
                                .margin(egui::Margin::symmetric(10, 9))
                                .hint_text(if pulling {
                                    "postgres:17"
                                } else {
                                    "project-data"
                                }),
                        )
                        .changed()
                    {
                        self.resource_error = None;
                    }
                });
            });
            let valid = if pulling {
                ui.add_space(12.0);
                ui.add_enabled_ui(!busy, |ui| {
                    if run_container::platform_picker(ui, &mut self.resource_platform) {
                        self.resource_error = None;
                    }
                });
                smol_studio::storage::validate_reference(self.resource_input.trim())
            } else {
                smol_studio::storage::validate_volume(self.resource_input.trim())
            };
            if !self.resource_input.is_empty()
                && let Err(error) = &valid
            {
                ui.label(RichText::new(error).small().color(design::palette(ui).red));
            }
            if let Some(error) = &self.resource_error {
                ui.add_space(12.0);
                egui::ScrollArea::vertical()
                    .max_height(130.0)
                    .show(ui, |ui| {
                        design::error_notice(
                            ui,
                            if pulling {
                                "Image could not be pulled."
                            } else {
                                "Volume could not be created."
                            },
                            error,
                        );
                    });
            }
            ui.add_space(16.0);
            ui.separator();
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if busy {
                    ui.spinner();
                    ui.label(match self.pending {
                        Some(Action::BuildImage { .. }) => "Building image…",
                        Some(Action::PullImage { .. }) => "Pulling image…",
                        Some(Action::CreateVolume(_)) => "Creating volume…",
                        _ => "Refreshing…",
                    });
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    submit = ui
                        .add_enabled(
                            valid.is_ok() && !busy,
                            design::primary(
                                ui,
                                if pulling {
                                    "Pull image"
                                } else {
                                    "Create volume"
                                },
                            ),
                        )
                        .clicked();
                    cancel = ui.add_enabled(!busy, egui::Button::new("Cancel")).clicked();
                });
            });
        });
        if submit {
            self.resource_error = None;
            let input = self.resource_input.trim().to_owned();
            self.submit(
                runtime,
                if pulling {
                    Action::PullImage {
                        reference: input,
                        platform: self.resource_platform,
                    }
                } else {
                    Action::CreateVolume(input)
                },
            );
        } else if !busy && (!open || cancel || ctx.input(|i| i.key_pressed(egui::Key::Escape))) {
            self.new_resource = None;
        }
    }
    fn project_details(&mut self, ui: &mut egui::Ui, runtime: &Runtime) {
        let Some(project) = self
            .projects
            .iter()
            .find(|p| Some(&p.name) == self.project_selected.as_ref())
            .cloned()
        else {
            return;
        };
        let enabled = self.projects_valid && self.pending.is_none();
        ui.add(egui::Label::new(design::heading(&project.name, 21.0)).truncate())
            .on_hover_text(&project.name);
        ui.label(
            RichText::new(format!(
                "{} · {} · {} running",
                count(project.services().len(), "service"),
                count(project.containers.len(), "container"),
                project.running()
            ))
            .small()
            .color(design::palette(ui).muted),
        );
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            for (logs, label) in [(false, "Overview"), (true, "Service logs")] {
                if design::tab(ui, self.project_logs_open == logs, label).clicked() {
                    self.project_logs_open = logs;
                    self.project_logs.set_visible(logs);
                    if logs {
                        self.progress.dismiss_finished();
                    }
                }
            }
        });
        ui.separator();
        ui.add_space(16.0);
        if self.project_logs_open {
            let services: std::collections::BTreeSet<_> = project
                .containers
                .iter()
                .filter(|c| !c.is_job())
                .map(|c| c.service.as_str())
                .collect();
            if services.is_empty() {
                ui.label(RichText::new("No service containers. Open one-off job logs from their container entries in Overview.").color(design::palette(ui).muted));
                return;
            }
            if self
                .project_service
                .as_deref()
                .is_some_and(|s| !services.contains(s))
            {
                self.project_service = None;
            }
            ui.horizontal(|ui| {
                ui.label(design::caption(ui, "Service")).on_hover_text(
                    "One-off job logs are available from their container entries in Overview.",
                );
                egui::ComboBox::from_id_salt("project-log-service")
                    .selected_text(self.project_service.as_deref().unwrap_or("All services"))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.project_service, None, "All services");
                        for service in &services {
                            ui.selectable_value(
                                &mut self.project_service,
                                Some((*service).to_owned()),
                                *service,
                            );
                        }
                    });
            });
            ui.add_space(10.0);
            self.project_logs.show_project(
                ui,
                &project.name,
                self.project_service.as_deref(),
                enabled,
            );
            return;
        }
        let edge = design::reach_panel_edge(ui, design::PAGE_MARGIN);
        egui::ScrollArea::vertical().id_salt("compose-project-detail").auto_shrink([false, false]).content_margin(edge).show(ui, |ui| {
            if let Some((name, warning)) = &self.project_warning
                && name == &project.name
            {
                design::error_notice(ui, "This project needs attention.", warning);
                if ui.small_button("Dismiss notice").clicked() {
                    self.project_warning = None;
                }
                ui.add_space(12.0);
            }
            ui.horizontal(|ui| { design::badge(ui, project.state()); });
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                if let Some(source) = &project.source {
                    if ui.add_enabled(enabled && (project.containers.is_empty() || project.containers.iter().any(|c| c.can_start())), design::primary(ui, "Start project")).clicked() {
                        self.confirm = Some(Action::Compose { source: source.clone(), up: true });
                    }
                } else if ui.add_enabled(enabled && project.containers.iter().any(|c| c.can_start()), design::primary(ui, "Start containers"))
                    .on_hover_text("Starts existing stopped service containers. Link your Compose files to apply configuration and dependency ordering.").clicked() {
                    self.submit(runtime, Action::Project { name: project.name.clone(), action: ProjectAction::Start });
                }
                if ui.add_enabled(enabled && project.containers.iter().any(|c| c.can_stop()), egui::Button::new("Stop containers")).clicked() {
                    self.submit(runtime, Action::Project { name: project.name.clone(), action: ProjectAction::Stop });
                }
            });
            ui.add_space(16.0);
            self.local_apps.show_project(ui, &project);
            egui::CollapsingHeader::new("Project settings").id_salt(("project-settings", &project.name)).show(ui, |ui| {
            design::card(ui.ctx()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                design::eyebrow(ui, "COMPOSE FILES");
                if let Some(source) = &project.source {
                    for file in &source.files { ui.add(egui::Label::new(design::caption(ui, file.display().to_string())).truncate()).on_hover_text(file.display().to_string()); }
                    ui.add_space(8.0);
                    ui.add(egui::Label::new(design::caption(ui, format!("Profiles: {}", if source.profiles.is_empty() { "Default services".into() } else { source.profiles.join(", ") }))).wrap());
                    ui.label(RichText::new(if source.env_files.is_empty() { "Environment: project default".into() } else { format!("Environment: {} selected", count(source.env_files.len(), "file")) }).small().color(design::palette(ui).muted));
                    if ui.add_enabled(enabled, egui::Button::new("Review / apply changes")).clicked() {
                        self.compose_files = source.files.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                        self.compose_name = Some(project.name.clone());
                        self.compose_env_files = source.env_files.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                        self.compose_profiles = source.profiles.join(", ");
                        self.compose_project_dir = source.project_dir.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                        self.compose_discovered = false;
                        self.compose_import = true;
                        self.file_error = None;
                    }
                } else {
                    if let Ok(recorded) = project.recorded_source() {
                        ui.label(design::caption(ui, "File locations recorded by Compose"));
                        ui.add(egui::Label::new(RichText::new(&recorded.config_files).small()).truncate()).on_hover_text(&recorded.config_files);
                        if ui.add_enabled(enabled, design::primary(ui, "Review detected files")).clicked() {
                            self.submit(runtime, Action::DiscoverProject(project.name.clone()));
                        }
                    } else {
                        design::note(ui, "Link the files to update this project from Studio.");
                    }
                    if ui.add_enabled(enabled, egui::Button::new("Link Compose files")).clicked() {
                        self.compose_files = vec![String::new()];
                        self.compose_env_files.clear();
                        self.compose_profiles.clear();
                        self.compose_project_dir.clear();
                        self.compose_discovered = false;
                        self.compose_name = Some(project.name.clone());
                        self.compose_import = true;
                        self.file_error = None;
                    }
                }
                if project.containers.is_empty() && ui.add_enabled(enabled, egui::Button::new("Forget project")).clicked() { self.confirm = Some(Action::ForgetProject(project.name.clone())); }
            });
            });
            ui.add_space(12.0);
            ui.separator();
            for (service, containers) in project.services() {
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    ui.label(design::heading(service, 14.0));
                    ui.label(design::caption(ui, count(containers.len(), "container")));
                    if containers.iter().any(|c| !c.is_job()) && ui.add_enabled(enabled, egui::Button::new("View logs")).clicked() {
                        self.project_service = Some(service.to_owned());
                        self.project_logs_open = true;
                        self.project_logs.set_visible(true);
                        self.progress.dismiss_finished();
                    }
                });
                for container in containers {
                    let subtitle = if container.is_job() { format!("{} · one-off job", container.image) } else { container.image.clone() };
                    ui.add_enabled_ui(enabled, |ui| {
                        if design::resource_row(ui, false, &container.name, &subtitle, &container.state, design::Icon::Containers).clicked() {
                            self.compose = false;
                            self.kind = Kind::Containers;
                            self.query.clear();
                            self.selected = Some(container.id.clone());
                            self.details = None;
                            self.container_tab = ContainerTab::Overview;
                            self.live_logs.reset();
                            self.text.clear();
                            self.refresh(runtime);
                        }
                    });
                }
            }
            if project.containers.iter().any(|c| c.is_job()) {
                ui.add_space(16.0);
                design::note(ui, "Completed one-off jobs are kept stopped when you start containers.");
            }
        });
    }
    pub fn logs_visibility(&mut self, workspace_visible: bool) {
        self.project_logs.set_visible(
            workspace_visible
                && self.connected()
                && self.compose
                && !self.compose_import
                && self.project_logs_open
                && self.project_selected.is_some()
                && self.projects.iter().any(|p| {
                    Some(&p.name) == self.project_selected.as_ref()
                        && p.containers.iter().any(|c| !c.is_job())
                }),
        );
        self.live_logs.set_visible(
            workspace_visible
                && self.connected()
                && !self.compose
                && self.kind == Kind::Containers
                && self.container_tab == ContainerTab::Logs,
        );
    }

    fn stopping(&self, id: &str) -> bool {
        matches!(&self.pending, Some(Action::Stop(pending)) if pending == id)
    }

    fn container_actions(
        &mut self,
        ui: &mut egui::Ui,
        runtime: &Runtime,
        details: &smol_studio::container_details::ContainerDetails,
        enabled: bool,
    ) {
        ui.add_enabled_ui(enabled, |ui| {
            ui.menu_button("More", |ui| {
                if details.can_rename() && ui.button("Rename").clicked() {
                    self.rename_container =
                        Some(rename_container::Form::new(&details.id, &details.name));
                    ui.close();
                }
                if details.state == "running" && ui.button("Restart").clicked() {
                    self.confirm = Some(Action::Restart(details.id.clone()));
                    ui.close();
                }
                if details.can_rename() {
                    ui.separator();
                }
                if ui.button("Copy container ID").clicked() {
                    ui.ctx().copy_text(details.id.clone());
                    ui.close();
                }
                if details.can_remove() {
                    ui.separator();
                    if ui
                        .button(RichText::new("Remove container").color(design::palette(ui).red))
                        .clicked()
                    {
                        self.confirm = Some(Action::Delete(details.id.clone()));
                        ui.close();
                    }
                }
            });
        });
        if details.state == "running"
            && ui
                .add_enabled(
                    enabled || self.stopping(&details.id),
                    egui::Button::new("Force stop"),
                )
                .clicked()
        {
            self.confirm = Some(Action::Kill(details.id.clone()));
        }
        if details.can_stop() && ui.add_enabled(enabled, egui::Button::new("Stop")).clicked() {
            self.submit(runtime, Action::Stop(details.id.clone()));
        }
        if details.state == "running" {
            if ui
                .add_enabled(enabled, design::primary(ui, "Open terminal"))
                .clicked()
            {
                self.open_console(ui.ctx(), &details.id, &details.name);
            }
        } else if details.state == "paused" {
            if ui
                .add_enabled(enabled, design::primary(ui, "Resume container"))
                .clicked()
            {
                self.submit(runtime, Action::Resume(details.id.clone()));
            }
        } else if details.can_start()
            && ui
                .add_enabled(enabled, design::primary(ui, "Start container"))
                .clicked()
        {
            self.submit(runtime, Action::Start(details.id.clone()));
        }
    }

    fn inspector(&mut self, ui: &mut egui::Ui, runtime: &Runtime, frame: &eframe::Frame) {
        let Some(details) = self.details.clone() else {
            ui.add_space(20.0);
            if self.pending.is_some() {
                ui.spinner();
            } else {
                ui.label("Refresh to load container details.");
            }
            return;
        };
        let enabled = self.valid && self.pending.is_none();
        let heading = |ui: &mut egui::Ui| {
            design::workload_heading(
                ui,
                &details.name,
                &details.image,
                &details.state,
                details
                    .health
                    .as_deref()
                    .filter(|_| details.state == "running"),
            );
        };
        if ui.available_width() >= 640.0 {
            egui::Sides::new()
                .height(56.0)
                .spacing(16.0)
                .shrink_left()
                .show(ui, heading, |ui| {
                    self.container_actions(ui, runtime, &details, enabled)
                });
        } else {
            heading(ui);
            ui.add_space(10.0);
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), 32.0),
                egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true),
                |ui| self.container_actions(ui, runtime, &details, enabled),
            );
        }
        if let Some(notice) = details.state_notice() {
            ui.add_space(10.0);
            ui.add(egui::Label::new(design::caption(ui, notice)).wrap());
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            for (tab, label) in [
                (ContainerTab::Overview, "Overview"),
                (ContainerTab::Logs, "Logs"),
                (ContainerTab::Files, "Files"),
                (ContainerTab::Mounts, "Mounts"),
                (ContainerTab::Terminal, "Terminal"),
            ] {
                if design::tab(ui, self.container_tab == tab, label).clicked() {
                    self.container_tab = tab;
                    self.live_logs.set_visible(tab == ContainerTab::Logs);
                    if tab == ContainerTab::Terminal && details.state == "running" {
                        self.open_console(ui.ctx(), &details.id, &details.name);
                    }
                }
            }
        });
        ui.separator();
        ui.add_space(16.0);
        if self.console_pending.as_deref() == Some(details.id.as_str()) {
            self.console_pending = None;
            if details.state == "running" {
                self.open_console(ui.ctx(), &details.id, &details.name);
            }
        }
        if self.container_tab == ContainerTab::Terminal {
            self.container_console(ui, &details, enabled);
            return;
        }
        if self.container_tab == ContainerTab::Logs {
            self.live_logs.show(ui, &details.id, enabled);
            return;
        }
        if self.container_tab == ContainerTab::Files {
            if let Some(request) = self.files.show_container(ui, frame, &details, enabled) {
                self.submit(runtime, Action::Files(request));
            }
            return;
        }
        let edge = design::reach_panel_edge(ui, design::PAGE_MARGIN);
        egui::ScrollArea::vertical()
            .id_salt((
                "container-inspector-scroll",
                &details.id,
                self.container_tab,
            ))
            .auto_shrink([false, false])
            .content_margin(edge)
            .show(ui, |ui| match self.container_tab {
                ContainerTab::Logs | ContainerTab::Files | ContainerTab::Terminal => {}
                ContainerTab::Mounts => {
                    ui.label(design::heading("Shared folders & volumes", 14.0));
                    ui.add_space(8.0);
                    if details.mounts.is_empty() {
                        design::note(ui, "No folders or volumes are mounted in this container.");
                    }
                    for (index, mount) in details.mounts.iter().enumerate() {
                        ui.push_id(index, |ui| {
                            design::card(ui.ctx()).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui.add(design::copy_button("Copy path")).clicked() {
                                                ui.ctx().copy_text(mount.target.clone());
                                            }
                                            ui.with_layout(
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(&mount.target)
                                                                .monospace()
                                                                .size(13.0),
                                                        )
                                                        .truncate(),
                                                    )
                                                    .on_hover_text(&mount.target);
                                                },
                                            );
                                        },
                                    );
                                });
                                ui.label(design::caption(
                                    ui,
                                    format!(
                                        "{} · {}",
                                        mount.kind,
                                        if mount.writable {
                                            "Read & write"
                                        } else {
                                            "Read only"
                                        }
                                    ),
                                ));
                                ui.add_space(8.0);
                                ui.add(egui::Label::new(design::caption(ui, &mount.source)).wrap())
                                    .on_hover_text(&mount.source);
                            });
                            ui.add_space(8.0);
                        });
                    }
                }
                ContainerTab::Overview => {
                    if let Some((id, warning)) = &self.run_warning
                        && id == &details.id
                    {
                        if design::error_notice_with(
                            ui,
                            "Container created; startup needs attention.",
                            warning,
                            |ui| ui.button("Dismiss notice").clicked(),
                        ) {
                            self.run_warning = None;
                        }
                        ui.add_space(12.0);
                    }
                    self.container_diagnostics(ui, runtime, &details, enabled);
                    let endpoints: Vec<_> = details
                        .ports
                        .iter()
                        .map(smol_studio::app_access::Endpoint::container)
                        .collect();
                    self.local_apps.show(ui, &details, &endpoints);
                    ui.add_space(16.0);
                    self.container_usage_ui(ui, &details);
                    if let Some(project) = &details.project {
                        ui.add_space(20.0);
                        ui.label(design::heading("Compose project", 14.0));
                        if ui.link(project).clicked() && enabled {
                            self.compose = true;
                            self.compose_import = false;
                            self.project_selected = Some(project.clone());
                            self.refresh(runtime);
                        }
                        if let Some(service) = &details.service {
                            ui.label(design::caption(ui, format!("Service: {service}")));
                        }
                    }
                    ui.add_space(20.0);
                    design::card(ui.ctx()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.collapsing("Command & diagnostics", |ui| {
                            design::property(ui, "Restarts", &details.restarts.to_string());
                            for arg in &details.command {
                                ui.add(
                                    egui::Label::new(RichText::new(arg).monospace().size(11.0))
                                        .wrap(),
                                );
                            }
                        });
                    });
                }
            });
    }
    pub fn ui(&mut self, ui: &mut egui::Ui, runtime: &Runtime, frame: &eframe::Frame) {
        let ctx = ui.ctx().clone();
        if let Some(Some(files)) = self.file_picker.poll(&ctx) {
            self.select_compose_files(
                &files
                    .iter()
                    .map(|f| f.path().to_owned())
                    .collect::<Vec<_>>(),
            );
        }
        if self.kind == Kind::Containers && ui.is_enabled() && self.can_choose_project() {
            let dropped = ctx.input(|i| i.raw.dropped_files.clone());
            if !dropped.is_empty() {
                self.pick_mode = if self.compose_import {
                    PickMode::Replace
                } else {
                    PickMode::New
                };
                self.select_compose_files(
                    &dropped
                        .iter()
                        .map(|f| f.path().to_owned())
                        .collect::<Vec<_>>(),
                );
            }
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            let terminal_tools = matches!(
                self.confirm,
                Some(Action::InstallTerminalTools | Action::RemoveTerminalTools)
            );
            self.confirm = None;
            self.connection_open = terminal_tools;
            if self.pending.is_none() {
                self.new_resource = None;
                self.tag_image = None;
            }
        }
        if !self.opened && !cfg!(windows) {
            self.opened = true;
            self.refresh(runtime);
        }
        if self.loading_quietly() {
            design::disable_dialog_background(ui);
            ctx.request_repaint_after(QUIET_LOAD);
        }
        if self.migration.is_some()
            || self.registry_signins.is_some()
            || self.confirm.is_some()
            || self.run_container.is_some()
            || self.rename_container.is_some()
            || self.tag_image.is_some()
            || self.archive_image.as_ref().is_some_and(|f| !f.transferring)
        {
            design::disable_dialog_background(ui);
        }
        let status = self.header_subtitle();
        design::page_header(ui, |ui| {
            ui.horizontal(|ui| {
                if self.compose_import {
                    design::section_title(ui, "Project", "Runs on local Smol machines");
                    return;
                }
                ui.vertical(|ui| {
                    if self.kind == Kind::Networks {
                        ui.label(&status);
                    } else {
                        design::section_title(ui, self.kind.label(), &status);
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.menu_button("More", |ui| {
                        if ui
                            .add_enabled(self.looks_idle(), egui::Button::new("Refresh"))
                            .clicked()
                        {
                            self.refresh(runtime);
                            ui.close();
                        }
                        if self.kind == Kind::Containers
                            && !cfg!(windows)
                            && ui
                                .add_enabled(
                                    self.looks_idle(),
                                    egui::Button::new("Import from Docker Desktop or OrbStack"),
                                )
                                .clicked()
                        {
                            self.open_migration(runtime);
                            ui.close();
                        }
                        if self.kind == Kind::Images
                            && !cfg!(windows)
                            && ui
                                .add_enabled(
                                    self.looks_idle() && self.connected(),
                                    egui::Button::new("Import images"),
                                )
                                .clicked()
                        {
                            self.archive_image = Some(image_archive::Form::import());
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Tools & diagnostics").clicked() {
                            self.connection_open = true;
                            self.check_connection(runtime, false);
                            ui.close();
                        }
                    });
                    if self.kind == Kind::Containers
                        && !cfg!(windows)
                        && ui
                            .add_enabled(
                                self.looks_idle() && self.connected(),
                                egui::Button::new("Run container"),
                            )
                            .clicked()
                    {
                        self.open_run_container(runtime, None);
                    }
                    if self.kind == Kind::Containers && !cfg!(windows) {
                        if ui
                            .add_enabled(
                                self.can_choose_project(),
                                design::primary(ui, "Open project"),
                            )
                            .clicked()
                        {
                            self.open_project(frame, &ctx);
                        }
                    } else if matches!(self.kind, Kind::Images | Kind::Volumes)
                        && !cfg!(windows)
                        && ui
                            .add_enabled(
                                self.looks_idle() && self.connected(),
                                design::primary(
                                    ui,
                                    if self.kind == Kind::Images {
                                        "Pull image"
                                    } else {
                                        "+  Create volume"
                                    },
                                ),
                            )
                            .clicked()
                    {
                        self.resource_input.clear();
                        self.resource_platform = smol_studio::storage::ImagePlatform::Default;
                        self.resource_error = None;
                        self.new_resource = Some(self.kind);
                    }
                    if !self.compose
                        && self.kind == Kind::Images
                        && !cfg!(windows)
                        && ui
                            .add_enabled(
                                self.looks_idle() && self.connected(),
                                egui::Button::new("Build image"),
                            )
                            .clicked()
                    {
                        self.build_history = None;
                        self.build_image.get_or_insert_with(Default::default);
                    }
                });
            });
            if self.kind == Kind::Images && self.connected() && !cfg!(windows) {
                ui.add_space(6.0);
                ui.add_enabled_ui(
                    !matches!(self.pending, Some(Action::BuildImage { .. })),
                    |ui| {
                        ui.horizontal(|ui| {
                            if design::tab(
                                ui,
                                self.build_history.is_none() && self.build_image.is_none(),
                                "Images",
                            )
                            .clicked()
                            {
                                self.build_history = None;
                                self.build_image = None;
                            }
                            if design::tab(ui, self.build_history.is_some(), "Build history")
                                .clicked()
                            {
                                self.build_image = None;
                                self.build_history.get_or_insert_with(Default::default);
                            }
                        });
                    },
                );
            }
            if let Some(error) = &self.error
                && self.connected()
            {
                ui.add_space(10.0);
                design::error_notice(
                    ui,
                    if error.contains("context not found") {
                        "The container engine isn’t connected yet."
                    } else {
                        "The container engine couldn’t complete this request."
                    },
                    error,
                );
            }
        });
        self.progress.panel(ui, &self.worker.progress);
        if !self.text.is_empty() {
            egui::Panel::bottom("docker-output")
                .resizable(true)
                .default_size(210.0)
                .min_size(100.0)
                .frame(
                    egui::Frame::new()
                        .fill(design::palette(ui).base)
                        .inner_margin(16),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        design::eyebrow(ui, "OUTPUT");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Close").clicked() {
                                self.text.clear();
                            }
                            if ui.add(design::copy_button("Copy")).clicked() {
                                ctx.copy_text(self.text.clone());
                            }
                        });
                    });
                    egui::ScrollArea::both()
                        .id_salt("docker-output-scroll")
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&self.text).monospace().size(12.0))
                                    .selectable(true),
                            );
                        });
                });
        }
        if matches!(self.kind, Kind::Images | Kind::Containers)
            && (!self.connected() || cfg!(windows))
        {
            design::inventory_panel(ui, |ui| self.local_filter(ui));
        }
        if !self.compose
            && self.build_image.is_none()
            && self.build_history.is_none()
            && matches!(self.kind, Kind::Images | Kind::Volumes | Kind::Networks)
            && !cfg!(windows)
            && self.connected()
        {
            self.resource_list(ui, runtime);
        }
        if self.kind == Kind::Containers
            && !self.compose_import
            && !cfg!(windows)
            && self.connected()
        {
            self.container_list(ui, runtime);
        }
        if self.kind == Kind::Images
            && self.connected()
            && let Some(history) = &mut self.build_history
        {
            history.show(ui);
        } else {
            egui::CentralPanel::default().frame(egui::Frame::new().fill(design::palette(ui).base).inner_margin(design::PAGE_MARGIN)).show(ui,|ui| {
            if cfg!(windows){ui.label("The Docker API is available on macOS and Linux. Local and cloud machines are available on Windows.");return;}
            if self.kind == Kind::Images && self.build_image.is_some() {
                self.build_image_form(ui, runtime, frame);
                return;
            }
            if self.compose_import {
                self.project_form(ui, frame, runtime);
                return;
            }
            if !self.connected() && !cfg!(windows) {
                self.connection_content(ui, runtime);
                return;
            }
            if self.compose && !self.compose_import && self.project_selected.is_some() {
                self.project_details(ui, runtime);
                return;
            }
            if self.compose {
                self.project_form(ui, frame, runtime);
                return;
            }
            if matches!(self.kind, Kind::Images | Kind::Volumes | Kind::Networks) {
                self.resource_details(ui, runtime);
                return;
            }
            if self.kind == Kind::Containers && self.selected.is_some() {
                self.inspector(ui, runtime, frame);
                return;
            }
            let query=self.query.to_lowercase();
            let visible: Vec<usize>=self.rows.iter().enumerate().filter(|(_,r)|["Names","Name","Repository","Image","ID"].iter().any(|key|text(r,key).to_lowercase().contains(&query))).map(|(i,_)|i).collect();
            if visible.is_empty() && (self.valid || !self.loading_quietly()) {
                let title = if !query.is_empty() && self.valid {"No matching resources"} else if self.valid && self.kind == Kind::Containers {"Run your first project"} else if self.valid {"Nothing here yet"} else if self.pending.is_some() {"Loading containers…"} else {"Couldn’t load containers"};
                let message = if !self.valid && self.pending.is_some() {""} else if !query.is_empty() && self.valid {"Try a different name or clear your search."} else if self.valid {"Open your project folder or run a container to start your app."} else {"Check the connection details above, then refresh to try again."};
                design::empty_page(ui, design::Icon::Containers, title, message, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if self.valid && self.kind == Kind::Containers && query.is_empty() {
                            if ui.add_enabled(self.pending.is_none(),design::primary(ui, "Open project")).clicked() { self.open_project(frame, &ctx); }
                            if ui.add_enabled(self.pending.is_none(),egui::Button::new("Run a container")).clicked() { self.open_run_container(runtime,None); }
                            if ui.add_enabled(self.pending.is_none(), egui::Button::new("Import from Docker Desktop or OrbStack")).clicked() { self.open_migration(runtime); }
                        }
                        if !self.valid && self.pending.is_none() && ui.add(design::primary(ui, "Refresh")).clicked(){self.refresh(runtime);}
                    });
                });
            }

        });
        }
        self.rename_container_dialog(&ctx, runtime);
        let interruption = self.worker.transfer_cancellation();
        if let Some(request) =
            self.files
                .transfer_dialog(&ctx, self.pending.is_some(), interruption.as_deref())
        {
            self.submit(runtime, Action::Files(request));
        }
        self.run_container_dialog(&ctx, runtime, frame);
        self.migration_dialog(&ctx, runtime);
        self.registry_signins_dialog(&ctx, runtime);
        self.connection_dialog(&ctx, runtime);
        self.resource_dialog(&ctx, runtime);
        self.image_tag_dialog(&ctx, runtime);
        self.image_archive_dialog(&ctx, runtime, frame);
        if let Some(action) = self.confirm.clone() {
            let mut open = true;
            let terminal_tools = matches!(
                action,
                Action::InstallTerminalTools | Action::RemoveTerminalTools
            );
            let title = match &action {
                Action::RemoveTerminalTools => "Remove terminal tools?",
                Action::InstallTerminalTools => "Install terminal tools?",
                Action::Delete(_) => "Remove container?",
                Action::Kill(_) => "Force stop container?",
                Action::Restart(_) => "Restart container?",
                Action::StorageRemove {
                    kind: Kind::Volumes,
                    ..
                } => "Delete volume?",
                Action::StorageRemove { .. } => "Remove image?",
                Action::Compose { up: true, .. } => "Apply project?",
                Action::Compose { .. } => "Remove project containers?",
                Action::ForgetProject(_) => "Forget project?",
                _ => "Confirm operation",
            };
            egui::Window::new(title).id(egui::Id::unique("docker-confirm")).anchor(egui::Align2::CENTER_CENTER,egui::Vec2::ZERO).default_width(440.0).open(&mut open).collapsible(false).resizable(false).show(&ctx,|ui| {
                match &action {
                    Action::RemoveTerminalTools => {
                        ui.label("Remove Studio’s Docker command and credential-helper copies from your user account? Recorded PATH additions are removed when no other commands need them.");
                        ui.add_space(8.0);
                        design::note(ui, "Studio keeps working with its bundled tools. Existing tools, credentials, Docker contexts and containers are preserved. Restart your terminal afterward.");
                    }
                    Action::InstallTerminalTools => {
                        ui.label("Install Studio’s Docker command and credential helper in your user account and add them to your shell’s PATH. Existing tools keep their precedence.");
                        ui.add_space(8.0);
                        design::note(ui, "Restart your terminal afterward. Your Docker context stays the same.");
                    }
                    Action::Kill(id) => {
                        let name = self.rows.iter().find(|r| text(r, "ID") == *id).map(|r| text(r, "Names")).unwrap_or_else(|| id.clone());
                        ui.label(format!("Stop {name} immediately? Unsaved work may be lost."));
                    }
                    Action::Restart(id) => {
                        let name = self.rows.iter().find(|row| text(row, "ID") == *id).map(|row| text(row, "Names")).unwrap_or_else(|| id.clone());
                        ui.add(egui::Label::new(format!("Restart {name}?")).wrap());
                        ui.add_space(8.0);
                        ui.label("Running processes will stop and the container’s command will start again. The writable filesystem and configuration are retained; temporary mounts are cleared.");
                    }
                    Action::Delete(id)=>{ui.label(format!("Remove stopped container {id} and its writable filesystem?"));}
                    Action::StorageRemove { kind, id, .. } => {
                        ui.label(if *kind == Kind::Volumes { format!("Permanently delete volume “{id}” and all of its data?") } else { format!("Remove image {id} and its local tags from Smol?") });
                        ui.add_space(8.0);
                        ui.label(if *kind == Kind::Volumes { "Files in this volume will be permanently removed." } else { "Downloaded layers may remain cached. This does not delete the image from its registry." });
                    }
                    Action::Compose { source, up } => {
                        ui.label(format!("{} {}?", if *up { "Apply" } else { "Remove containers for" }, source.name.as_deref().unwrap_or("this project")));
                        ui.add_space(8.0);
                        egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                            if let Some(directory) = &source.project_dir { ui.add(egui::Label::new(format!("Project directory: {}", directory.display())).wrap()); ui.add_space(8.0); }
                            ui.label(RichText::new("Compose files").strong());
                            for file in &source.files { ui.add(egui::Label::new(file.display().to_string()).wrap()); }
                            if !source.env_files.is_empty() {
                                ui.add_space(8.0); ui.label(RichText::new("Environment files (in order)").strong());
                                for file in &source.env_files { ui.add(egui::Label::new(file.display().to_string()).wrap()); }
                            }
                        });
                        ui.add_space(8.0);
                        let profiles = format!("Profiles: {}", if source.profiles.is_empty() { "Default services".into() } else { source.profiles.join(", ") });
                        ui.add(egui::Label::new(&profiles).truncate()).on_hover_text(&profiles);
                        ui.add_space(8.0);
                        ui.label(if *up { "This can build or pull images and start services. Studio will remember these files and profiles." } else { "Default services and selected profiles are removed. Named volumes and saved settings are retained." });
                    }
                    Action::ForgetProject(name) => { ui.label(format!("Forget {name} in Studio? Its Compose files and named volumes are retained.")); }
                    _=>{}
                }
                ui.add_space(20.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (label, destructive) = match &action {
                        Action::RemoveTerminalTools => ("Remove terminal tools", true),
                        Action::InstallTerminalTools => ("Install terminal tools", false),
                        Action::StorageRemove { kind: Kind::Images, .. } => ("Remove image", true),
                        Action::StorageRemove { .. } => ("Delete volume", true),
                        Action::Delete(_) => ("Remove container", true),
                        Action::Kill(_) => ("Force stop", true),
                        Action::Restart(_) => ("Restart container", false),
                        Action::Compose { up: false, .. } => ("Remove containers", true),
                        Action::Compose { up: true, .. } => ("Apply project", false),
                        Action::ForgetProject(_) => ("Forget project", false),
                        _ => ("Connect Docker", false),
                    };
                    let button = design::primary(ui, label).fill(if destructive { design::palette(ui).red } else { design::palette(ui).accent });
                    let stopping = matches!(&action, Action::Kill(id) if self.stopping(id));
                    if ui.add_enabled(self.pending.is_none() || stopping, button).clicked(){
                        self.confirm=None;
                        if stopping { self.queued_kill=Some(action); self.worker.interrupt_graceful_stop(); }
                        else { self.submit(runtime,action); }
                    }
                    if ui.button("Cancel").clicked(){self.confirm=None;self.connection_open |= terminal_tools;}
                    });
                });
            });
            if !open {
                self.confirm = None;
                self.connection_open |= terminal_tools;
            }
        }
    }
}
fn text(row: &Value, key: &str) -> String {
    row[key].as_str().unwrap_or("").to_string()
}

fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
#[path = "docker_ui/container_layout_tests.rs"]
mod container_layout_tests;

#[cfg(test)]
mod project_start_tests {
    use super::*;

    #[test]
    fn project_selection_survives_startup_and_inventory_refresh() {
        let ctx = egui::Context::default();
        let mut view = DockerView::new(&ctx);
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("compose.yaml"), "services: {}").unwrap();
        view.pending = Some(Action::Prepare);
        assert!(view.can_choose_project());
        view.pick_mode = PickMode::Folder;
        view.select_compose_files(&[folder.path().to_owned()]);
        let selected = view.compose_source();
        assert!(view.compose_import);
        assert!(selected.args().is_ok());
        view.pending = None;
        view.error = Some("Startup failed".into());
        assert_eq!(view.compose_source(), selected);
        let runtime = Runtime {
            executable: folder.path().join("unused"),
            state_dir: Some(folder.path().join("state")),
        };
        view.receive_container_inventory(
            &runtime,
            smol_studio::container_inventory::Inventory {
                rows: vec![],
                projects: vec![],
            },
            None,
        );
        assert!(view.compose_import && view.compose);
        assert_eq!(view.compose_source(), selected);
        view.pending = Some(Action::Compose {
            source: selected,
            up: true,
        });
        assert!(!view.can_choose_project());
    }

    #[test]
    fn project_startup_states_keep_selection_and_respect_platform_support() {
        fn text(shape: &egui::epaint::Shape, output: &mut String) {
            match shape {
                egui::epaint::Shape::Text(shape) => {
                    output.push_str(shape.galley.text());
                    output.push('\n');
                }
                egui::epaint::Shape::Vec(shapes) => {
                    for shape in shapes {
                        text(shape, output);
                    }
                }
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let mut view = DockerView::new(&ctx);
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("compose.yaml"), "services: {}").unwrap();
        view.pick_mode = PickMode::Folder;
        view.select_compose_files(&[folder.path().to_owned()]);
        view.opened = true;
        let runtime = Runtime {
            executable: folder.path().join("unused"),
            state_dir: Some(folder.path().join("state")),
        };
        let frame = eframe::Frame::_new_kittest();
        for preparing in [true, false] {
            view.pending = preparing.then_some(Action::Prepare);
            view.error = (!preparing).then(|| "Fixture startup failure".into());
            let mut rendered = String::new();
            for _ in 0..2 {
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1100.0, 760.0),
                    )),
                    ..Default::default()
                };
                let mut output = ctx.run_ui(raw, |ui| view.ui(ui, &runtime, &frame));
                output.textures_delta.clear();
                rendered.clear();
                for shape in &output.shapes {
                    text(&shape.shape, &mut rendered);
                }
            }
            if cfg!(windows) {
                assert!(
                    rendered.contains("Local and cloud machines are available on Windows."),
                    "{rendered}"
                );
                assert_eq!(view.compose_files.len(), 1);
                continue;
            }
            assert!(rendered.contains("compose.yaml"), "{rendered}");
            assert!(rendered.contains("Run project"), "{rendered}");
            assert!(
                rendered.contains(if preparing {
                    "Getting your workspace ready"
                } else {
                    "Your project selection is still here"
                }),
                "{rendered}"
            );
            assert_eq!(view.compose_files.len(), 1);
        }
    }

    #[test]
    fn missing_project_cannot_run_previous_selection_and_manual_file_recovers() {
        let ctx = egui::Context::default();
        let mut view = DockerView::new(&ctx);
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("custom.yaml");
        std::fs::write(&file, "services: {}").unwrap();
        view.pick_mode = PickMode::New;
        view.select_compose_files(std::slice::from_ref(&file));
        view.compose_name = Some("previous".into());
        view.compose_profiles = "production".into();
        view.pick_mode = PickMode::Folder;
        view.select_compose_files(&[folder.path().to_owned()]);
        assert!(view.file_error.is_some());
        assert!(view.compose_source().validate().is_err());
        assert!(view.compose_name.is_none());
        assert!(view.compose_profiles.is_empty());
        view.pick_mode = PickMode::New;
        view.select_compose_files(std::slice::from_ref(&file));
        assert!(view.file_error.is_none());
        assert!(view.compose_source().args().is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn apply_warning_stays_visible_through_later_inventory_refreshes() {
        const CHILD: &str = "SMOL_STUDIO_APPLY_WARNING_TEST";
        // The engine CLI is found on `PATH`, so the test reruns itself with the fake first on it.
        let Some(root) = std::env::var_os(CHILD) else {
            let root = tempfile::tempdir().unwrap();
            let inherited = std::env::var_os("PATH").unwrap_or_default();
            let path =
                std::iter::once(root.path().to_path_buf()).chain(std::env::split_paths(&inherited));
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "docker_ui::project_start_tests::apply_warning_stays_visible_through_later_inventory_refreshes"])
                .env(CHILD, root.path())
                .env("PATH", std::env::join_paths(path).unwrap())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
            return;
        };
        let root = std::path::PathBuf::from(root);
        let docker = root.join("docker");
        crate::test_support::write_executable(
            &docker,
            format!(
                "#!/bin/sh\n[ \"$3 $4\" = 'container ls' ] && echo '{}' || exit 9\n",
                serde_json::json!({"id":"a".repeat(64),"name":"site-web-1","image":"fixture","state":"running","project":"site","service":"web","one_off":"False"})
            ),
        )
        .unwrap();
        std::fs::set_permissions(&docker, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        let runtime = Runtime {
            executable: root.join("smol"),
            state_dir: Some(root.clone()),
        };
        let ctx = egui::Context::default();
        let mut view = DockerView::new(&ctx);
        view.connection = Some(smol_studio::docker_connection::Connection {
            shared_vm: false,
            state: smol_studio::docker_connection::State::Ready,
            terminal_tools_installed: false,
            cli: docker.display().to_string(),
            endpoint: Some("unix:///owned-test/engine.sock".into()),
            engine: None,
            api: None,
            detail: None,
        });
        view.compose = true;
        view.opened = true;
        // Deliver one apply result, then give the worker its channel back for the refresh it starts.
        let (sender, events) = std::sync::mpsc::channel();
        let worker_events = std::mem::replace(&mut view.worker.events, events);
        sender
            .send(smol_studio::docker::Completion {
                action: Action::Compose {
                    source: Default::default(),
                    up: true,
                },
                result: Ok(Output::ComposeApplied {
                    name: "site".into(),
                    warning: Some("/private/tmp/site is outside your home folder.".into()),
                }),
                cancelled: false,
            })
            .unwrap();
        view.logic(&runtime);
        view.worker.events = worker_events;
        let frame = eframe::Frame::_new_kittest();
        let shown = |view: &mut DockerView, title: &str| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while view.pending.is_some() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "refresh did not settle"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
                view.logic(&runtime);
            }
            let mut found = false;
            for _ in 0..2 {
                let mut output = ctx.run_ui(Default::default(), |ui| view.ui(ui, &runtime, &frame));
                output.textures_delta.clear();
                found = output.shapes.iter().any(|shape| {
                    matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text() == title)
                });
            }
            found
        };
        // The apply's own refresh, then one an engine event requests.
        assert!(
            shown(&mut view, "This project needs attention."),
            "{}",
            view.status()
        );
        view.refresh(&runtime);
        assert!(shown(&mut view, "This project needs attention."));
        // An inventory warning shows beside it, not instead of it.
        std::fs::write(root.join("studio-compose-projects.json"), "not json").unwrap();
        view.refresh(&runtime);
        assert!(shown(&mut view, "This project needs attention."));
        assert!(
            shown(
                &mut view,
                "The container engine couldn’t complete this request."
            ),
            "{:?}",
            view.error
        );
    }
}
