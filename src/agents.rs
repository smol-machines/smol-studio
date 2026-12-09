//! Agent requests are executed by the desktop's existing workers, so the
//! selected runtime, project records and account remain owned by Studio.
mod cloud;
mod containers;
pub use containers::inspect as container_inspect;
mod jobs;
mod kubernetes;
mod machines;
pub use kubernetes::Kubernetes;
pub mod transfers;
pub use cloud::Cloud;
pub use transfers::Transfer;
mod transport;
pub use machines::LocalMachine;

use crate::{
    compose::Source,
    docker::{Action, ProjectAction},
};
use serde::Deserialize;
use serde_json::{Value, json};
pub use transport::{Bridge, Request, call_desktop, configuration, serve_stdio};

#[derive(Clone, Debug)]
pub enum Operation {
    Kubernetes(Kubernetes),
    LocalMachine(LocalMachine),
    Cloud(Cloud),
    Transfer(Transfer),
    Projects,
    RunProject(Source),
    StopProject(String),
    ContainerLogs(String),
    ContainerInspect(String),
}

impl Operation {
    /// Presentation hint for quiet background queries, not an authorization rule.
    pub fn is_observation(&self) -> bool {
        if let Self::Kubernetes(operation) = self {
            return operation.is_observation();
        }
        matches!(
            self,
            Self::Projects
                | Self::ContainerLogs(_)
                | Self::ContainerInspect(_)
                | Self::LocalMachine(
                    LocalMachine::List
                        | LocalMachine::Selected {
                            action: machines::Action::Inspect
                                | machines::Action::Logs
                                | machines::Action::Job,
                            ..
                        }
                )
                | Self::Cloud(
                    Cloud::List
                        | Cloud::Machine {
                            action: cloud::Action::Inspect
                                | cloud::Action::Logs
                                | cloud::Action::Job,
                            ..
                        }
                )
                | Self::Transfer(
                    Transfer::List { .. }
                        | Transfer::Saved {
                            action: transfers::Action::Inspect,
                            ..
                        }
                )
        )
    }

    pub fn parse(name: &str, arguments: Value) -> Result<Self, String> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Empty {}
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Named {
            name: String,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Container {
            id: String,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Project {
            #[serde(default)]
            files: Vec<std::path::PathBuf>,
            name: Option<String>,
            #[serde(default)]
            env_files: Vec<std::path::PathBuf>,
            #[serde(default)]
            profiles: Vec<String>,
            project_dir: Option<std::path::PathBuf>,
        }
        fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
            serde_json::from_value(value).map_err(|e| format!("Invalid tool arguments: {e}"))
        }
        match name {
            "studio_kubernetes_clusters"
            | "studio_kubernetes_images"
            | "studio_create_kubernetes_cluster"
            | "studio_kubernetes_cluster" => {
                kubernetes::parse(name, arguments).map(Self::Kubernetes)
            }
            "studio_move_to_cloud"
            | "studio_move_to_local"
            | "studio_transfers"
            | "studio_transfer" => transfers::parse(name, arguments).map(Self::Transfer),
            "studio_cloud_machines" | "studio_create_cloud_machine" | "studio_cloud_machine" => {
                cloud::parse(name, arguments).map(Self::Cloud)
            }
            "studio_local_machines" | "studio_local_machine" | "studio_create_local_machine" => {
                machines::parse(name, arguments).map(Self::LocalMachine)
            }
            "studio_projects" => {
                let _: Empty = decode(arguments)?;
                Ok(Self::Projects)
            }
            "studio_run_project" => {
                let project: Project = decode(arguments)?;
                // Same detection as the desktop's Open project, limited to the given folder.
                let files = match (&project.project_dir, project.files.is_empty()) {
                    (Some(directory), true) => Source::from_directory(directory)?.files,
                    (None, true) => {
                        return Err("Supply Compose files, or a project_dir containing one.".into());
                    }
                    _ => project.files,
                };
                let source = Source {
                    files,
                    name: project.name,
                    env_files: project.env_files,
                    profiles: project.profiles,
                    project_dir: project.project_dir,
                };
                source.validate()?;
                Ok(Self::RunProject(source))
            }
            "studio_stop_project" => {
                let project: Named = decode(arguments)?;
                crate::compose::validate_name(&project.name)?;
                Ok(Self::StopProject(project.name))
            }
            "studio_container_logs" | "studio_container_inspect" => {
                let container: Container = decode(arguments)?;
                crate::docker::validate_container_id(&container.id)?;
                if name == "studio_container_logs" {
                    Ok(Self::ContainerLogs(container.id))
                } else {
                    Ok(Self::ContainerInspect(container.id))
                }
            }
            _ => Err("Unknown Studio tool.".into()),
        }
    }

    pub fn action(&self) -> Option<Action> {
        Some(match self {
            Self::LocalMachine(_) | Self::Cloud(_) | Self::Transfer(_) | Self::Kubernetes(_) => {
                return None;
            }
            Self::Projects => Action::Projects,
            Self::RunProject(source) => Action::Compose {
                source: source.clone(),
                up: true,
            },
            Self::StopProject(name) => Action::Project {
                name: name.clone(),
                action: ProjectAction::Stop,
            },
            Self::ContainerLogs(id) => Action::Logs(id.clone()),
            Self::ContainerInspect(id) => Action::Inspect(id.clone()),
        })
    }
}

pub fn tools() -> Value {
    let string = json!({"type":"string"});
    let strings = json!({"type":"array","items":{"type":"string"},"maxItems":32});
    let definitions = [
        (
            "studio_projects",
            "List projects",
            "List Studio's local Compose projects, their saved configuration and containers.",
            json!({}),
            json!([]),
            true,
        ),
        (
            "studio_run_project",
            "Run project",
            "Build and run a Compose project using Studio's selected engine, automatically preparing local tools and saving the project for the desktop. Supply files, or only project_dir to use the standard Compose files in that folder; use studio_container_inspect on the returned containers to get app addresses and published ports.",
            json!({"files":strings,"name":string,"env_files":strings,"profiles":strings,"project_dir":string}),
            json!([]),
            false,
        ),
        (
            "studio_stop_project",
            "Stop project",
            "Stop a local Compose project's service containers, preserving its data and saved configuration.",
            json!({"name":string}),
            json!(["name"]),
            false,
        ),
        (
            "studio_container_logs",
            "Read container logs",
            "Read a bounded snapshot of a local container's logs; get its exact ID from studio_projects.",
            json!({"id":string}),
            json!(["id"]),
            true,
        ),
        (
            "studio_container_inspect",
            "Inspect container",
            "Inspect a local container's state, published ports and automatic HTTPS app addresses without exposing environment variables or registry credentials. app_access reports setup/discovery status and URLs for the current container process; these URLs work on this computer while Studio is open. If discovery is pending, inspect again after it completes. Inspection does not perform app-address setup, open a browser or copy to the clipboard.",
            json!({"id":string}),
            json!(["id"]),
            true,
        ),
    ];
    let mut tools = definitions.into_iter().map(|(name,title,description,properties,required,read_only)| json!({
        "name":name,"title":title,"description":description,
        "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
        "annotations":{"readOnlyHint":read_only,"destructiveHint":!read_only,"openWorldHint":true}
    })).collect::<Vec<_>>();
    tools.extend(machines::tools());
    tools.extend(cloud::tools());
    tools.extend(transfers::tools());
    tools.extend(kubernetes::tools());
    json!({"tools":tools})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unknown_arguments_and_unscoped_container_names() {
        assert!(Operation::parse("studio_projects", json!({"endpoint":"other"})).is_err());
        assert!(Operation::parse("studio_container_logs", json!({"id":"--help"})).is_err());
        assert!(
            Operation::parse("studio_run_project", json!({"files":["relative.yaml"]})).is_err()
        );
        assert!(Operation::parse("studio_stop_project", json!({"name":"other;echo"})).is_err());
        assert!(Operation::parse("unknown", json!({})).is_err());
    }

    #[test]
    fn project_options_reach_the_existing_compose_operation() {
        let file = std::env::temp_dir().join("project with spaces/compose.yaml");
        let op = Operation::parse(
            "studio_run_project",
            json!({"files":[file],"name":"app","profiles":["dev"]}),
        )
        .unwrap();
        let Some(Action::Compose { source, up }) = op.action() else {
            panic!("wrong operation")
        };
        assert!(up);
        assert_eq!(source.files, [file]);
        assert_eq!(source.profiles, ["dev"]);
    }

    #[test]
    fn project_folder_alone_selects_its_standard_compose_file() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("compose.yaml");
        std::fs::write(&file, "services: {}\n").unwrap();
        let op =
            Operation::parse("studio_run_project", json!({"project_dir": folder.path()})).unwrap();
        let Some(Action::Compose { source, .. }) = op.action() else {
            panic!("wrong operation")
        };
        assert_eq!(source.files, [file]);
        assert_eq!(source.project_dir.as_deref(), Some(folder.path()));

        let empty = tempfile::tempdir().unwrap();
        assert!(
            Operation::parse("studio_run_project", json!({"project_dir": empty.path()})).is_err()
        );
        assert!(Operation::parse("studio_run_project", json!({})).is_err());
    }
}
