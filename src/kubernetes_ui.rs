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
    Resources,
    Images,
}

#[derive(Default)]
pub struct KubernetesView {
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
    tab: DetailTab,
    create: Option<Form>,
    delete: Option<String>,
    confirmation: String,
    picker: FilePicker,
    exporting: Option<String>,
    logs: Option<(String, String)>,
    image_form: Option<ImageForm>,
    image_notice: Option<(String, String)>,
}

impl KubernetesView {
    pub fn mutating(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| p.action.mutating())
    }
    pub fn modal_open(&self) -> bool {
        self.create.is_some()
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

    fn foreground_available(&self) -> bool {
        self.pending
            .as_ref()
            .is_none_or(|p| matches!(p.action, Action::Refresh { .. }))
    }

    fn submit(&mut self, ctx: &egui::Context, runtime: &Runtime, action: Action) {
        if !self.foreground_available() {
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
        if self.runtime.as_ref() != Some(runtime) && !self.mutating() {
            self.pending = None;
            self.runtime = Some(runtime.clone());
            self.clusters = Arc::default();
            self.details = None;
            self.selected = None;
            self.last_refresh = None;
            self.valid = false;
            self.error = None;
            self.refresh_error = false;
            self.activity.clear();
            self.create = None;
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
                match result {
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
                    Ok(Output::Changed) => {
                        match &pending.action {
                            Action::Create { name, .. } => {
                                self.selected = Some(name.clone());
                                self.create = None;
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

    pub fn ui(&mut self, ui: &mut egui::Ui, runtime: &Runtime, frame: &eframe::Frame) {
        let ctx = ui.ctx().clone();
        egui::Panel::top("kubernetes-heading")
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).base)
                    .inner_margin(egui::Margin::symmetric(22, 14)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    design::resource_heading(
                        ui,
                        Icon::Network,
                        "Kubernetes",
                        "Development clusters on this computer",
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                self.foreground_available(),
                                design::primary(ui, "+  New cluster"),
                            )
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
                        if self.pending.is_some() {
                            ui.spinner();
                        }
                    });
                });
            });
        egui::Panel::left("kubernetes-clusters")
            .resizable(true)
            .default_size(240.0)
            .min_size(220.0)
            .max_size(360.0)
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).surface)
                    .inner_margin(12),
            )
            .show(ui, |ui| {
                design::workspace_search(ui, &mut self.query, "Search clusters…");
                ui.add_space(12.0);
                let query = self.query.to_lowercase();
                for cluster in self
                    .clusters
                    .clone()
                    .iter()
                    .filter(|c| c.name.to_lowercase().contains(&query))
                {
                    ui.add_enabled_ui(self.foreground_available(), |ui| {
                        if ui
                            .selectable_label(
                                self.selected.as_ref() == Some(&cluster.name),
                                &cluster.name,
                            )
                            .clicked()
                        {
                            self.selected = Some(cluster.name.clone());
                            self.details = None;
                            self.submit(
                                &ctx,
                                runtime,
                                Action::Refresh {
                                    selected: self.selected.clone(),
                                },
                            );
                        }
                        ui.label(
                            RichText::new(&cluster.phase)
                                .small()
                                .color(design::palette(ui).muted),
                        );
                    });
                    ui.add_space(10.0);
                }
            });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(design::palette(ui).base).inner_margin(24)).show(ui, |ui| {
            if let Some(error) = &self.error { ui.colored_label(design::palette(ui).red, error); ui.add_space(12.0); }
            if let Some(details) = self.details.clone() {
                self.details_ui(ui, runtime, frame, &details);
            } else {
                ui.add_space(70.0);
                design::empty_state(ui, Icon::Network, "A cluster for your next project", "Run Kubernetes workloads locally, inspect pods, and keep your data when you stop compute.");
                ui.add_space(16.0);
                if ui.add_enabled(self.foreground_available(), design::primary(ui, "Create a cluster")).clicked() { self.pending = None; self.create = Some(Form::default()); self.error = None; }
            }
        });
        self.dialogs(&ctx, runtime);
    }

    fn details_ui(
        &mut self,
        ui: &mut egui::Ui,
        runtime: &Runtime,
        frame: &eframe::Frame,
        details: &Details,
    ) {
        let ctx = ui.ctx().clone();
        let cluster = &details.cluster;
        design::resource_heading(
            ui,
            Icon::Network,
            &cluster.name,
            &format!("{} · {}", cluster.version, cluster.phase),
        );
        ui.add_space(16.0);
        let enabled = self.foreground_available() && self.valid;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(enabled && cluster.can_start(), egui::Button::new("Start"))
                .clicked()
            {
                self.submit(&ctx, runtime, Action::Start(cluster.name.clone()));
            }
            if ui
                .add_enabled(
                    enabled && cluster.phase != "stopped",
                    egui::Button::new("Stop"),
                )
                .clicked()
            {
                self.submit(&ctx, runtime, Action::Stop(cluster.name.clone()));
            }
            if ui
                .add_enabled(
                    enabled && cluster.ready(),
                    egui::Button::new("Export kubeconfig…"),
                )
                .clicked()
            {
                self.exporting = Some(cluster.name.clone());
                self.picker.open_file(
                    frame,
                    Some(&format!("smol-{}.kubeconfig", cluster.name)),
                    &ctx,
                );
            }
            if ui
                .add_enabled(
                    enabled && cluster.phase != "stopped",
                    egui::Button::new("Server logs"),
                )
                .clicked()
            {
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
                .add_enabled(enabled, egui::Button::new("Delete…"))
                .clicked()
            {
                self.delete = Some(cluster.name.clone());
                self.confirmation.clear();
                self.error = None;
            }
            if ui
                .add_enabled(
                    enabled && cluster.ready(),
                    egui::Button::new("Import image…"),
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
            ui.label(
                "Use imagePullPolicy: IfNotPresent or Never; restart pods to run a rebuilt tag.",
            );
            ui.add_space(12.0);
        }
        if cluster.ready() {
            if let Some(address) = cluster.endpoints.get("http") {
                ui.horizontal_wrapped(|ui| {
                    ui.label("App ingress");
                    ui.hyperlink_to(address, address);
                    if ui.small_button("Copy URL").clicked() {
                        ctx.copy_text(address.clone());
                    }
                });
                ui.label(
                    RichText::new(
                        "Route your app with an Ingress resource to open it at this address.",
                    )
                    .small()
                    .color(design::palette(ui).muted),
                );
            }
        } else {
            ui.label("Workloads and volumes stay on disk when the cluster is stopped.");
            ui.label("Workload details are available when the cluster is ready.");
            ui.add_space(16.0);
            local_images_ui(ui, details, self.valid);
            return;
        }
        ui.add_space(20.0);
        ui.horizontal(|ui| {
            ui.selectable_value(
                &mut self.tab,
                DetailTab::Pods,
                format!("Pods ({})", details.workloads.len()),
            );
            ui.selectable_value(
                &mut self.tab,
                DetailTab::Resources,
                format!("Services & storage ({})", details.resources.len()),
            );
            let label = details
                .local_images
                .as_ref()
                .map(|images| format!("Local images ({})", images.images.len()))
                .unwrap_or_else(|| "Local images".into());
            ui.selectable_value(&mut self.tab, DetailTab::Images, label);
        });
        ui.add_space(8.0);
        if self.tab == DetailTab::Images {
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
        design::workspace_search(ui, &mut self.workload_query, "Filter by name or namespace…");
        ui.add_space(8.0);
        ui.separator();
        let query = self.workload_query.to_lowercase();
        let matches = |namespace: &str, name: &str| {
            namespace.to_lowercase().contains(&query) || name.to_lowercase().contains(&query)
        };
        let name_width = (ui.available_width() - 310.0).clamp(180.0, 320.0);
        egui::ScrollArea::both()
            .id_salt("kubernetes-resources")
            .show(ui, |ui| {
                if self.tab == DetailTab::Resources {
                    egui::Grid::new("kubernetes-services")
                        .striped(true)
                        .spacing([16.0, 12.0])
                        .show(ui, |ui| {
                            for heading in ["Resource", "Kind", "Status"] {
                                ui.strong(heading);
                            }
                            ui.end_row();
                            for resource in details
                                .resources
                                .iter()
                                .filter(|r| matches(&r.namespace, &r.name))
                            {
                                resource_identity(
                                    ui,
                                    &resource.name,
                                    &resource.namespace,
                                    name_width,
                                );
                                ui.label(match resource.kind.as_str() {
                                    "PersistentVolumeClaim" => "Volume",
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
                            for heading in ["Pod", "Status", "Ready", "Restarts", "Logs"] {
                                ui.strong(heading);
                            }
                            ui.end_row();
                            for pod in details
                                .workloads
                                .iter()
                                .filter(|p| matches(&p.namespace, &p.name))
                            {
                                resource_identity(ui, &pod.name, &pod.namespace, name_width);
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
                                    egui::Label::new(RichText::new(&pod.phase).color(color))
                                        .truncate(),
                                )
                                .on_hover_text(&pod.phase);
                                ui.label(format!("{}/{}", pod.ready, pod.containers.len()));
                                ui.label(pod.restarts.to_string());
                                let mut selected_container = None;
                                ui.add_enabled_ui(enabled, |ui| {
                                    if pod.containers.len() == 1 {
                                        if ui.small_button("Logs").clicked() {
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
        if let Some(mut form) = self.create.take() {
            let mut close = false;
            let mut action = None;
            egui::Modal::new(egui::Id::unique("create-kubernetes")).frame(design::card(ctx).inner_margin(20)).show(ctx, |ui| {
                ui.set_width(420.0); ui.label(design::heading("New Kubernetes cluster",20.0)); ui.add_space(12.0);
                ui.add_enabled_ui(self.pending.is_none(), |ui| {
                    ui.label("Name"); ui.add(egui::TextEdit::singleline(&mut form.name).desired_width(f32::INFINITY));
                    ui.add_space(12.0);
                    egui::Grid::new("cluster-resources-form").spacing([24.0,10.0]).show(ui,|ui| {
                        ui.label("CPUs"); ui.add(egui::DragValue::new(&mut form.cpus).range(2..=64)); ui.end_row();
                        ui.label("Memory (MiB)"); ui.add(egui::DragValue::new(&mut form.memory_mib).range(2048..=65536).speed(256)); ui.end_row();
                        ui.label("Storage (GiB)"); ui.add(egui::DragValue::new(&mut form.storage_gib).range(4..=1024)); ui.end_row();
                    });
                });
                ui.add_space(12.0); ui.label("The first start downloads Kubernetes and its system images. Stop the cluster any time to release compute and keep its data.");
                let valid = kubernetes::cluster_name(&form.name);
                if let Err(error) = &valid { ui.colored_label(design::palette(ui).red, error); }
                if let Some(error) = &self.error { ui.colored_label(design::palette(ui).red, error); }
                if self.pending.is_some() { ui.horizontal(|ui| { ui.spinner(); ui.label(self.status()); }); }
                ui.add_space(16.0); ui.horizontal(|ui| {
                    if ui.add_enabled(self.pending.is_none() && valid.is_ok(), design::primary(ui,"Create cluster")).clicked() {
                        action = Some(Action::Create { name: form.name.clone(), cpus: form.cpus, memory_mib: form.memory_mib, storage_gib: form.storage_gib });
                    }
                    if ui.add_enabled(self.pending.is_none(), egui::Button::new("Cancel")).clicked() { close = true; }
                    if let Some(pending) = &self.pending
                        && ui.add_enabled(!pending.cancel.load(Ordering::Acquire), egui::Button::new("Cancel setup")).clicked() {
                        pending.cancel.store(true,Ordering::Release);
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
                    if ui.add_enabled(self.pending.is_none() && self.confirmation == name, egui::Button::new("Delete cluster").fill(design::palette(ui).danger_fill)).clicked() {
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
                RichText::new("Local image availability could not be checked")
                    .small()
                    .color(design::palette(ui).muted),
            );
            ui.label(error);
        }
        return;
    };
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
            if !fresh { ui.label("Previous snapshot; availability will refresh after this operation."); }
            match snapshot.mode {
                ImageMode::Automatic => {
                    ui.label("Tagged builds in Smol are imported automatically into this cluster.");
                    ui.horizontal_wrapped(|ui| {
                        let command = "docker --context smol build -t my-app:dev .";
                        ui.code(command);
                        if ui.small_button("Copy").clicked() { ui.ctx().copy_text(command.into()); }
                    });
                }
                ImageMode::RestartRequired => {
                    ui.label("Stop this cluster, then start it to enable automatic imports. Workloads and volumes stay on disk; running pods will be interrupted.");
                }
                ImageMode::Stopped => { ui.label("Start the cluster to import local builds and check which image tags are ready."); }
                ImageMode::Paused => { ui.label("Resume the backing machine to check image availability."); }
                ImageMode::Unavailable => { ui.label("Image availability can be checked when this cluster is running."); }
            }
            ui.label(RichText::new("Use imagePullPolicy: IfNotPresent or Never; restart pods to run a rebuilt tag.")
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
