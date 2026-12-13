mod provider;
use super::*;
use smol_cloud::workspaces::{self, Grant, Mount};
use std::path::PathBuf;

#[derive(Clone)]
pub enum Operation {
    List,
    Create(String),
    Mount(String, PathBuf),
    Control(String, &'static str),
}
pub(super) struct Active {
    tenant: String,
    name: String,
    path: PathBuf,
    mount: Mount,
    closing: bool,
}
impl Backend {
    fn grant(&mut self, tenant: &str, name: &str) -> Result<Grant> {
        workspaces::validate(name).map_err(|e| e.to_string())?;
        decode(&self.request(
            Method::POST,
            &format!("/v1/workspaces/{name}/access"),
            Some(tenant),
            None,
        )?)
    }

    pub(super) fn service_mounts(&mut self) -> Vec<Event> {
        let mut stopped = Vec::new();
        for mut active in std::mem::take(&mut self.mounts) {
            if active
                .mount
                .poll(|| self.grant(&active.tenant, &active.name).ok())
                .unwrap_or(false)
            {
                self.mounts.push(active);
            } else if !active.closing {
                stopped.push(Event::WorkspaceStopped(active.tenant, active.name));
            }
        }
        stopped
    }

    pub(super) fn workspace(&mut self, tenant: String, op: Operation) -> Result<Event> {
        if tenant.trim().is_empty() {
            return Err("Select an account.".into());
        }
        let active = |a: &&Active| a.tenant == tenant && !a.closing;
        let mut message = None;
        let list = matches!(op, Operation::List | Operation::Create(_));
        match op {
            Operation::List => {}
            Operation::Create(name) => {
                workspaces::validate(&name).map_err(|e| e.to_string())?;
                self.request(
                    Method::POST,
                    "/v1/workspaces",
                    Some(&tenant),
                    Some(&json!({"name":name})),
                )?;
                message = Some(format!("Created {name}."));
            }
            Operation::Mount(name, path) => {
                if self.mounts.iter().filter(active).any(|a| a.name == name) {
                    return Err("Already mounted.".into());
                }
                let binary = provider::path()?;
                let grant = self.grant(&tenant, &name)?;
                let mount = Mount::start_with(binary.as_deref(), &name, &path, "20GiB", grant)
                    .map_err(|e| e.to_string())?;
                message = Some(format!("Mounted {name}."));
                self.mounts.push(Active {
                    tenant: tenant.clone(),
                    name,
                    path,
                    mount,
                    closing: false,
                });
            }
            Operation::Control(name, action) => {
                let path = self
                    .mounts
                    .iter()
                    .filter(active)
                    .find(|a| a.name == name)
                    .ok_or("Mount stopped. Refresh workspaces.")?
                    .path
                    .clone();
                let binary = provider::path()?;
                thread::scope(|s| {
                    let task =
                        s.spawn(|| workspaces::control_with(binary.as_deref(), action, &path));
                    while !task.is_finished() {
                        let _ = self.service_mounts();
                        thread::sleep(Duration::from_millis(100));
                    }
                    task.join()
                        .map_err(|_| "Mount control stopped.".to_string())?
                        .map_err(|e| e.to_string())
                })?;
                if action == "unmount" {
                    if let Some(active) = self
                        .mounts
                        .iter_mut()
                        .find(|a| a.tenant == tenant && a.name == name)
                    {
                        active.closing = true;
                    }
                    message = Some(format!("Published and unmounted {name}."));
                } else {
                    message = Some(format!("Published changes to {name}."));
                }
            }
        }
        let items = if list {
            Some(decode(&self.request(
                Method::GET,
                "/v1/workspaces",
                Some(&tenant),
                None,
            )?)?)
        } else {
            None
        };
        let mounted = self
            .mounts
            .iter()
            .filter(active)
            .map(|a| (a.name.clone(), a.path.clone()))
            .collect();
        Ok(Event::Workspaces {
            tenant,
            items,
            mounted,
            message,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::tests::{backend, server};

    #[test]
    fn creation_and_listing_use_the_selected_account() {
        let (url, requests, worker) = server(vec![
            (201, String::new()),
            (200, r#"[{"name":"dev","storedBytes":42}]"#.into()),
        ]);
        let mut b = backend(&url);
        assert!(
            b.workspace("team".into(), Operation::Create("../dev".into()))
                .is_err()
        );
        let Event::Workspaces {
            tenant,
            items: Some(items),
            ..
        } = b
            .workspace("team".into(), Operation::Create("dev".into()))
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(tenant, "team");
        assert_eq!(items[0].stored_bytes, 42);
        worker.join().unwrap();
        for method in ["post", "get"] {
            let request = requests.recv().unwrap().to_lowercase();
            assert!(request.starts_with(&format!("{method} /v1/workspaces ")));
            assert!(request.contains("smol-tenant: team"));
        }
    }
}
