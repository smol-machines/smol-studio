mod agents;
mod contexts;
use crate::{
    design::{self, Icon},
    file_picker::FilePicker,
};
use eframe::egui::{self, RichText};
use smol_studio::{
    kubernetes::{self, Action, Cluster, Details, Output},
    runtime::Runtime,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

struct Pending {
    runtime: Runtime,
    action: Action,
    receiver: mpsc::Receiver<Result<Output, String>>,
    cancel: Arc<AtomicBool>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

struct Form {
    name: String,
    cpus: u8,
    memory_mib: u32,
    storage_gib: u64,
}

struct DeployForm {
    cluster: String,
    app: String,
    image: String,
}

struct ImageForm {
    cluster: String,
    images: Arc<[smol_studio::container_run::Image]>,
    selected: Option<String>,
    query: String,
}
impl Default for Form {
    fn default() -> Self {
        Self {
            name: "dev".into(),
            cpus: 2,
            memory_mib: 3072,
            storage_gib: 8,
        }
    }
}

#[derive(Default, PartialEq, Eq)]
enum DetailTab {
    #[default]
    Pods,
    System,
    Networking,
    Storage,
    Images,
}

#[derive(Default)]
pub struct KubernetesView {
    agent: Option<agents::Pending>,
    host_contexts: contexts::View,
    terminal_setup_open: bool,
    runtime: Option<Runtime>,
    clusters: Arc<[Cluster]>,
    details: Option<Arc<Details>>,
    selected: Option<String>,
    pending: Option<Pending>,
    last_refresh: Option<Instant>,
    valid: bool,
    error: Option<String>,
    refresh_error: bool,
    activity: String,
    query: String,
    workload_query: String,
    filter_cluster: String,
    namespace: Option<String>,
    tab: DetailTab,
    create: Option<Form>,
    deploy: Option<DeployForm>,
    delete: Option<String>,
    confirmation: String,
    picker: FilePicker,
    exporting: Option<String>,
    logs: Option<(String, String)>,
    image_form: Option<ImageForm>,
    image_notice: Option<(String, String)>,
}

impl KubernetesView {
    pub fn context_menu(&self, enabled: bool) -> crate::desktop_menu::model::ContextMenu {
        self.host_contexts.menu(enabled && !self.mutating())
    }
    pub fn refresh_contexts(&mut self, ctx: &egui::Context) {
        self.host_contexts.refresh(ctx);
    }
    pub fn select_context(
        &mut self,
        ctx: &egui::Context,
        selection: smol_studio::kubeconfig::Selection,
    ) {
        if !self.mutating() {
            self.host_contexts.select(ctx, selection);
        }
    }
    pub fn take_context_failure(&mut self) -> bool {
        let failed = self.host_contexts.take_menu_failure();
        if failed {
            self.terminal_setup_open = true;
        }
        failed
    }

    pub fn mutating(&self) -> bool {
        self.agent_progress_active()
            || self.host_contexts.mutating()
            || self.pending.as_ref().is_some_and(|p| p.action.mutating())
    }
    pub fn modal_open(&self) -> bool {
        self.deploy.is_some()
            || self.create.is_some()
            || self.delete.is_some()
            || self.picker.is_open()
            || self.image_form.is_some()
    }
    pub fn status(&self) -> &str {
        self.pending
            .as_ref()
            .map(|p| p.action.label())
            .unwrap_or(&self.activity)
    }

    pub(crate) fn cluster_names(&self) -> impl Iterator<Item = &str> {
        self.clusters.iter().map(|cluster| cluster.name.as_str())
    }

    /// Selects a cluster as clicking its row does.
    pub(crate) fn open_cluster(&mut self, ctx: &egui::Context, runtime: &Runtime, name: &str) {
        if self.foreground_available()
            && self.selected.as_deref() != Some(name)
            && self.clusters.iter().any(|cluster| cluster.name == name)
        {
            self.selected = Some(name.into());
            self.details = None;
            self.submit(
                ctx,
                runtime,
                Action::Refresh {
                    selected: self.selected.clone(),
                },
            );
        }
    }

    fn foreground_available(&self) -> bool {
        self.agent.is_none()
            && self
                .pending
                .as_ref()
                .is_none_or(|p| matches!(p.action, Action::Refresh { .. }))
    }

    fn can_create(&self) -> bool {
        self.valid && self.foreground_available() && !self.host_contexts.mutating()
    }

    fn submit(&mut self, ctx: &egui::Context, runtime: &Runtime, action: Action) {
        if !self.foreground_available() || self.host_contexts.mutating() {
            return;
        }
        // A slow observer must not block a user's lifecycle command. Cancelling
        // this read drops its result and leaves cluster state untouched.
        self.pending = None;
        let (sender, receiver) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let worker_runtime = runtime.clone();
        let worker_action = action.clone();
        let repaint = ctx.clone();
        if !matches!(action, Action::Refresh { .. }) {
            self.error = None;
            self.refresh_error = false;
        }
        if action.mutating() {
            self.valid = false;
        }
        self.pending = Some(Pending {
            runtime: runtime.clone(),
            action,
            receiver,
            cancel,
        });
        std::thread::spawn(move || {
            let result = kubernetes::execute(&worker_runtime, &worker_action, &worker_cancel);
            let _ = sender.send(result);
            repaint.request_repaint();
        });
    }

    pub fn logic(&mut self, ctx: &egui::Context, runtime: &Runtime, visible: bool) {
        self.poll_agent(ctx, runtime);
        self.host_contexts
            .logic(ctx, visible && self.terminal_setup_open);
        if self.runtime.as_ref() != Some(runtime) && !self.mutating() {
            self.pending = None;
            self.runtime = Some(runtime.clone());
            self.filter_cluster.clear();
            self.clusters = Arc::default();
            self.details = None;
            self.selected = None;
            self.last_refresh = None;
            self.valid = false;
            self.error = None;
            self.refresh_error = false;
            self.activity.clear();
            self.create = None;
            self.deploy = None;
            self.delete = None;
            self.logs = None;
            self.image_form = None;
            self.image_notice = None;
        }
        let completed = self
            .pending
            .as_ref()
            .and_then(|p| match p.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(
                    "The Kubernetes worker stopped unexpectedly; refresh before retrying.".into(),
                )),
                Err(mpsc::TryRecvError::Empty) => None,
            });
        if let Some(result) = completed {
            let pending = self.pending.take().unwrap();
            if pending.runtime == *runtime {
                self.last_refresh = Some(Instant::now());
                let result = match result {
                    Ok(Output::ChangedWithWarning(warning)) => {
                        self.error = Some(warning);
                        self.refresh_error = false;
                        Ok(Output::Changed(None))
                    }
                    result => result,
                };
                match result {
                    Ok(Output::ChangedWithWarning(_)) => unreachable!("normalized above"),
                    Ok(Output::HostAccess(snapshot)) => {
                        self.activity =
                            format!("{} is ready for kubectl and host tools", snapshot.current);
                        self.host_contexts.registered(snapshot);
                        self.last_refresh = None;
                    }
                    Ok(Output::LocalImages(images)) => {
                        if let Some(form) = &mut self.image_form {
                            form.images = images.into();
                        }
                        self.activity = "Local images loaded".into();
                    }
                    Ok(Output::ImageImported { tags }) => {
                        if let Some(form) = self.image_form.take() {
                            self.image_notice = Some((
                                form.cluster,
                                format!("Image available: {}", tags.join(", ")),
                            ));
                        }
                        self.activity = "Image available in Kubernetes".into();
                        self.last_refresh = None;
                    }
                    Ok(Output::Snapshot { clusters, details }) => {
                        if self.refresh_error {
                            self.error = None;
                            self.refresh_error = false;
                        }
                        self.selected = details.as_ref().map(|d| d.cluster.name.clone());
                        self.clusters = clusters.into();
                        self.details = details.map(Arc::from);
                        self.valid = true;
                        self.activity = "Clusters up to date".into();
                    }
                    Ok(Output::Changed(contexts)) => {
                        if let Some(snapshot) = contexts {
                            self.host_contexts.registered(snapshot);
                        }
                        match &pending.action {
                            Action::Create { name, .. } => {
                                self.selected = Some(name.clone());
                                self.create = None;
                            }
                            Action::Deploy { .. } => {
                                self.deploy = None;
                                self.tab = DetailTab::Pods;
                                self.namespace = None;
                                self.workload_query.clear();
                            }
                            Action::Delete(_) => {
                                self.selected = None;
                                self.delete = None;
                            }
                            _ => {}
                        }
                        self.activity = if matches!(pending.action, Action::Export { .. }) {
                            "Kubeconfig saved"
                        } else {
                            "Cluster updated"
                        }
                        .into();
                        self.last_refresh = None;
                    }
                    Ok(Output::Logs(text)) => {
                        let title = match &pending.action {
                            Action::Logs {
                                workload: Some((namespace, pod, container)),
                                ..
                            } => format!("{namespace}/{pod} · {container}"),
                            Action::Logs { name, .. } => format!("{name} · Server logs"),
                            _ => "Kubernetes logs".into(),
                        };
                        self.logs = Some((title, text));
                        self.activity = "Logs loaded".into();
                    }
                    Err(error) => {
                        if let Action::Create { name, .. } = &pending.action
                            && (pending.cancel.load(Ordering::Acquire)
                                || error.contains("retained"))
                        {
                            self.create = None;
                            self.selected = Some(name.clone());
                            self.last_refresh = None;
                        }
                        // Background observations may recover independently of a
                        // failed user action; retain that action's error until
                        // the user retries or dismisses it.
                        let refresh = matches!(pending.action, Action::Refresh { .. });
                        if !refresh || self.error.is_none() || self.refresh_error {
                            self.error = Some(error);
                            self.refresh_error = refresh;
                        }
                        self.valid = false;
                        self.activity = "Kubernetes needs attention".into();
                    }
                }
            }
        }
        if let Some(selection) = self.picker.poll(ctx)
            && let (Some(name), Some(files)) = (self.exporting.take(), selection)
            && let Some(file) = files.first()
        {
            self.submit(
                ctx,
                runtime,
                Action::Export {
                    name,
                    path: file.path().to_owned(),
                },
            );
        }
        let interval = if self.error.is_some() {
            Duration::from_secs(30)
        } else {
            Duration::from_secs(5)
        };
        if visible
            && self.pending.is_none()
            && !self.modal_open()
            && self.logs.is_none()
            && !egui::Popup::is_any_open(ctx)
            && self
                .last_refresh
                .is_none_or(|last| last.elapsed() >= interval)
        {
            self.submit(
                ctx,
                runtime,
                Action::Refresh {
                    selected: self.selected.clone(),
                },
            );
        }
        if visible {
            ctx.request_repaint_after(interval);
        }
    }

    /// Returns whether the user requested the runtime settings dialog.
    pub fn ui(&mut self, ui: &mut egui::Ui, runtime: &Runtime, frame: &eframe::Frame) -> bool {
        let ctx = ui.ctx().clone();
        let mut open_settings = false;
        egui::Panel::top("kubernetes-heading")
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).base)
                    .inner_margin(design::HEADER_MARGIN),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    design::resource_heading(ui, Icon::Kubernetes, "Kubernetes", "Local clusters");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(self.can_create(), design::primary(ui, "New cluster"))
                            .clicked()
                        {
                            self.pending = None;
                            self.create = Some(Form::default());
                            self.error = None;
                        }
                        if ui
                            .add_enabled(self.foreground_available(), egui::Button::new("Refresh"))
                            .clicked()
                        {
                            self.submit(
                                &ctx,
                                runtime,
                                Action::Refresh {
                                    selected: self.selected.clone(),
                                },
                            );
                        }
                        ui.toggle_value(&mut self.terminal_setup_open, "Command-line tools");
                        if self.pending.is_some() {
                            ui.spinner();
                        }
                    });
                });
                if self.agent_progress_active() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(&self.activity);
                        if ui.button("Stop operation").clicked() {
                            self.stop_agent();
                        }
                    });
                }
                if self.terminal_setup_open {
                    ui.separator();
                    ui.label("Choose where kubectl sends commands from this computer.");
                    ui.add_enabled_ui(!self.mutating(), |ui| self.host_contexts.ui(ui));
                    if let Some(details) = self.details.clone().filter(|d| d.cluster.ready()) {
                        let name = &details.cluster.name;
                        let enabled = self.valid && self.foreground_available() && !self.mutating();
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add_enabled(
                                    enabled,
                                    egui::Button::new(format!("Use {name} in terminal")),
                                )
                                .clicked()
                            {
                                self.submit(&ctx, runtime, Action::UseWithKubectl(name.clone()));
                            }
                            if ui
                                .add_enabled(enabled, egui::Button::new("Export connection file"))
                                .on_hover_text("Save this cluster’s kubeconfig.")
                                .clicked()
                            {
                                self.exporting = Some(name.clone());
                                self.picker.open_file(
                                    frame,
                                    Some(&format!("smol-{name}.kubeconfig")),
                                    &ctx,
                                );
                            }
                        });
                    }
                }
            });
        egui::Panel::left("kubernetes-clusters")
            .resizable(true)
            .default_size(240.0)
            .min_size(220.0)
            .max_size(360.0)
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).surface)
                    .inner_margin(design::LIST_MARGIN),
            )
            .show(ui, |ui| {
                design::workspace_search(ui, &mut self.query, "Search clusters…");
                ui.add_space(12.0);
                let query = self.query.to_lowercase();
                let edge = design::reach_panel_edge(ui, design::LIST_MARGIN);
                egui::ScrollArea::vertical()
                    .id_salt("cluster-list")
                    .auto_shrink([false, false])
                    .content_margin(edge)
                    .show(ui, |ui| {
                        let clusters = self.clusters.clone();
                        let mut visible = clusters
                            .iter()
                            .filter(|c| c.name.to_lowercase().contains(&query))
                            .peekable();
                        if visible.peek().is_none() && !query.is_empty() {
                            ui.label("No matching clusters");
                        }
                        for cluster in visible {
                            ui.add_enabled_ui(self.foreground_available(), |ui| {
                                let selected = self.selected.as_ref() == Some(&cluster.name);
                                if design::resource_row(
                                    ui,
                                    selected,
                                    &cluster.name,
                                    &cluster.version,
                                    &cluster.phase,
                                    Icon::Kubernetes,
                                )
                                .clicked()
                                {
                                    self.open_cluster(&ctx, runtime, &cluster.name);
                                }
                            });
                        }
                    });
            });
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).base)
                    .inner_margin(design::PAGE_MARGIN),
            )
            .show(ui, |ui| {
                if let Some(error) = &self.error {
                    ui.colored_label(design::palette(ui).red, error);
                    ui.add_space(12.0);
                }
                if let Some(details) = self.details.clone() {
                    self.details_ui(ui, runtime, &details);
                } else if !self.valid {
                    ui.add_space(70.0);
                    if self.error.is_some() {
                        design::empty_state(
                            ui,
                            Icon::Kubernetes,
                            "Kubernetes is unavailable",
                            "Check the selected runtime.",
                        );
                        ui.add_space(16.0);
                        open_settings = ui.button("Runtime settings").clicked();
                        ui.collapsing("Connection details", |ui| {
                            ui.label("Runtime used by Studio");
                            ui.monospace(runtime.executable.display().to_string());
                        });
                    } else {
                        design::empty_state(
                            ui,
                            Icon::Kubernetes,
                            "Loading clusters",
                            "Reading local cluster status…",
                        );
                        ui.spinner();
                    }
                } else if !self.clusters.is_empty() {
                    ui.label("Loading cluster details…");
                } else {
                    ui.add_space(70.0);
                    design::empty_state(
                        ui,
                        Icon::Kubernetes,
                        "No local clusters",
                        "A cluster runs your apps together on a dedicated Smol machine.",
                    );
                    ui.add_space(16.0);
                    if ui
                        .add_enabled(self.can_create(), design::primary(ui, "Create cluster"))
                        .clicked()
                    {
                        self.pending = None;
                        self.create = Some(Form::default());
                        self.error = None;
                    }
                }
            });
        self.dialogs(&ctx, runtime);
        open_settings
    }

    fn details_ui(&mut self, ui: &mut egui::Ui, runtime: &Runtime, details: &Details) {
        let ctx = ui.ctx().clone();
        let cluster = &details.cluster;
        if self.filter_cluster != cluster.name {
            self.filter_cluster.clone_from(&cluster.name);
            self.namespace = None;
            self.workload_query.clear();
            self.tab = DetailTab::Pods;
        }
        design::resource_heading(
            ui,
            Icon::Kubernetes,
            &cluster.name,
            &format!(
                "{} · {} · Machine: {}",
                cluster.version, cluster.phase, cluster.machine
            ),
        );
        ui.add_space(16.0);
        let enabled = self.foreground_available() && self.valid && !self.host_contexts.mutating();
        ui.horizontal_wrapped(|ui| {
            if cluster.ready()
                && ui
                    .add_enabled(enabled, design::primary(ui, "Deploy app"))
                    .clicked()
            {
                self.pending = None;
                self.error = None;
                self.deploy = Some(DeployForm {
                    cluster: cluster.name.clone(),
                    app: String::new(),
                    image: String::new(),
                });
            }
            if cluster.can_start()
                && ui
                    .add_enabled(enabled, egui::Button::new("Start"))
                    .clicked()
            {
                self.submit(&ctx, runtime, Action::Start(cluster.name.clone()));
            }
            if cluster.phase != "stopped"
                && ui.add_enabled(enabled, egui::Button::new("Stop")).clicked()
            {
                self.submit(&ctx, runtime, Action::Stop(cluster.name.clone()));
            }
            ui.menu_button("Actions", |ui| {
                if ui
                    .add_enabled(
                        enabled && cluster.phase != "stopped",
                        egui::Button::new("Server logs"),
                    )
                    .clicked()
                {
                    ui.close();
                    self.submit(
                        &ctx,
                        runtime,
                        Action::Logs {
                            name: cluster.name.clone(),
                            workload: None,
                        },
                    );
                }
                if ui
                    .add_enabled(enabled, egui::Button::new("Delete"))
                    .clicked()
                {
                    ui.close();
                    self.delete = Some(cluster.name.clone());
                    self.confirmation.clear();
                    self.error = None;
                }
            });
        });
        ui.add_space(16.0);
        if details
            .local_images
            .as_ref()
            .is_some_and(|images| images.mode == kubernetes::ImageMode::RestartRequired)
            && ui
                .link("Restart needed for automatic local images")
                .clicked()
        {
            self.tab = DetailTab::Images;
        }
        if let Some((name, message)) = &self.image_notice
            && name == &cluster.name
        {
            ui.colored_label(design::palette(ui).green, message);

            ui.add_space(12.0);
        }
        if cluster.ready() {
            if let Some(address) = cluster.endpoints.get("http") {
                ui.horizontal_wrapped(|ui| {
                    ui.label("App ingress");
                    ui.hyperlink_to(address, address);
                    if design::small_button(ui, "Copy URL").clicked() {
                        ctx.copy_text(address.clone());
                    }
                });
            }
        } else {
            if cluster.phase == "stopped" {
                ui.label("Start the cluster to view workloads.");
            } else {
                ui.label("Cluster is not ready");
            }
            ui.add_space(16.0);
            local_images_ui(ui, details, self.valid);
            return;
        }
        ui.add_space(20.0);
        let system_count = details
            .workloads
            .iter()
            .filter(|p| p.namespace == "kube-system")
            .count();
        ui.horizontal_wrapped(|ui| {
            for (tab, label) in [
                (DetailTab::Pods, "App pods"),
                (DetailTab::System, "System pods"),
                (DetailTab::Networking, "Networking"),
                (DetailTab::Storage, "Storage"),
                (DetailTab::Images, "Local images"),
            ] {
                let title = match tab {
                    DetailTab::System if details.resources_error.is_none() => {
                        format!("{label} ({system_count})")
                    }
                    DetailTab::Pods if details.resources_error.is_none() => {
                        format!("{label} ({})", details.workloads.len() - system_count)
                    }
                    _ => label.into(),
                };
                if design::tab(ui, self.tab == tab, &title).clicked() {
                    self.workload_query.clear();
                    if tab == DetailTab::Pods && self.namespace.as_deref() == Some("kube-system") {
                        self.namespace = None;
                    }
                    self.tab = tab;
                }
            }
        });
        ui.separator();
        if self.tab == DetailTab::Images {
            if ui
                .add_enabled(
                    enabled && cluster.ready(),
                    egui::Button::new("Import image"),
                )
                .clicked()
            {
                self.image_form = Some(ImageForm {
                    cluster: cluster.name.clone(),
                    images: Arc::default(),
                    selected: None,
                    query: String::new(),
                });
                self.submit(&ctx, runtime, Action::LocalImages);
            }
            local_images_ui(ui, details, self.valid);
            return;
        }
        if let Some(error) = &details.resources_error {
            ui.colored_label(
                design::palette(ui).red,
                "Workload details could not be loaded.",
            );
            ui.label(error);
            return;
        }
        if self.tab == DetailTab::System {
            ui.label("Kubernetes runs these pods to operate the cluster.");
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.label("Namespace");
                egui::ComboBox::from_id_salt("workload-namespace")
                    .selected_text(self.namespace.as_deref().unwrap_or("All namespaces"))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.namespace, None, "All namespaces");
                        let namespaces = details
                            .workloads
                            .iter()
                            .map(|p| p.namespace.as_str())
                            .chain(details.resources.iter().map(|r| r.namespace.as_str()))
                            .collect::<std::collections::BTreeSet<_>>();
                        for ns in namespaces {
                            if self.tab == DetailTab::Pods && ns == "kube-system" {
                                continue;
                            }
                            ui.selectable_value(&mut self.namespace, Some(ns.to_owned()), ns);
                        }
                    });
            });
        }
        design::workspace_search(ui, &mut self.workload_query, "Filter by name…");
        ui.add_space(8.0);
        let query = self.workload_query.trim().to_lowercase();
        let namespace = if self.tab == DetailTab::System {
            None
        } else {
            self.namespace.clone()
        };
        let matches = |ns: &str, name: &str| {
            namespace.as_deref().is_none_or(|selected| selected == ns)
                && name.to_lowercase().contains(&query)
        };
        let system = self.tab == DetailTab::System;
        let pods = details
            .workloads
            .iter()
            .filter(|p| (p.namespace == "kube-system") == system)
            .filter(|p| matches(&p.namespace, &p.name));
        let storage = self.tab == DetailTab::Storage;
        let resources = details.resources.iter().filter(|r| {
            (r.kind == "PersistentVolumeClaim") == storage && matches(&r.namespace, &r.name)
        });
        let empty = match self.tab {
            DetailTab::Pods | DetailTab::System => pods.clone().next().is_none(),
            _ => resources.clone().next().is_none(),
        };
        if empty {
            ui.label(if !query.is_empty() {
                "No matching resources"
            } else {
                match self.tab {
                    DetailTab::Pods if namespace.is_some() => "No app pods in this namespace",
                    DetailTab::Pods => {
                        "No app pods yet. Deploy an image to run it in this cluster."
                    }
                    DetailTab::System => "No system pods",
                    DetailTab::Storage => "No volume claims",
                    _ => "No services or ingresses",
                }
            });
            return;
        }
        let name_width = (ui.available_width() - 310.0).clamp(180.0, 320.0);
        let edge = design::reach_panel_edge(ui, design::PAGE_MARGIN);
        egui::ScrollArea::both()
            .id_salt("kubernetes-resources")
            .auto_shrink([false, false])
            .content_margin(edge)
            .show(ui, |ui| {
                if !matches!(self.tab, DetailTab::Pods | DetailTab::System) {
                    egui::Grid::new("kubernetes-services")
                        .striped(true)
                        .spacing([16.0, 12.0])
                        .show(ui, |ui| {
                            for heading in ["Resource", "Kind", "Status"] {
                                ui.strong(heading);
                            }
                            ui.end_row();
                            for resource in resources {
                                resource_identity(
                                    ui,
                                    &resource.name,
                                    &resource.namespace,
                                    name_width,
                                );
                                ui.label(match resource.kind.as_str() {
                                    "PersistentVolumeClaim" => "Volume claim",
                                    other => other,
                                });
                                ui.add_sized(
                                    [240.0, 20.0],
                                    egui::Label::new(&resource.summary).truncate(),
                                )
                                .on_hover_text(&resource.summary);
                                ui.end_row();
                            }
                        });
                } else {
                    egui::Grid::new("kubernetes-pods")
                        .striped(true)
                        .spacing([16.0, 12.0])
                        .show(ui, |ui| {
                            for heading in [
                                if system { "Purpose / Pod" } else { "Pod" },
                                "Status",
                                "Ready",
                                "Restarts",
                                "Logs",
                            ] {
                                ui.strong(heading);
                            }
                            ui.end_row();
                            for pod in pods {
                                if system && !pod.description.is_empty() {
                                    resource_identity(ui, &pod.description, &pod.name, name_width);
                                } else {
                                    resource_identity(
                                        ui,
                                        &pod.name,
                                        &format!("{} · {}", pod.namespace, pod.description),
                                        name_width,
                                    );
                                }
                                let color = match pod.phase.as_str() {
                                    "Running" if pod.ready == pod.containers.len() => {
                                        design::palette(ui).green
                                    }
                                    "Running" | "Pending" | "ContainerCreating" | "Succeeded" => {
                                        design::palette(ui).muted
                                    }
                                    _ => design::palette(ui).red,
                                };
                                ui.add_sized(
                                    [110.0, 20.0],
                                    egui::Label::new(
                                        RichText::new(if pod.phase == "Succeeded" {
                                            "Completed"
                                        } else {
                                            &pod.phase
                                        })
                                        .color(color),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(&pod.phase);
                                ui.label(format!("{}/{}", pod.ready, pod.containers.len()));
                                ui.label(pod.restarts.to_string());
                                let mut selected_container = None;
                                ui.add_enabled_ui(enabled, |ui| {
                                    if pod.containers.len() == 1 {
                                        if design::small_button(ui, "Logs").clicked() {
                                            selected_container = pod.containers.first().cloned();
                                        }
                                    } else {
                                        ui.menu_button("Logs", |ui| {
                                            for container in &pod.containers {
                                                if ui.button(container).clicked() {
                                                    selected_container = Some(container.clone());
                                                    ui.close();
                                                }
                                            }
                                        });
                                    }
                                });
                                if let Some(container) = selected_container {
                                    self.submit(
                                        &ctx,
                                        runtime,
                                        Action::Logs {
                                            name: cluster.name.clone(),
                                            workload: Some((
                                                pod.namespace.clone(),
                                                pod.name.clone(),
                                                container,
                                            )),
                                        },
                                    );
                                }
                                ui.end_row();
                            }
                        });
                }
            });
    }

    fn dialogs(&mut self, ctx: &egui::Context, runtime: &Runtime) {
        if let Some(mut form) = self.image_form.take() {
            let mut close = false;
            let mut action = None;
            let busy = self.pending.is_some();
            egui::Modal::new(egui::Id::unique("kubernetes-local-image"))
                .frame(design::card(ctx).inner_margin(20))
                .show(ctx, |ui| {
                    ui.set_width((ctx.content_rect().width() - 80.0).clamp(280.0, 480.0));
                    ui.label(design::heading("Use a local image", 20.0));
                    ui.label(format!("Send a Smol image and its tags to {} without pushing to a registry.", form.cluster));
                    ui.add_space(12.0);
                    design::workspace_search(ui, &mut form.query, "Search images…");
                    ui.add_space(8.0);
                    let query = form.query.to_lowercase();
                    egui::ScrollArea::vertical()
                        .id_salt("kubernetes-image-picker")
                        .max_height((ctx.content_rect().height() - 400.0).clamp(80.0, 220.0))
                        .show(ui, |ui| {
                        let mut matches = 0;
                        for image in form.images.iter().filter(|image| image.label.to_lowercase().contains(&query)) {
                            matches += 1;
                            let button = egui::Button::selectable(form.selected.as_ref() == Some(&image.id), &image.label)
                                .truncate()
                                .min_size(egui::vec2(ui.available_width(), 32.0));
                            if ui.add_enabled(!busy && !image.label.starts_with("Untagged ·"), button)
                                .on_hover_text(&image.label).clicked() {
                                form.selected = Some(image.id.clone());
                            }
                        }
                        if form.images.is_empty() && !busy {
                            ui.label("No local images. Build or pull an image using the Smol Docker context first.");
                        } else if matches == 0 && !busy {
                            ui.label("No images match your search.");
                        }
                    });
                    ui.add_space(12.0);
                    ui.label("Existing pods keep running. Use imagePullPolicy: IfNotPresent or Never, and send the image again after rebuilding.");
                    if let Some(error) = &self.error {
                        egui::ScrollArea::vertical().id_salt("kubernetes-image-error").max_height(64.0).show(ui, |ui| {
                            ui.colored_label(design::palette(ui).red, error);
                        });
                    }
                    if busy { ui.horizontal(|ui| { ui.spinner(); ui.label(self.status()); }); }
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!busy && form.selected.is_some(), design::primary(ui,"Send to cluster")).clicked() {
                            action = Some(Action::ImportImage { name: form.cluster.clone(), image_id: form.selected.clone().unwrap() });
                        }
                        if ui.add_enabled(!busy,egui::Button::new("Close")).clicked() { close = true; self.last_refresh = None; }
                        if let Some(pending) = &self.pending
                            && matches!(pending.action, Action::ImportImage { .. })
                            && ui.add_enabled(!pending.cancel.load(Ordering::Acquire),egui::Button::new("Stop import")).clicked() {
                            pending.cancel.store(true,Ordering::Release);
                        }
                    });
                });
            if !close {
                self.image_form = Some(form);
            }
            if let Some(action) = action {
                self.submit(ctx, runtime, action);
            }
        }
        if let Some(mut form) = self.deploy.take() {
            let mut close = false;
            let busy = self.pending.is_some();
            egui::Modal::new(egui::Id::unique("deploy-cluster-app"))
                .frame(design::card(ctx).inner_margin(20))
                .show(ctx, |ui| {
                    ui.set_width(ui.ctx().content_rect().width().min(440.0) - 40.0);
                    ui.label(design::heading("Deploy app", 20.0));
                    ui.label(format!("Cluster: {} · Namespace: default", form.cluster));
                    ui.add_space(10.0);
                    ui.add_enabled_ui(!busy, |ui| {
                        ui.label("App name");
                        ui.add(
                            egui::TextEdit::singleline(&mut form.app)
                                .hint_text("web")
                                .desired_width(f32::INFINITY),
                        );
                        ui.label("Container image");
                        ui.add(
                            egui::TextEdit::singleline(&mut form.image)
                                .hint_text("nginx:alpine")
                                .desired_width(f32::INFINITY),
                        );
                        if let Some(images) =
                            self.details.as_ref().and_then(|d| d.local_images.as_ref())
                        {
                            let mut ready = images
                                .images
                                .iter()
                                .filter(|i| i.state == kubernetes::ImageState::Ready)
                                .peekable();
                            if ready.peek().is_some() {
                                egui::ComboBox::from_id_salt("deploy-local-image")
                                    .selected_text("Choose a local image")
                                    .show_ui(ui, |ui| {
                                        for i in ready {
                                            ui.selectable_value(
                                                &mut form.image,
                                                i.tag.clone(),
                                                &i.tag,
                                            );
                                        }
                                    });
                            }
                        }
                    });
                    let app = form.app.trim();
                    let image = form.image.trim();
                    let valid = kubernetes::cluster_name(app)
                        .and_then(|_| smol_studio::storage::validate_reference(image));
                    if !app.is_empty()
                        && !image.is_empty()
                        && let Err(e) = &valid
                    {
                        ui.label(e);
                    }
                    if let Some(err) = &self.error {
                        ui.colored_label(design::palette(ui).red, err);
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!busy && valid.is_ok(), design::primary(ui, "Deploy"))
                            .clicked()
                        {
                            self.submit(
                                ctx,
                                runtime,
                                Action::Deploy {
                                    cluster: form.cluster.clone(),
                                    app: app.into(),
                                    image: image.into(),
                                },
                            );
                        }
                        if ui.add_enabled(!busy, egui::Button::new("Cancel")).clicked() {
                            close = true;
                            self.error = None;
                            self.last_refresh = None;
                        }
                        if busy {
                            ui.spinner();
                        }
                    });
                });
            if !close {
                self.deploy = Some(form);
            }
        }
        if let Some(mut form) = self.create.take() {
            let mut close = false;
            let mut action = None;
            egui::Modal::new(egui::Id::unique("create-kubernetes"))
                .frame(design::card(ctx).inner_margin(20))
                .show(ctx, |ui| {
                    ui.set_width(420.0);
                    ui.label(design::heading("New Kubernetes cluster", 20.0));
                    ui.add_space(12.0);
                    ui.add_enabled_ui(self.pending.is_none(), |ui| {
                        ui.label("Name");
                        ui.add(
                            egui::TextEdit::singleline(&mut form.name).desired_width(f32::INFINITY),
                        );
                        ui.add_space(12.0);
                        egui::Grid::new("cluster-resources-form")
                            .spacing([24.0, 10.0])
                            .show(ui, |ui| {
                                ui.label("CPUs");
                                ui.add(egui::DragValue::new(&mut form.cpus).range(2..=64));
                                ui.end_row();
                                ui.label("Memory (MiB)");
                                ui.add(
                                    egui::DragValue::new(&mut form.memory_mib)
                                        .range(2048..=65536)
                                        .speed(256),
                                );
                                ui.end_row();
                                ui.label("Storage (GiB)");
                                ui.add(egui::DragValue::new(&mut form.storage_gib).range(4..=1024));
                                ui.end_row();
                            });
                    });
                    ui.add_space(12.0);
                    ui.label("Each cluster runs on its own Smol machine. Apps in the cluster share its CPU, memory and storage.");
                    let valid = kubernetes::cluster_name(&form.name);
                    if let Err(error) = &valid {
                        ui.colored_label(design::palette(ui).red, error);
                    }
                    if let Some(error) = &self.error {
                        ui.colored_label(design::palette(ui).red, error);
                    }
                    if self.pending.is_some() {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(self.status());
                        });
                    }
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                self.pending.is_none() && valid.is_ok(),
                                design::primary(ui, "Create cluster"),
                            )
                            .clicked()
                        {
                            action = Some(Action::Create {
                                name: form.name.clone(),
                                cpus: form.cpus,
                                memory_mib: form.memory_mib,
                                storage_gib: form.storage_gib,
                            });
                        }
                        if ui
                            .add_enabled(self.pending.is_none(), egui::Button::new("Cancel"))
                            .clicked()
                        {
                            close = true;
                        }
                        if let Some(pending) = &self.pending
                            && ui
                                .add_enabled(
                                    !pending.cancel.load(Ordering::Acquire),
                                    egui::Button::new("Cancel setup"),
                                )
                                .clicked()
                        {
                            pending.cancel.store(true, Ordering::Release);
                        }
                    });
                });
            if !close {
                self.create = Some(form);
            }
            if let Some(action) = action {
                self.submit(ctx, runtime, action);
            }
        }
        if let Some(name) = self.delete.clone() {
            egui::Modal::new(egui::Id::unique("delete-kubernetes")).frame(design::card(ctx).inner_margin(20)).show(ctx, |ui| {
                ui.set_width(420.0); ui.label(design::heading("Delete cluster?",20.0));
                ui.label(format!("This permanently removes {name}, its workloads and all persistent volumes. Type the cluster name to confirm."));
                ui.text_edit_singleline(&mut self.confirmation);
                if let Some(error) = &self.error { ui.colored_label(design::palette(ui).red,error); }
                ui.horizontal(|ui| {
                    if ui.add_enabled(self.pending.is_none() && self.confirmation == name, egui::Button::new(RichText::new("Delete cluster").color(design::on_fill(design::palette(ui).danger_fill))).fill(design::palette(ui).danger_fill)).clicked() {
                        self.submit(ctx,runtime,Action::Delete(name.clone()));
                    }
                    if ui.add_enabled(self.pending.is_none(),egui::Button::new("Cancel")).clicked() { self.delete = None; }
                });
            });
        }
        if let Some((title, text)) = &self.logs {
            let mut open = true;
            egui::Window::new(title)
                .open(&mut open)
                .default_size([800.0, 480.0])
                .show(ctx, |ui| {
                    if ui.button("Copy logs").clicked() {
                        ctx.copy_text(text.clone());
                    }
                    egui::ScrollArea::both().show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(text).monospace()).selectable(true));
                    });
                });
            if !open {
                self.logs = None;
            }
        }
    }
}

fn resource_identity(ui: &mut egui::Ui, name: &str, namespace: &str, width: f32) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, 36.0),
        egui::Layout::top_down(egui::Align::LEFT),
        |ui| {
            ui.add(egui::Label::new(name).truncate())
                .on_hover_text(name);
            ui.add(
                egui::Label::new(
                    RichText::new(namespace)
                        .small()
                        .color(design::palette(ui).muted),
                )
                .truncate(),
            )
            .on_hover_text(namespace);
        },
    );
}

fn local_images_ui(ui: &mut egui::Ui, details: &Details, fresh: bool) {
    use kubernetes::{ImageMode, ImageState};
    let Some(snapshot) = &details.local_images else {
        if let Some(error) = &details.images_error {
            ui.label(
                RichText::new("Local images unavailable")
                    .small()
                    .color(design::palette(ui).muted),
            );
            ui.label(error);
        }
        return;
    };
    if let Some(error) = &details.images_error {
        ui.label(error);
    }
    let ready = snapshot
        .images
        .iter()
        .filter(|image| image.state == ImageState::Ready)
        .count();
    let heading = match snapshot.mode {
        ImageMode::Automatic => format!(
            "Local images · {ready} of {} tags ready",
            snapshot.images.len()
        ),
        ImageMode::RestartRequired => "Local images · restart needed for automatic imports".into(),
        ImageMode::Stopped => "Local images · cluster stopped".into(),
        ImageMode::Paused => "Local images · cluster paused".into(),
        ImageMode::Unavailable => "Local images · availability not checked".into(),
    };
    ui.strong(heading);
    ui.add_space(8.0);
    ui.scope(|ui| {
            if !fresh { ui.label("Showing the last image snapshot."); }
            match snapshot.mode {
                ImageMode::Automatic => {
                    ui.label("Tagged builds from the shared Docker workspace sync automatically. Deploy app waits for the matching build.");
                    ui.horizontal_wrapped(|ui| {
                        let command = "docker --context smol build -t my-app:dev .".to_owned();
                        ui.code(&command);
                        if design::small_button(ui, "Copy").clicked() { ui.ctx().copy_text(command); }
                    });
                }
                ImageMode::RestartRequired => {
                    ui.label("Stop this cluster, then start it to enable automatic imports. Workloads and volumes stay on disk; running pods will be interrupted.");
                }
                ImageMode::Stopped => { ui.label("Start the cluster to import local builds and check which image tags are ready."); }
                ImageMode::Paused => { ui.label("Resume the backing machine to check image availability."); }
                ImageMode::Unavailable => { ui.label("Start the cluster to check image availability."); }
            }
            ui.label(RichText::new("Use IfNotPresent or Never for local image tags.")
                .small().color(design::palette(ui).muted));
            if snapshot.images.is_empty() {
                ui.add_space(8.0);
                ui.label("No tagged local images yet.");
                return;
            }
            ui.add_space(8.0);
            egui::ScrollArea::vertical().max_height((ui.available_height() - 32.0).max(56.0))
                .id_salt(("cluster-local-images", &details.cluster.name))
                .show_rows(ui, 28.0, snapshot.images.len(), |ui, rows| {
                    for image in &snapshot.images[rows] {
                        ui.horizontal(|ui| {
                            let width = (ui.available_width() - 160.0).max(100.0);
                            ui.allocate_ui_with_layout(egui::vec2(width, 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.set_min_width(width);
                                ui.add(egui::Label::new(&image.tag).truncate())
                                    .on_hover_text(format!("{}\n{}", image.tag, image.id));
                            });
                            let color = if fresh && image.state == ImageState::Ready {
                                design::palette(ui).green
                            } else { design::palette(ui).muted };
                            ui.label(RichText::new(image.state.label()).color(color));
                        });
                    }
                });
            if snapshot.images.iter().any(|image| image.state == ImageState::NotShared) {
                ui.label("Images without a shared archive can be sent with Import image…");
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_connections_are_optional_when_browsing_a_cluster() {
        let ctx = egui::Context::default();
        let mut view = KubernetesView {
            valid: true,
            details: Some(Arc::new(Details {
                cluster: Cluster {
                    name: "dev".into(),
                    machine: "dev".into(),
                    version: "v1".into(),
                    phase: "ready".into(),
                    endpoints: Default::default(),
                },
                workloads: vec![],
                resources: vec![],
                resources_error: None,
                local_images: None,
                images_error: None,
            })),
            ..Default::default()
        };
        let draw = |view: &mut KubernetesView| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1024.0, 768.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    view.ui(ui, &runtime("smol"), &eframe::Frame::_new_kittest());
                },
            );
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let normal = draw(&mut view);
        assert!(normal.iter().any(|s| s == "App pods (0)"));
        assert!(normal.iter().any(|s| s == "Command-line tools"));
        for label in [
            "Terminal connection",
            "Use dev in terminal",
            "Export connection file",
        ] {
            assert!(!normal.iter().any(|s| s == label));
        }
        view.terminal_setup_open = true;
        draw(&mut view); // Allow the top panel to resize for its expanded contents.
        let setup = draw(&mut view);
        for label in [
            "Terminal connection",
            "Use dev in terminal",
            "Export connection file",
        ] {
            assert!(setup.iter().any(|s| s == label), "{label}: {setup:?}");
        }
    }

    #[test]
    fn cluster_tabs_scope_resources_by_kind_and_namespace() {
        let mut details = Details {
            cluster: Cluster {
                name: "dev".into(),
                machine: "dev".into(),
                version: "v1".into(),
                phase: "ready".into(),
                endpoints: Default::default(),
            },
            workloads: vec![],
            resources: vec![],
            resources_error: None,
            local_images: None,
            images_error: None,
        };
        for (namespace, name, kind) in [
            ("default", "frontend", "Service"),
            ("default", "web-route", "Ingress"),
            ("other", "other-service", "Service"),
            ("default", "database", "PersistentVolumeClaim"),
        ] {
            details.resources.push(kubernetes::Resource {
                namespace: namespace.into(),
                name: name.into(),
                kind: kind.into(),
                summary: String::new(),
            });
        }
        let mut view = KubernetesView {
            valid: true,
            filter_cluster: "dev".into(),
            namespace: Some("default".into()),
            tab: DetailTab::Networking,
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let render = |view: &mut KubernetesView, details: &Details| {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                view.details_ui(ui, &runtime("smol"), details)
            });
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        details.workloads.push(kubernetes::Workload {
            namespace: "kube-system".into(),
            name: "dns-pod".into(),
            description: "Resolves service names".into(),
            phase: "Running".into(),
            ready: 1,
            containers: vec!["dns".into()],
            restarts: 0,
        });
        view.tab = DetailTab::Pods;
        let apps = render(&mut view, &details);
        assert!(apps.iter().any(|s| s == "App pods (0)"));
        assert!(apps.iter().any(|s| s == "System pods (1)"));
        assert!(!apps.iter().any(|s| s == "dns-pod"));
        view.tab = DetailTab::System;
        let system = render(&mut view, &details);
        assert!(system.iter().any(|s| s == "Resolves service names"));
        assert!(system.iter().any(|s| s == "dns-pod"));
        view.tab = DetailTab::Networking;
        let labels = render(&mut view, &details);
        for name in ["frontend", "web-route"] {
            assert!(labels.iter().any(|s| s == name));
        }
        for name in ["database", "other-service"] {
            assert!(!labels.iter().any(|s| s == name));
        }
        view.tab = DetailTab::Storage;
        assert!(render(&mut view, &details).iter().any(|s| s == "database"));
        view.workload_query = "absent".into();
        assert!(
            render(&mut view, &details)
                .iter()
                .any(|s| s == "No matching resources")
        );
        details.cluster.name = "second".into();
        assert!(
            render(&mut view, &details)
                .iter()
                .any(|s| s.starts_with("No app pods yet"))
        );
        assert!(view.namespace.is_none() && view.workload_query.is_empty());
    }

    fn runtime(name: &str) -> Runtime {
        Runtime {
            executable: name.into(),
            state_dir: None,
        }
    }

    fn complete(view: &mut KubernetesView, action: Action, result: Result<Output, String>) {
        let runtime = runtime("test");
        view.runtime = Some(runtime.clone());
        let (sender, receiver) = mpsc::sync_channel(1);
        sender.send(result).unwrap();
        view.pending = Some(Pending {
            runtime: runtime.clone(),
            action,
            receiver,
            cancel: Arc::new(AtomicBool::new(false)),
        });
        view.logic(&egui::Context::default(), &runtime, false);
    }

    fn refresh(view: &mut KubernetesView, result: Result<Output, String>) {
        complete(view, Action::Refresh { selected: None }, result);
    }

    fn empty_snapshot() -> Result<Output, String> {
        Ok(Output::Snapshot {
            clusters: vec![],
            details: None,
        })
    }

    #[test]
    fn host_setup_disables_competing_context_switches_and_publishes_selection() {
        use smol_studio::kubeconfig::Sources;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config");
        std::fs::write(&path,"current-context: prod\ncontexts:\n- name: prod\n  context: {cluster: prod}\n- name: smol-dev\n  context: {cluster: smol-dev}\n").unwrap();
        let sources = Sources::from_environment(None, path, directory.path().into()).unwrap();
        let before = sources.load().unwrap();
        let mut view = KubernetesView::default();
        view.host_contexts.registered(before.clone());
        let (sender, receiver) = mpsc::sync_channel(1);
        let runtime = runtime("fixture");
        view.runtime = Some(runtime.clone());
        view.pending = Some(Pending {
            runtime: runtime.clone(),
            action: Action::UseWithKubectl("dev".into()),
            receiver,
            cancel: Arc::new(AtomicBool::new(false)),
        });
        assert!(view.mutating());
        assert!(view.context_menu(true).choices.iter().all(|c| !c.enabled));
        view.select_context(&egui::Context::default(), before.selection("prod").unwrap());
        assert!(!view.host_contexts.mutating());
        let after = sources
            .select(&before.selection("smol-dev").unwrap())
            .unwrap();
        sender.send(Ok(Output::HostAccess(after))).unwrap();
        view.logic(&egui::Context::default(), &runtime, false);
        assert!(!view.mutating());
        assert!(
            view.context_menu(true)
                .choices
                .iter()
                .any(|c| c.title == "smol-dev" && c.checked && c.enabled)
        );
        assert!(view.status().contains("ready for kubectl"));
    }

    #[test]
    fn deletion_removes_host_menu_entries_without_selecting_another_cluster() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config");
        std::fs::write(&path, "current-context: smol-dev\ncontexts:\n- name: prod\n  context: {cluster: production}\n").unwrap();
        let sources =
            smol_studio::kubeconfig::Sources::from_environment(None, path, directory.path().into())
                .unwrap();
        let mut view = KubernetesView {
            selected: Some("dev".into()),
            delete: Some("dev".into()),
            ..Default::default()
        };
        complete(
            &mut view,
            Action::Delete("dev".into()),
            Ok(Output::Changed(Some(sources.load().unwrap()))),
        );
        assert!(view.selected.is_none() && view.delete.is_none());
        let menu = view.context_menu(true);
        assert_eq!(menu.choices.len(), 1);
        assert_eq!(menu.choices[0].title, "prod");
        assert!(!menu.choices[0].checked);
    }

    #[test]
    fn applied_deletion_with_host_cleanup_warning_keeps_its_completion() {
        let mut view = KubernetesView {
            selected: Some("dev".into()),
            delete: Some("dev".into()),
            ..Default::default()
        };
        let warning = "The cluster was deleted, but host context cleanup needs attention";
        complete(
            &mut view,
            Action::Delete("dev".into()),
            Ok(Output::ChangedWithWarning(warning.into())),
        );
        assert!(view.selected.is_none() && view.delete.is_none());
        assert_eq!(view.error.as_deref(), Some(warning));
        refresh(&mut view, empty_snapshot());
        assert!(view.valid);
        assert_eq!(view.error.as_deref(), Some(warning));
    }

    #[test]
    fn successful_refresh_clears_a_previous_runtime_error() {
        let mut view = KubernetesView::default();
        refresh(&mut view, Err("CLI does not support Kubernetes".into()));
        assert!(!view.valid);
        assert!(view.error.is_some());
        refresh(&mut view, empty_snapshot());
        assert!(view.valid);
        assert!(view.error.is_none());
        assert_eq!(view.status(), "Clusters up to date");
    }

    #[test]
    fn cluster_creation_requires_a_successful_inventory() {
        let mut view = KubernetesView::default();
        assert!(!view.can_create());
        refresh(&mut view, Err(kubernetes::UNSUPPORTED_RUNTIME.into()));
        assert!(!view.can_create());
        refresh(&mut view, empty_snapshot());
        assert!(view.can_create());
        view.logic(&egui::Context::default(), &runtime("changed"), false);
        assert!(!view.can_create());
    }

    #[test]
    fn background_refreshes_preserve_a_failed_user_action() {
        let mut view = KubernetesView::default();
        complete(
            &mut view,
            Action::Create {
                name: "dev".into(),
                cpus: 2,
                memory_mib: 3072,
                storage_gib: 8,
            },
            Err("Cluster data retained; startup failed".into()),
        );
        refresh(&mut view, Err("Temporary connection failure".into()));
        assert_eq!(
            view.error.as_deref(),
            Some("Cluster data retained; startup failed")
        );
        refresh(&mut view, empty_snapshot());
        assert!(view.valid);
        assert_eq!(
            view.error.as_deref(),
            Some("Cluster data retained; startup failed")
        );
    }

    #[test]
    fn switching_runtime_clears_errors_from_the_previous_runtime() {
        let mut view = KubernetesView::default();
        refresh(&mut view, Err("Old runtime unsupported".into()));
        view.logic(&egui::Context::default(), &runtime("new"), false);
        assert!(view.error.is_none());
        assert!(view.status().is_empty());
        assert!(!view.valid);
        assert!(view.pending.is_none());
    }
    #[test]
    fn hidden_workspace_does_not_start_observers() {
        let mut view = KubernetesView::default();
        view.logic(&egui::Context::default(), &runtime("unused"), false);
        assert!(view.pending.is_none());
    }
    #[test]
    fn switching_runtime_discards_an_old_snapshot() {
        let old = runtime("old");
        let new = runtime("new");
        let (sender, receiver) = mpsc::sync_channel(1);
        sender
            .send(Ok(Output::Snapshot {
                clusters: vec![],
                details: None,
            }))
            .unwrap();
        let mut view = KubernetesView {
            runtime: Some(new.clone()),
            selected: Some("new-cluster".into()),
            pending: Some(Pending {
                runtime: old,
                action: Action::Refresh { selected: None },
                receiver,
                cancel: Arc::new(AtomicBool::new(false)),
            }),
            ..Default::default()
        };
        view.logic(&egui::Context::default(), &new, false);
        assert_eq!(view.selected.as_deref(), Some("new-cluster"));
    }
    #[test]
    fn dropping_an_observer_requests_bounded_shutdown() {
        let (_sender, receiver) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        drop(Pending {
            runtime: runtime("test"),
            action: Action::Refresh { selected: None },
            receiver,
            cancel: cancel.clone(),
        });
        assert!(cancel.load(Ordering::Acquire));
    }
}
