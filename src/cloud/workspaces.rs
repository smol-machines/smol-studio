mod provider;
mod startup;
use super::*;
use smol_cloud::workspaces::{self, Mount};
use std::path::PathBuf;

#[derive(Clone)]
pub enum Operation {
    List,
    Create(String),
    Mount(String, PathBuf, bool, bool),
    Control(String, &'static str),
}
pub(super) struct Active {
    tenant: String,
    name: String,
    path: PathBuf,
    mount: Mount,
    closing: bool,
    reader: bool,
    binary: Option<PathBuf>,
    check: Option<thread::JoinHandle<String>>,
    next: std::time::Instant,
}
impl Backend {
    fn broker(
        &mut self,
        tenant: &str,
        name: &str,
        reader: bool,
        msg: Option<Value>,
    ) -> Option<Value> {
        workspaces::validate(name).ok()?;
        let suffix = if msg.is_some() {
            "session".to_owned()
        } else {
            format!("access?protocol=2&reader={reader}")
        };
        decode(
            &self
                .request(
                    Method::POST,
                    &format!("/v1/workspaces/{name}/{suffix}"),
                    Some(tenant),
                    msg.as_ref(),
                )
                .ok()?,
        )
        .ok()
    }

    pub(super) fn service_mounts(&mut self) -> Vec<Event> {
        let mut stopped = Vec::new();
        for mut active in std::mem::take(&mut self.mounts) {
            if active
                .mount
                .service(|msg| self.broker(&active.tenant, &active.name, active.reader, msg))
                .unwrap_or(false)
            {
                if active.check.as_ref().is_some_and(|t| t.is_finished())
                    && let Some(task) = active.check.take()
                {
                    let status = task.join().unwrap_or_default();
                    stopped.push(Event::WorkspaceStatus(
                        active.tenant.clone(),
                        active.name.clone(),
                        status,
                    ));
                }
                if !active.closing
                    && active.check.is_none()
                    && std::time::Instant::now() >= active.next
                {
                    active.next = std::time::Instant::now() + Duration::from_secs(4);
                    let path = active.path.clone();
                    let binary = active.binary.clone();
                    let reader = active.reader;
                    active.check = Some(thread::spawn(move || {
                        workspaces::control_with(binary.as_deref(), "status", &path)
                            .map(|s| summary(&s, reader))
                            .unwrap_or_else(|_| "Status unavailable".into())
                    }));
                }
                self.mounts.push(active);
            } else if !active.closing {
                stopped.push(Event::WorkspaceStopped(active.tenant, active.name));
            }
        }
        stopped
    }

    pub(super) fn workspace(&mut self, tenant: String, op: Operation) -> Result<Event> {
        self.workspace_inner(tenant, op, false)
    }
    fn workspace_inner(&mut self, tenant: String, op: Operation, resuming: bool) -> Result<Event> {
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
            Operation::Mount(name, path, reader, remember) => {
                if self.mounts.iter().filter(active).any(|a| a.name == name) {
                    return Err("Already mounted.".into());
                }
                let binary = provider::path()?;
                let mount = Mount::attach(
                    binary.as_deref(),
                    &name,
                    &path,
                    "20GiB",
                    reader,
                    |mut msg| {
                        if resuming
                            && let Some(request) = msg.as_mut()
                            && request["action"] == "acquire"
                        {
                            request["action"] = json!("resume");
                        }
                        self.broker(&tenant, &name, reader, msg)
                    },
                )
                .map_err(|e| e.to_string())?;
                message = Some(
                    if !resuming
                        && self
                            .save_mount(&tenant, &name, remember.then_some((&path, reader)))
                            .is_err()
                    {
                        format!("Mounted {name}. Could not update startup settings.")
                    } else {
                        format!("Mounted {name}.")
                    },
                );
                self.mounts.push(Active {
                    tenant: tenant.clone(),
                    name,
                    path,
                    mount,
                    closing: false,
                    reader,
                    binary,
                    check: None,
                    next: std::time::Instant::now(),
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
                    message = Some(if self.save_mount(&tenant, &name, None).is_err() {
                        format!("Unmounted {name}. Could not clear startup settings.")
                    } else {
                        format!("Unmounted {name}.")
                    });
                } else if action == "take" {
                    message = Some(format!(
                        "Requested write access to {name}. Wait for Writer before editing."
                    ));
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

fn summary(s: &str, reader: bool) -> String {
    let fields = s.split(" path=").next().unwrap_or_default();
    let val = |k: &str| {
        fields
            .split_whitespace()
            .filter_map(|p| p.split_once('='))
            .find(|(name, _)| *name == k)
            .map(|(_, v)| v)
            .unwrap_or_default()
    };
    let num = |k| val(k).parse::<u64>().unwrap_or_default();
    let role = match val("role") {
        "writer" => "Writer",
        "reader" if reader => "Read only",
        "reader" => "Reader",
        "waiting" => "Waiting for writer",
        "draining" => "Transferring",
        "refreshing" => "Refreshing",
        "offline" => "Lease expired",
        _ => "Unknown",
    };
    let sync = if val("upload_failed") == "true" {
        "Upload failed"
    } else if val("disconnected") == "true" {
        "Disconnected"
    } else if val("pending") == "true" {
        "Changes pending"
    } else if val("pending") == "false" {
        "No pending edits"
    } else {
        "Automatic uploads"
    };
    let used = num("hydrated_bytes") / 1048576 + num("dirty_slots") + num("clean_slots");
    format!(
        "{role} · {sync} · {used} MiB cached / {} MiB target",
        num("cache_bytes") / 1048576
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::tests::{backend, server};

    #[test]
    fn status_distinguishes_pending_and_readonly() {
        let s = "role=reader pending=true dirty_slots=1 clean_slots=3 cache_bytes=8388608 path=/x role=writer";
        assert_eq!(
            summary(s, true),
            "Read only · Changes pending · 4 MiB cached / 8 MiB target"
        );
        assert!(summary(s, false).starts_with("Reader ·"));
    }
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
