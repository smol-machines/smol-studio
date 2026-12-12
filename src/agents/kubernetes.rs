//! Typed local-cluster tools use the desktop runtime and Kubernetes operations.
use crate::{kubernetes as backend, runtime::Runtime};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug)]
pub enum Kubernetes {
    List,
    Images,
    Create {
        name: String,
        cpus: u8,
        memory_mib: u32,
        storage_gib: u64,
    },
    Selected {
        name: String,
        action: Action,
        workload: Option<(String, String, String)>,
        image_id: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Inspect,
    Start,
    Stop,
    Delete,
    HostAccess,
    Logs,
    ImportImage,
}

impl Action {
    /// The action in plain words, as a refusal names it.
    fn words(self) -> &'static str {
        match self {
            Self::Inspect => "inspect",
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Delete => "delete",
            Self::HostAccess => "set up host access to",
            Self::Logs => "read the logs of",
            Self::ImportImage => "import an image into",
        }
    }
}

pub(super) fn parse(tool: &str, arguments: Value) -> Result<Kubernetes, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Empty {}
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Create {
        name: String,
        cpus: Option<u8>,
        memory_mib: Option<u32>,
        storage_gib: Option<u64>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Selected {
        name: String,
        action: Action,
        namespace: Option<String>,
        pod: Option<String>,
        container: Option<String>,
        image_id: Option<String>,
    }
    fn decode<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, String> {
        serde_json::from_value(v).map_err(|e| format!("Invalid Kubernetes tool arguments: {e}"))
    }
    Ok(match tool {
        "studio_kubernetes_clusters" | "studio_kubernetes_images" => {
            let _: Empty = decode(arguments)?;
            if tool == "studio_kubernetes_clusters" {
                Kubernetes::List
            } else {
                Kubernetes::Images
            }
        }
        "studio_create_kubernetes_cluster" => {
            let c: Create = decode(arguments)?;
            backend::cluster_name(&c.name)?;
            let (cpus, memory_mib, storage_gib) = (
                c.cpus.unwrap_or(2),
                c.memory_mib.unwrap_or(3072),
                c.storage_gib.unwrap_or(8),
            );
            if cpus < 2 || memory_mib < 2048 || storage_gib < 4 {
                return Err("Use at least 2 CPUs, 2048 MiB memory and 4 GiB storage.".into());
            }
            Kubernetes::Create {
                name: c.name,
                cpus,
                memory_mib,
                storage_gib,
            }
        }
        "studio_kubernetes_cluster" => {
            let c: Selected = decode(arguments)?;
            backend::cluster_name(&c.name)?;
            let workload = match (c.namespace, c.pod, c.container) {
                (None, None, None) => None,
                (Some(ns), Some(pod), Some(container)) if c.action == Action::Logs => {
                    for name in [&ns, &pod, &container] { backend::resource_name(name)?; }
                    Some((ns, pod, container))
                }
                _ => return Err("Pod logs require namespace, pod and container together; those fields are only valid for logs.".into()),
            };
            match (&c.image_id, c.action) {
                (Some(id), Action::ImportImage) => crate::storage::validate_image_id(id)?,
                (None, Action::ImportImage) => {
                    return Err(
                        "Import requires the exact image ID from studio_kubernetes_images.".into(),
                    );
                }
                (Some(_), _) => return Err("image_id is only valid for import_image.".into()),
                _ => {}
            }
            Kubernetes::Selected {
                name: c.name,
                action: c.action,
                workload,
                image_id: c.image_id,
            }
        }
        _ => return Err("Unknown Kubernetes tool.".into()),
    })
}

impl Kubernetes {
    pub fn label(&self) -> String {
        match self {
            Self::List => "Listing Kubernetes clusters…".into(),
            Self::Images => "Listing local Kubernetes images…".into(),
            Self::Create { name, .. } => format!("Creating Kubernetes cluster {name}…"),
            Self::Selected { name, action, .. } => {
                let verb = match action {
                    Action::Inspect => "Inspecting",
                    Action::Start => "Starting",
                    Action::Stop => "Stopping",
                    Action::Delete => "Deleting",
                    Action::HostAccess => "Configuring host access for",
                    Action::Logs => "Reading logs from",
                    Action::ImportImage => "Importing an image into",
                };
                format!("{verb} Kubernetes cluster {name}…")
            }
        }
    }

    pub fn is_observation(&self) -> bool {
        matches!(
            self,
            Self::List
                | Self::Images
                | Self::Selected {
                    action: Action::Inspect | Action::Logs,
                    ..
                }
        )
    }
    fn prepare(&self, clusters: &[backend::Cluster]) -> Result<Option<backend::Action>, String> {
        Ok(Some(match self {
            Self::List => return Ok(None),
            Self::Images => backend::Action::LocalImages,
            Self::Create {
                name,
                cpus,
                memory_mib,
                storage_gib,
            } => {
                if clusters.iter().any(|c| &c.name == name) {
                    return Err("A cluster with that name already exists.".into());
                }
                backend::Action::Create {
                    name: name.clone(),
                    cpus: *cpus,
                    memory_mib: *memory_mib,
                    storage_gib: *storage_gib,
                }
            }
            Self::Selected {
                name,
                action,
                workload,
                image_id,
            } => {
                let cluster = clusters.iter().find(|c| &c.name == name).ok_or("Cluster is not in the selected runtime's local inventory; list clusters again.")?;
                let allowed = match action {
                    Action::Inspect | Action::Delete => true,
                    Action::Logs => workload.is_none() || cluster.ready(),
                    Action::Start => cluster.can_start(),
                    Action::Stop => cluster.phase != "stopped",
                    Action::HostAccess | Action::ImportImage => cluster.ready(),
                };
                if !allowed {
                    return Err(format!(
                        "Cannot {} a cluster in state {}.",
                        action.words(),
                        cluster.phase
                    ));
                }
                match action {
                    Action::Inspect => return Ok(None),
                    Action::Start => backend::Action::Start(name.clone()),
                    Action::Stop => backend::Action::Stop(name.clone()),
                    Action::Delete => backend::Action::Delete(name.clone()),
                    Action::HostAccess => backend::Action::UseWithKubectl(name.clone()),
                    Action::Logs => backend::Action::Logs {
                        name: name.clone(),
                        workload: workload.clone(),
                    },
                    Action::ImportImage => backend::Action::ImportImage {
                        name: name.clone(),
                        image_id: image_id.clone().ok_or("Missing image ID.")?,
                    },
                }
            }
        }))
    }

    pub fn execute(&self, runtime: &Runtime, cancel: &AtomicBool) -> Result<Value, String> {
        let clusters = if matches!(self, Self::Images) {
            vec![]
        } else {
            backend::list(runtime, cancel)?
        };
        let Some(action) = self.prepare(&clusters)? else {
            return match self {
                Self::Selected { name, .. } => {
                    Ok(json!({"details":backend::detail(runtime, name, cancel)?}))
                }
                _ => Ok(json!({"clusters":clusters})),
            };
        };
        if cancel.load(Ordering::Acquire) {
            return Err("Kubernetes agent operation stopped before execution.".into());
        }
        let output = backend::execute(runtime, &action, cancel)?;
        let mut response = match output {
            backend::Output::Logs(text) => return Ok(json!({"text":text})),
            backend::Output::LocalImages(images) => {
                return Ok(
                    json!({"images":images.iter().map(|image| json!({"id":image.id,"label":image.label})).collect::<Vec<_>>()}),
                );
            }
            backend::Output::HostAccess(snapshot) => {
                json!({"completed":true,"current_context":snapshot.current})
            }
            backend::Output::ImageImported { tags } => json!({"completed":true,"tags":tags}),
            backend::Output::Changed(_) => json!({"completed":true}),
            backend::Output::ChangedWithWarning(warning) => {
                json!({"completed":true,"warning":warning})
            }
            _ => return Err("Unexpected Kubernetes operation result.".into()),
        };
        // A failed observation must not invite retrying an applied mutation.
        match backend::list(runtime, cancel) {
            Ok(clusters) => response["clusters"] = json!(clusters),
            Err(error) => response["inventory_error"] = json!(error),
        }
        Ok(response)
    }
}

pub(super) fn tools() -> Vec<Value> {
    let string = json!({"type":"string"});
    [
        ("studio_kubernetes_clusters", "List local clusters", "List fresh managed Kubernetes clusters in Studio's selected runtime without contacting a cluster API.", json!({}), json!([]), true),
        ("studio_kubernetes_images", "List images for Kubernetes", "List local images and exact IDs available for import into a managed cluster.", json!({}), json!([]), true),
        ("studio_create_kubernetes_cluster", "Create local Kubernetes cluster", "Create and wait for a managed cluster using Studio's runtime; defaults to 2 CPUs, 3072 MiB memory and 8 GiB storage.", json!({"name":string,"cpus":{"type":"integer","minimum":2,"maximum":255},"memory_mib":{"type":"integer","minimum":2048,"maximum":4294967295u64},"storage_gib":{"type":"integer","minimum":4}}), json!(["name"]), false),
        ("studio_kubernetes_cluster", "Manage local Kubernetes cluster", "Inspect resources/images, start, stop, delete cluster and volumes, configure host_access for kubectl/Helm/editors, read server or pod logs, or import_image using an exact local image ID; pod logs require namespace, pod and container, and host_access changes the selected host context without returning credentials.", json!({"name":string,"action":{"type":"string","enum":["inspect","start","stop","delete","host_access","logs","import_image"]},"namespace":string,"pod":string,"container":string,"image_id":string}), json!(["name","action"]), false),
    ].into_iter().map(|(name,title,description,properties,required,read_only)|json!({"name":name,"title":title,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},"annotations":{"readOnlyHint":read_only,"destructiveHint":!read_only,"openWorldHint":true}})).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_reject_ambiguous_targets_and_unrelated_fields() {
        for args in [
            json!({"name":"--help","action":"delete"}),
            json!({"name":"dev","action":"stop","image_id":"sha256:abc"}),
            json!({"name":"dev","action":"logs","pod":"app"}),
            json!({"name":"dev","action":"inspect","namespace":"default","pod":"app","container":"app"}),
            json!({"name":"dev","action":"import_image"}),
            json!({"name":"dev","action":"logs","namespace":"default","pod":"--all","container":"app"}),
            json!({"name":"dev","action":"inspect","runtime":"other"}),
        ] {
            assert!(parse("studio_kubernetes_cluster", args).is_err());
        }
        assert!(
            parse(
                "studio_create_kubernetes_cluster",
                json!({"name":"dev","cpus":1})
            )
            .is_err()
        );
        assert!(
            parse(
                "studio_create_kubernetes_cluster",
                json!({"name":"dev","cpus":256})
            )
            .is_err()
        );
        let logs = parse("studio_kubernetes_cluster", json!({"name":"dev","action":"logs","namespace":"default","pod":"app-0","container":"app"})).unwrap();
        assert!(logs.is_observation());
    }

    #[test]
    fn operations_resolve_fresh_cluster_ownership_and_state() {
        let clusters = vec![backend::Cluster {
            name: "dev".into(),
            machine: "smol-k8s-dev".into(),
            phase: "stopped".into(),
            version: "test".into(),
            endpoints: Default::default(),
        }];
        let operation = |name: &str, action: &str| {
            parse(
                "studio_kubernetes_cluster",
                json!({"name":name,"action":action}),
            )
            .unwrap()
        };
        assert!(operation("another", "delete").prepare(&clusters).is_err());
        assert_eq!(
            operation("dev", "host_access")
                .prepare(&clusters)
                .unwrap_err(),
            "Cannot set up host access to a cluster in state stopped."
        );
        assert!(matches!(
            operation("dev", "start").prepare(&clusters).unwrap(),
            Some(backend::Action::Start(_))
        ));
        assert!(
            operation("dev", "inspect")
                .prepare(&clusters)
                .unwrap()
                .is_none()
        );
        assert!(
            parse("studio_create_kubernetes_cluster", json!({"name":"dev"}))
                .unwrap()
                .prepare(&clusters)
                .is_err()
        );
    }
}

#[cfg(all(test, unix))]
mod live_tests;
