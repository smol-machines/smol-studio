//! Kubernetes views and commands through the selected public Smol CLI.
use crate::runtime::{Runtime, capture};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap, ffi::OsString, path::PathBuf, sync::atomic::AtomicBool, time::Duration,
};

pub const UNSUPPORTED_RUNTIME: &str = "This runtime is missing Kubernetes support. Update Studio to get its matching runtime, or change a custom runtime in Runtime settings.";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Cluster {
    pub name: String,
    pub machine: String,
    pub phase: String,
    pub version: String,
    #[serde(default)]
    pub endpoints: BTreeMap<String, String>,
}

impl Cluster {
    pub fn ready(&self) -> bool {
        self.phase == "ready"
    }
    pub fn can_start(&self) -> bool {
        matches!(self.phase.as_str(), "stopped" | "failed")
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Workload {
    pub namespace: String,
    pub name: String,
    pub phase: String,
    pub ready: usize,
    pub containers: Vec<String>,
    pub description: String,
    pub restarts: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Resource {
    pub namespace: String,
    pub name: String,
    pub kind: String,
    pub summary: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Details {
    pub cluster: Cluster,
    pub workloads: Vec<Workload>,
    pub resources: Vec<Resource>,
    pub resources_error: Option<String>,
    pub local_images: Option<LocalImages>,
    pub images_error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LocalImages {
    pub mode: ImageMode,
    pub images: Vec<LocalImage>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ImageMode {
    Automatic,
    RestartRequired,
    Stopped,
    Paused,
    Unavailable,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LocalImage {
    pub id: String,
    pub tag: String,
    pub state: ImageState,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ImageState {
    Ready,
    Importing,
    NotShared,
    RestartRequired,
    Stopped,
    Paused,
    Unavailable,
}

impl ImageState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready in cluster",
            Self::Importing => "Waiting for import",
            Self::NotShared => "Import needed",
            Self::RestartRequired => "Restart needed",
            Self::Stopped => "Cluster stopped",
            Self::Paused => "Cluster paused",
            Self::Unavailable => "Not checked",
        }
    }
}

#[derive(Clone, Debug)]
pub enum Action {
    Refresh {
        selected: Option<String>,
    },
    Create {
        name: String,
        cpus: u8,
        memory_mib: u32,
        storage_gib: u64,
    },
    Deploy {
        cluster: String,
        app: String,
        image: String,
    },
    Start(String),
    Stop(String),
    Delete(String),
    UseWithKubectl(String),
    Export {
        name: String,
        path: PathBuf,
    },
    Logs {
        name: String,
        workload: Option<(String, String, String)>,
    },
    LocalImages,
    ImportImage {
        name: String,
        image_id: String,
    },
}

impl Action {
    pub fn mutating(&self) -> bool {
        !matches!(
            self,
            Self::Refresh { .. } | Self::Logs { .. } | Self::LocalImages
        )
    }
    pub fn label(&self) -> &'static str {
        match self {
            Self::Refresh { .. } => "Refreshing clusters…",
            Self::Create { .. } => "Creating cluster and preparing Kubernetes…",
            Self::Deploy { .. } => "Deploying app…",
            Self::Start(_) => "Starting cluster…",
            Self::Stop(_) => "Stopping cluster…",
            Self::Delete(_) => "Deleting cluster and volumes…",
            Self::Export { .. } => "Saving kubeconfig…",
            Self::UseWithKubectl(_) => "Configuring host Kubernetes access…",
            Self::Logs { .. } => "Loading logs…",
            Self::LocalImages => "Loading local images…",
            Self::ImportImage { .. } => "Sending image to Kubernetes…",
        }
    }
}

#[derive(Debug)]
pub enum Output {
    HostAccess(crate::kubeconfig::Snapshot),
    Snapshot {
        clusters: Vec<Cluster>,
        details: Option<Box<Details>>,
    },
    Changed(Option<crate::kubeconfig::Snapshot>),
    ChangedWithWarning(String),
    Logs(String),
    LocalImages(Vec<crate::container_run::Image>),
    ImageImported {
        tags: Vec<String>,
    },
}

pub fn cluster_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 48
        || name.starts_with('-')
        || name.ends_with('-')
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("Use 1–48 lowercase letters, numbers or hyphens, starting and ending with a letter or number.".into());
    }
    Ok(())
}

pub(crate) fn resource_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 253
        || name.starts_with('-')
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.'))
    {
        return Err("The cluster returned an invalid Kubernetes resource name.".into());
    }
    Ok(())
}

fn run(
    runtime: &Runtime,
    args: Vec<OsString>,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let mut command = runtime.command_args(args)?;
    capture(&mut command, timeout, 4 * 1024 * 1024, cancel).map_err(|error| {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            "Operation cancelled; the cluster may still be running. Refresh its status before retrying.".into()
        } else if error.contains("unrecognized subcommand 'kubernetes'") {
            UNSUPPORTED_RUNTIME.into()
        } else { error }
    })
}

fn args(parts: &[&str]) -> Vec<OsString> {
    parts.iter().map(OsString::from).collect()
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    serde_json::from_slice(bytes).map_err(|e| format!("Cannot read Kubernetes data: {e}"))
}

fn check_cluster(cluster: &Cluster) -> Result<(), String> {
    cluster_name(&cluster.name)?;
    if cluster.machine != format!("smol-k8s-{}", cluster.name) {
        return Err("The runtime returned inconsistent cluster ownership.".into());
    }
    for (kind, address) in &cluster.endpoints {
        let url = reqwest::Url::parse(address).map_err(|_| "Invalid cluster endpoint.")?;
        if !matches!(kind.as_str(), "api" | "http" | "https")
            || !matches!(url.scheme(), "http" | "https")
            || url.host_str() != Some("127.0.0.1")
            || url.port_or_known_default().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path() != "/"
        {
            return Err("The runtime returned an unexpected cluster endpoint.".into());
        }
    }
    Ok(())
}

fn kubectl(
    runtime: &Runtime,
    name: &str,
    command: &[&str],
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    cluster_name(name)?;
    let mut argv = args(&["kubernetes", "kubectl", name, "--"]);
    argv.extend(command.iter().map(OsString::from));
    run(runtime, argv, Duration::from_secs(70), cancel)
}

pub(crate) fn detail(
    runtime: &Runtime,
    name: &str,
    cancel: &AtomicBool,
) -> Result<Details, String> {
    cluster_name(name)?;
    let cluster: Cluster = decode(&run(
        runtime,
        args(&["kubernetes", "status", name]),
        Duration::from_secs(30),
        cancel,
    )?)?;
    check_cluster(&cluster)?;
    if cluster.name != name {
        return Err("The runtime returned a different cluster.".into());
    }
    let mut details = Details {
        cluster,
        workloads: Vec::new(),
        resources: Vec::new(),
        resources_error: None,
        local_images: None,
        images_error: None,
    };
    match run(
        runtime,
        args(&["kubernetes", "images", name]),
        Duration::from_secs(30),
        cancel,
    )
    .and_then(|bytes| decode(&bytes))
    {
        Ok(images) => details.local_images = Some(images),
        Err(error) => {
            details.images_error = Some(
                if error.contains("unrecognized subcommand 'images'")
                    || error.contains("unexpected argument '--status'")
                {
                    "Update the selected Smol CLI to inspect automatic local images.".into()
                } else {
                    error
                },
            )
        }
    }
    if !details.cluster.ready() {
        return Ok(details);
    }
    #[cfg(unix)]
    if let Some(images) = details.local_images.as_mut()
        && images.mode == ImageMode::Automatic
        && let Err(error) = add_shared_images(runtime, &details.cluster, images, cancel)
    {
        details.images_error = Some(error);
    }
    let resources = kubectl(
        runtime,
        name,
        &[
            "get",
            "pods,services,ingresses,persistentvolumeclaims",
            "--all-namespaces",
            "-o",
            "json",
        ],
        cancel,
    )
    .and_then(|bytes| parse_resources(&bytes));
    match resources {
        Ok((workloads, resources)) => {
            details.workloads = workloads;
            details.resources = resources;
        }
        // The validated cluster status still supports lifecycle and server-log
        // actions when Kubernetes discovery is unavailable.
        Err(error) => details.resources_error = Some(error),
    }
    Ok(details)
}

pub(crate) fn ready_cluster(
    runtime: &Runtime,
    name: &str,
    cancel: &AtomicBool,
) -> Result<Cluster, String> {
    cluster_name(name)?;
    let cluster: Cluster = decode(&run(
        runtime,
        args(&["kubernetes", "status", name]),
        Duration::from_secs(30),
        cancel,
    )?)?;
    check_cluster(&cluster)?;
    if cluster.name != name || !cluster.ready() {
        return Err(
            "Start the cluster and wait until it is ready before configuring host access.".into(),
        );
    }
    Ok(cluster)
}

fn pod_description(namespace: &str, pod: &Value) -> String {
    if namespace == "kube-system" {
        let labels = &pod["metadata"]["labels"];
        for (key, value, purpose) in [
            (
                "k8s-app",
                "kube-dns",
                "Resolves service names inside the cluster",
            ),
            ("k8s-app", "metrics-server", "Collects CPU and memory usage"),
            (
                "app",
                "local-path-provisioner",
                "Creates disk storage for apps",
            ),
            (
                "app.kubernetes.io/name",
                "traefik",
                "Routes web requests to apps",
            ),
            (
                "helmcharts.helm.cattle.io/chart",
                "traefik",
                "Sets up the web router",
            ),
            (
                "helmcharts.helm.cattle.io/chart",
                "traefik-crd",
                "Installs Traefik routing definitions",
            ),
            (
                "helmcharts.helm.cattle.io/chart",
                "gateway-api-crd",
                "Installs Kubernetes Gateway API definitions",
            ),
            (
                "svccontroller.k3s.cattle.io/svcname",
                "traefik",
                "Forwards incoming traffic to the web router",
            ),
        ] {
            if labels[key].as_str() == Some(value) {
                return purpose.into();
            }
        }
    }
    pod["spec"]["containers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["image"].as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn parse_resources(bytes: &[u8]) -> Result<(Vec<Workload>, Vec<Resource>), String> {
    let objects: Value = decode(bytes)?;
    let mut workloads = Vec::new();
    let mut resources = Vec::new();
    let items = objects["items"]
        .as_array()
        .ok_or("The cluster returned an invalid resource list.")?;
    for item in items {
        let namespace = item["metadata"]["namespace"]
            .as_str()
            .ok_or("A resource is missing its namespace.")?
            .to_owned();
        let name = item["metadata"]["name"]
            .as_str()
            .ok_or("A resource is missing its name.")?
            .to_owned();
        resource_name(&namespace)?;
        resource_name(&name)?;
        let kind = item["kind"].as_str().unwrap_or("Unknown");
        if kind == "Pod" {
            let containers = item["spec"]["containers"]
                .as_array()
                .ok_or("A pod is missing its containers.")?
                .iter()
                .map(|c| {
                    let name = c["name"]
                        .as_str()
                        .ok_or("A container is missing its name.")?;
                    resource_name(name)?;
                    Ok(name.to_owned())
                })
                .collect::<Result<Vec<_>, String>>()?;
            let statuses = item["status"]["containerStatuses"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let reason = statuses
                .iter()
                .find_map(|s| s["state"]["waiting"]["reason"].as_str());
            workloads.push(Workload {
                description: pod_description(&namespace, item),
                namespace,
                name,
                phase: reason
                    .or_else(|| item["status"]["phase"].as_str())
                    .unwrap_or("Pending")
                    .into(),
                ready: statuses.iter().filter(|s| s["ready"] == true).count(),
                restarts: statuses
                    .iter()
                    .filter_map(|s| s["restartCount"].as_u64())
                    .sum(),
                containers,
            });
        } else {
            let summary = match kind {
                "Service" => format!(
                    "{} · {}",
                    item["spec"]["type"].as_str().unwrap_or("ClusterIP"),
                    item["spec"]["clusterIP"].as_str().unwrap_or("Pending")
                ),
                "PersistentVolumeClaim" => format!(
                    "{} · {}",
                    item["status"]["phase"].as_str().unwrap_or("Pending"),
                    item["status"]["capacity"]["storage"]
                        .as_str()
                        .unwrap_or("Waiting for storage")
                ),
                "Ingress" => item["spec"]["rules"]
                    .as_array()
                    .map(|rules| {
                        rules
                            .iter()
                            .map(|r| r["host"].as_str().unwrap_or("All hosts"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default(),
                _ => String::new(),
            };
            resources.push(Resource {
                namespace,
                name,
                kind: kind.into(),
                summary,
            });
        }
    }
    workloads.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    resources
        .sort_by(|a, b| (&a.kind, &a.namespace, &a.name).cmp(&(&b.kind, &b.namespace, &b.name)));
    Ok((workloads, resources))
}

pub(crate) fn list(runtime: &Runtime, cancel: &AtomicBool) -> Result<Vec<Cluster>, String> {
    let mut clusters: Vec<Cluster> = decode(&run(
        runtime,
        args(&["kubernetes", "list"]),
        Duration::from_secs(45),
        cancel,
    )?)?;
    for cluster in &clusters {
        check_cluster(cluster)?;
    }
    clusters.sort_by(|a, b| a.name.cmp(&b.name));
    if clusters.windows(2).any(|rows| rows[0].name == rows[1].name) {
        return Err("The runtime returned duplicate clusters.".into());
    }
    Ok(clusters)
}

fn import_archive(
    runtime: &Runtime,
    name: &str,
    archive: &std::path::Path,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut command = runtime.command_args(args(&["kubernetes", "import-images", name]))?;
    command.arg(archive).arg("--cancellation-stdin");
    crate::runtime::capture_cooperative(&mut command, Duration::from_secs(1810), 256 * 1024, cancel)
        .map_err(|error| {
            if cancel.load(std::sync::atomic::Ordering::Acquire) {
                "Image import stopped; content already imported may remain in the cluster.".into()
            } else {
                error
            }
        })
        .map(|_| ())
}

pub fn build_for_cluster(
    runtime: &Runtime,
    name: &str,
    tag: &str,
    folder: &std::path::Path,
    cancel: &AtomicBool,
) -> Result<(), String> {
    cluster_name(name)?;
    let cluster: Cluster = decode(&run(
        runtime,
        args(&["kubernetes", "status", name]),
        Duration::from_secs(30),
        cancel,
    )?)?;
    if cluster.name != name || !cluster.ready() {
        return Err(format!(
            "Start cluster {name} before building an image for it."
        ));
    }
    let folder = folder.canonicalize().map_err(|e| e.to_string())?;
    let mut command = crate::docker::build_command(&folder, tag, cancel)?;
    command.args(["--output", "type=docker,dest=-", "."]);
    let archive = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
    let output = archive.reopen().map_err(|e| e.to_string())?;
    crate::command_progress::Progress::new(|| {}).capture_to_file(
        command,
        output,
        Duration::from_secs(1800),
        cancel,
    )?;
    import_archive(runtime, name, archive.path(), cancel)
}

fn shared_endpoint(cancel: &AtomicBool) -> Option<String> {
    let connection = crate::docker_connection::check(cancel);
    (connection.state == crate::docker_connection::State::Ready && connection.shared_vm)
        .then_some(connection.endpoint)
        .flatten()
}

#[cfg(unix)]
fn add_shared_images(
    runtime: &Runtime,
    cluster: &Cluster,
    images: &mut LocalImages,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let Some(endpoint) = shared_endpoint(cancel) else {
        return Ok(());
    };
    let inventory = crate::container_image_feed::tagged_images(&endpoint, cancel)?;
    if inventory.is_empty() {
        return Ok(());
    }
    let mut cmd = runtime.engine_command(&[
        "machine",
        "exec",
        "--name",
        &cluster.machine,
        "--",
        "env",
        "K3S_DATA_DIR=/workspace/.smol/kubernetes/data",
        "/workspace/.smol/kubernetes/k3s",
        "crictl",
        "images",
        "-o",
        "json",
    ])?;
    let doc: Value = decode(&capture(
        &mut cmd,
        Duration::from_secs(15),
        4 << 20,
        cancel,
    )?)?;
    let rows = doc["images"]
        .as_array()
        .ok_or("Invalid Kubernetes image inventory.")?;
    let mut ready = std::collections::BTreeSet::new();
    for row in rows {
        for tag in row["repoTags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let tag = tag.strip_prefix("docker.io/").unwrap_or(tag);
            for reference in row["repoDigests"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if let Some((_, digest)) = reference.rsplit_once('@') {
                    ready.insert((tag, digest));
                }
            }
        }
    }
    let mut by_tag: BTreeMap<_, _> = images
        .images
        .drain(..)
        .map(|row| (row.tag.clone(), row))
        .collect();
    for (id, tags) in inventory {
        for tag in tags {
            let short = tag.strip_prefix("docker.io/").unwrap_or(&tag);
            let normalized = if short.contains('/') {
                short.to_owned()
            } else {
                format!("library/{short}")
            };
            let state = if ready.contains(&(normalized.as_str(), id.as_str())) {
                ImageState::Ready
            } else {
                ImageState::Importing
            };
            by_tag.insert(
                tag.clone(),
                LocalImage {
                    tag,
                    id: id.clone(),
                    state,
                },
            );
        }
    }
    images.images = by_tag.into_values().collect();
    Ok(())
}

/// Resolve a tag against Studio's verified shared daemon. Kubernetes must see
/// that same descriptor before a deployment can safely reuse a mutable tag.
fn shared_descriptor(reference: &str, cancel: &AtomicBool) -> Result<Option<String>, String> {
    crate::storage::validate_reference(reference)?;
    let Some(endpoint) = shared_endpoint(cancel) else {
        return Ok(None);
    };
    let out = crate::runtime::capture_process(
        crate::docker_cli::command().args([
            "--host",
            &endpoint,
            "image",
            "inspect",
            "--format",
            "{{json .Descriptor}}",
            reference,
        ]),
        Duration::from_secs(15),
        64 << 10,
        cancel,
    )?;
    if !out.success {
        let detail = String::from_utf8_lossy(&out.stderr);
        if detail.contains("No such image") || detail.contains("No such object") {
            return Ok(None);
        }
        return Err(detail.trim().into());
    }
    let descriptor: Value = decode(&out.stdout)?;
    let digest = descriptor["digest"]
        .as_str()
        .ok_or("Docker did not return an image descriptor.")?;
    crate::storage::validate_image_id(digest)?;
    Ok(Some(digest.to_owned()))
}

fn cluster_image_reference(
    runtime: &Runtime,
    name: &str,
    tag: &str,
    digest: &str,
    cancel: &AtomicBool,
) -> Result<String, String> {
    cluster_name(name)?;
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    let cluster = loop {
        let cluster: Cluster = decode(&run(
            runtime,
            args(&["kubernetes", "status", name]),
            Duration::from_secs(30),
            cancel,
        )?)?;
        check_cluster(&cluster)?;
        if cluster.name != name {
            return Err("The runtime returned a different cluster.".into());
        }
        if cluster.ready() {
            break cluster;
        }
        if !matches!(cluster.phase.as_str(), "starting" | "running")
            || std::time::Instant::now() >= deadline
        {
            return Err(format!(
                "Cluster {name} is {}. Start it and wait for Ready.",
                cluster.phase
            ));
        }
        std::thread::sleep(Duration::from_secs(1));
    };
    let repository = tag.split('@').next().unwrap_or(tag);
    let repository = match repository.rsplit_once(':') {
        Some((name, suffix)) if !suffix.contains('/') => name,
        _ => repository,
    };
    let reference = format!("{repository}@{digest}");
    // Read the guest CRI directly. Node.status.images is a delayed, truncated list.
    loop {
        let mut cmd = runtime.engine_command(&[
            "machine",
            "exec",
            "--name",
            &cluster.machine,
            "--",
            "env",
            "K3S_DATA_DIR=/workspace/.smol/kubernetes/data",
            "/workspace/.smol/kubernetes/k3s",
            "crictl",
            "inspecti",
            "-o",
            "go-template",
            "--template",
            "{{.status.id}}",
            &reference,
        ])?;
        let result =
            crate::runtime::capture_process(&mut cmd, Duration::from_secs(15), 64 << 10, cancel)?;
        if result.success {
            crate::storage::validate_image_id(String::from_utf8_lossy(&result.stdout).trim())?;
            return Ok(reference);
        }
        let error = String::from_utf8_lossy(&result.stderr);
        if !error.contains("no such image") {
            return Err(format!("Cannot check the cluster image: {}", error.trim()));
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!(
                "Cluster {name} has not loaded {tag} at {digest}. Check the shared workspace or use Build for Kubernetes."
            ));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

pub fn wait_for_image(
    runtime: &Runtime,
    name: &str,
    tag: &str,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let digest = shared_descriptor(tag, cancel)?
        .ok_or("The image must be tagged in Studio’s shared Docker workspace.")?;
    cluster_image_reference(runtime, name, tag, &digest, cancel)
}

pub fn execute(runtime: &Runtime, action: &Action, cancel: &AtomicBool) -> Result<Output, String> {
    let mut timeout = Duration::from_secs(60);
    let argv = match action {
        Action::LocalImages => {
            check_image_engine(cancel)?;
            return crate::container_run::images(cancel).map(Output::LocalImages);
        }
        Action::ImportImage { name, image_id } => {
            cluster_name(name)?;
            check_image_engine(cancel)?;
            let directory = tempfile::tempdir().map_err(|e| e.to_string())?;
            let archive = directory.path().join("image.tar");
            let plan = crate::image_archive::review(
                &crate::image_archive::Request::Export {
                    image_id: image_id.clone(),
                    path: archive.clone(),
                },
                cancel,
            )?;
            if plan.tags.is_empty() {
                return Err(
                    "Give this image a tag in Images before sending it to Kubernetes.".into(),
                );
            }
            let progress = crate::command_progress::Progress::new(|| {});
            crate::image_archive::apply(&plan, &progress, cancel)?;
            import_archive(runtime, name, &archive, cancel)?;
            return Ok(Output::ImageImported { tags: plan.tags });
        }
        Action::Refresh { selected } => {
            let clusters = list(runtime, cancel)?;
            let selected = selected
                .as_deref()
                .filter(|name| clusters.iter().any(|c| c.name == *name))
                .or_else(|| clusters.first().map(|c| c.name.as_str()));
            let details = selected
                .map(|name| detail(runtime, name, cancel))
                .transpose()?;
            return Ok(Output::Snapshot {
                clusters,
                details: details.map(Box::new),
            });
        }
        Action::Create {
            name,
            cpus,
            memory_mib,
            storage_gib,
        } => {
            cluster_name(name)?;
            if *cpus < 2 || *memory_mib < 2048 || *storage_gib < 4 {
                return Err("Use at least 2 CPUs, 2048 MiB memory and 4 GiB storage.".into());
            }
            timeout = Duration::from_secs(420);
            args(&[
                "kubernetes",
                "create",
                name,
                "--cpus",
                &cpus.to_string(),
                "--memory-mib",
                &memory_mib.to_string(),
                "--storage-gib",
                &storage_gib.to_string(),
            ])
        }
        Action::Deploy {
            cluster,
            app,
            image,
        } => {
            cluster_name(app)?;
            crate::storage::validate_reference(image)?;
            let pinned = if image.contains('@') {
                None
            } else if let Some(digest) = shared_descriptor(image, cancel)? {
                Some(cluster_image_reference(
                    runtime, cluster, image, &digest, cancel,
                )?)
            } else {
                None
            };
            let image = pinned.as_deref().unwrap_or(image);
            kubectl(
                runtime,
                cluster,
                &[
                    "create",
                    "deployment",
                    app,
                    "--namespace=default",
                    &format!("--image={image}"),
                ],
                cancel,
            )?;
            return Ok(Output::Changed(None));
        }
        Action::Start(name) | Action::Stop(name) | Action::Delete(name) => {
            cluster_name(name)?;
            let verb = match action {
                Action::Start(_) => {
                    timeout = Duration::from_secs(420);
                    "start"
                }
                Action::Stop(_) => "stop",
                _ => "delete",
            };
            let mut argv = args(&["kubernetes", verb, name]);
            if matches!(action, Action::Delete(_)) {
                argv.push("--yes".into());
            }
            argv
        }
        Action::UseWithKubectl(name) => {
            cluster_name(name)?;
            return crate::kubeconfig::use_cluster(runtime, name, cancel).map(Output::HostAccess);
        }
        Action::Export { name, path } => {
            cluster_name(name)?;
            if !path.is_absolute() {
                return Err("Choose an absolute path for the kubeconfig.".into());
            }
            let mut argv = args(&["kubernetes", "kubeconfig", name, "--output"]);
            argv.push(path.as_os_str().to_owned());
            argv
        }
        Action::Logs { name, workload } => {
            cluster_name(name)?;
            let data = if let Some((namespace, pod, container)) = workload {
                resource_name(namespace)?;
                resource_name(pod)?;
                resource_name(container)?;
                kubectl(
                    runtime,
                    name,
                    &[
                        "logs",
                        pod,
                        "--namespace",
                        namespace,
                        "--container",
                        container,
                        "--tail=200",
                        "--timestamps=true",
                    ],
                    cancel,
                )?
            } else {
                run(
                    runtime,
                    args(&["kubernetes", "logs", name, "--lines", "200"]),
                    timeout,
                    cancel,
                )?
            };
            return Ok(Output::Logs(String::from_utf8_lossy(&data).into_owned()));
        }
    };
    run(runtime, argv, timeout, cancel)?;
    if let Action::Start(name) = action
        && let Err(error) = crate::kubeconfig::refresh_cluster(runtime, name, cancel)
    {
        return Ok(Output::ChangedWithWarning(format!(
            "The cluster started, but its host configuration needs attention: {error}"
        )));
    }
    let contexts = if let Action::Delete(name) = action {
        match crate::kubeconfig::remove_cluster(runtime, name, cancel) {
            Ok(contexts) => contexts,
            Err(error) => {
                return Ok(Output::ChangedWithWarning(format!(
                    "The cluster was deleted, but host context cleanup needs attention: {error}"
                )));
            }
        }
    } else {
        None
    };
    Ok(Output::Changed(contexts))
}

fn check_image_engine(cancel: &AtomicBool) -> Result<(), String> {
    let connection = crate::docker_connection::check(cancel);
    if connection.state != crate::docker_connection::State::Ready {
        return Err(format!(
            "{}: {}",
            connection.title(),
            connection.description()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn unavailable_workloads_preserve_cluster_recovery_actions() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("smol");
        crate::test_support::write_executable(
            &executable,
            br##"#!/bin/sh
case "$2" in
list) printf '%s\n' '[{"name":"dev","machine":"smol-k8s-dev","phase":"ready","version":"test"}]' ;;
status) printf '%s\n' '{"name":"dev","machine":"smol-k8s-dev","phase":"ready","version":"test"}' ;;
kubectl) echo 'The Kubernetes API is unavailable' >&2; exit 1 ;;
stop) exit 0 ;;
*) exit 2 ;;
esac
"##,
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let runtime = Runtime {
            executable,
            state_dir: None,
        };
        let cancel = AtomicBool::new(false);
        let Output::Snapshot {
            clusters,
            details: Some(details),
        } = execute(
            &runtime,
            &Action::Refresh {
                selected: Some("dev".into()),
            },
            &cancel,
        )
        .unwrap()
        else {
            panic!("missing recoverable cluster")
        };
        assert_eq!(clusters.len(), 1);
        assert_eq!(details.cluster.name, "dev");
        assert!(
            details
                .resources_error
                .unwrap()
                .contains("API is unavailable")
        );
        assert!(execute(&runtime, &Action::Stop("dev".into()), &cancel).is_ok());
    }

    #[test]
    fn only_owned_loopback_endpoints_are_opened() {
        let mut cluster = Cluster {
            name: "dev".into(),
            machine: "smol-k8s-dev".into(),
            phase: "ready".into(),
            version: "test".into(),
            endpoints: BTreeMap::from([("http".into(), "http://127.0.0.1:32180".into())]),
        };
        assert!(check_cluster(&cluster).is_ok());
        for url in [
            "https://example.com:6443",
            "file:///tmp/file",
            "http://127.0.0.1:32180/?token=secret",
            "http://user@127.0.0.1:32180",
        ] {
            cluster.endpoints.insert("http".into(), url.into());
            assert!(check_cluster(&cluster).is_err());
        }
    }
    #[test]
    fn pod_roles_follow_cluster_labels_and_fall_back_to_container_images() {
        let pod = serde_json::json!({"metadata":{"labels":{"k8s-app":"kube-dns"}}, "spec":{"containers":[{"image":"dns:1"}]}});
        assert_eq!(
            pod_description("kube-system", &pod),
            "Resolves service names inside the cluster"
        );
        assert_eq!(pod_description("test", &pod), "dns:1");
        let unknown =
            serde_json::json!({"spec":{"containers":[{"image":"custom:1"},{"image":"proxy:2"}]}});
        assert_eq!(
            pod_description("kube-system", &unknown),
            "custom:1, proxy:2"
        );
    }

    #[test]
    fn flags_and_paths_cannot_be_resource_names() {
        for name in ["--help", "../other", "a b", "", "a;echo"] {
            assert!(resource_name(name).is_err());
        }
        assert!(resource_name("my-pod-42").is_ok());
    }
}

#[cfg(all(test, unix))]
#[test]
#[ignore = "requires an owned running cluster and a tagged image in the matching shared workspace"]
fn live_deploy_pins_shared_build_and_reports_it_ready() {
    let cluster = std::env::var("SMOL_STUDIO_TEST_CLUSTER").unwrap();
    let tag = std::env::var("SMOL_STUDIO_TEST_IMAGE").unwrap();
    let runtime = Runtime::discover();
    let cancel = AtomicBool::new(false);
    let app = format!("studio-deploy-test-{}", std::process::id());
    execute(
        &runtime,
        &Action::Deploy {
            cluster: cluster.clone(),
            app: app.clone(),
            image: tag.clone(),
        },
        &cancel,
    )
    .unwrap();
    let observed = kubectl(
        &runtime,
        &cluster,
        &[
            "get",
            "deployment",
            &app,
            "-o",
            "jsonpath={.spec.template.spec.containers[0].image}",
        ],
        &cancel,
    );
    let snapshot = detail(&runtime, &cluster, &cancel);
    kubectl(&runtime, &cluster, &["delete", "deployment", &app], &cancel).unwrap();
    let expected = wait_for_image(&runtime, &cluster, &tag, &cancel).unwrap();
    assert_eq!(String::from_utf8(observed.unwrap()).unwrap(), expected);
    let details = snapshot.unwrap();
    assert!(details.images_error.is_none(), "{:?}", details.images_error);
    assert!(
        details
            .local_images
            .unwrap()
            .images
            .iter()
            .any(|image| image.tag == tag && image.state == ImageState::Ready)
    );
}
