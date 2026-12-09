use super::*;
use serde_json::{Value, json};
use smol_studio::agents::{Cloud, Operation, Request};

enum Stage {
    Resolve,
    Run,
    Observe,
    LocalApp(smol_studio::app_routes::Request),
}
pub(super) struct Pending {
    request: Request,
    stage: Stage,
    created: Option<String>,
}

impl CloudView {
    pub fn agent_active(&self) -> bool {
        self.agent.is_some() || self.transfer_agent_active()
    }
    pub fn agent_progress_active(&self) -> bool {
        self.agent
            .as_ref()
            .is_some_and(|p| !p.request.operation.is_observation())
            || self.transfer_agent_progress_active()
    }

    pub fn submit_agent(&mut self, request: Request) {
        if self.pending || self.agent.is_some() || self.modal_open() || self.device.is_some() {
            request.complete(Err(
                "Studio is busy with another cloud operation or sign-in; retry when it finishes."
                    .into(),
            ));
            return;
        }
        self.agent = Some(Pending {
            request,
            stage: Stage::Resolve,
            created: None,
        });
        self.send_agent(Action::Refresh {
            tenant: self.tenant.clone(),
        });
    }

    pub fn submit_local_app_agent(
        &mut self,
        request: Request,
        app: smol_studio::app_routes::Request,
    ) {
        if self.pending || self.agent_active() || self.modal_open() || self.device.is_some() {
            request.complete(Err(
                "Studio is busy with another app or account operation; retry when it finishes."
                    .into(),
            ));
            return;
        }
        self.agent = Some(Pending {
            request,
            stage: Stage::LocalApp(app.clone()),
            created: None,
        });
        self.send_agent(Action::OpenApp {
            request: app,
            copy: true,
        });
    }

    fn send_agent(&mut self, action: Action) {
        self.send(action);
        if !self.pending
            && let Some(pending) = self.agent.take()
        {
            let error = self
                .error
                .clone()
                .unwrap_or_else(|| "Studio could not start the cloud operation.".into());
            finish_error(pending, error);
        }
    }

    pub(super) fn finish_agent(&mut self, event: Event) {
        let Some(mut pending) = self.agent.take() else {
            return;
        };
        if let Stage::LocalApp(expected) = &pending.stage {
            match event {
                Event::AppOpened { request, url, .. } if &request == expected => {
                    let smol_studio::app_routes::Request::Local { name, guest, .. } = &request
                    else {
                        unreachable!()
                    };
                    let value = json!({"location":"local","name":name,"port":guest,"url":url,"available_while":"Studio is open on this computer"});
                    self.app_links.retain(|(key, _)| key != &request);
                    if self.app_links.len() >= 128 {
                        self.app_links.remove(0);
                    }
                    self.app_links.push((request, url));
                    self.app_error = None;
                    pending.request.complete(Ok(value));
                }
                Event::Error(error) => {
                    self.app_error = Some((expected.clone(), error.clone()));
                    pending.request.complete(Err(error));
                }
                _ => pending.request.complete(Err(
                    "The app response did not match the requested local machine and port.".into(),
                )),
            }
            return;
        }
        let Operation::Cloud(operation) = &pending.request.operation else {
            pending
                .request
                .complete(Err("Unexpected cloud agent operation.".into()));
            return;
        };
        match (&pending.stage, event) {
            (Stage::Resolve, Event::Snapshot { tenant, snapshot }) => {
                if tenant != self.tenant {
                    pending.request.complete(Err(
                        "Studio's selected account changed; list cloud machines again.".into(),
                    ));
                    return;
                }
                let action = operation.prepare(&snapshot);
                self.apply_agent_snapshot(*snapshot);
                match action {
                    Ok(Some(action)) => {
                        pending.stage = Stage::Run;
                        self.agent = Some(pending);
                        self.send_agent(action);
                    }
                    Ok(None) => {
                        let value = operation.inventory(&self.snapshot, None);
                        pending.request.complete(Ok(value));
                    }
                    Err(error) => pending.request.complete(Err(error)),
                }
            }
            (Stage::Run, Event::Created { tenant, id }) => {
                if tenant.as_deref() != operation.account() {
                    pending.request.complete(Ok(json!({"completed":true,"id":id,"inventory_error":"Cloud response account did not match the request; refresh the account before proceeding."})));
                    return;
                }
                pending.created = Some(id.clone());
                self.selected = Some(id);
                self.focus_selected = true;
                self.clear_machine_output();
                self.observe_agent(pending);
            }
            (Stage::Run, Event::Completed) => self.observe_agent(pending),
            (Stage::Observe, Event::Snapshot { tenant, snapshot }) => {
                if tenant.as_deref() != operation.account()
                    || snapshot
                        .identity
                        .as_ref()
                        .and_then(|i| i.tenant_id.as_deref())
                        != operation.account()
                {
                    finish_error(
                        pending,
                        "Cloud returned a different account during the final inventory refresh."
                            .into(),
                    );
                    return;
                }
                let mut value = operation.inventory(&snapshot, pending.created.as_deref());
                value["completed"] = json!(true);
                if let Some(id) = &pending.created {
                    value["created_id"] = json!(id);
                }
                self.apply_agent_snapshot(*snapshot);
                pending.request.complete(Ok(value));
            }
            (
                Stage::Run,
                Event::Output {
                    tenant, id, text, ..
                },
            ) => {
                let (text, truncated) = bounded_text(&text);
                complete_machine(
                    pending,
                    tenant,
                    id,
                    Ok(json!({"text":text,"truncated":truncated})),
                );
            }
            (Stage::Run, Event::CommandFinished { tenant, id, result }) => {
                let value = result.and_then(|output| {
                    if let Some(job) = operation.job_result(
                        &String::from_utf8_lossy(&output.stdout_bytes()),
                        output.exit_code.map_or(-1, i64::from),
                    ) {
                        return job;
                    }
                    let (stdout,out_cut) = bounded_text(&String::from_utf8_lossy(&output.stdout_bytes()));
                    let (stderr,err_cut) = bounded_text(&String::from_utf8_lossy(&output.stderr_bytes()));
                    Ok(json!({"exit_code":output.exit_code,"stdout":stdout,"stderr":stderr,
                        "stdout_truncated":out_cut || (output.stdout_b64.is_none() && output.stdout_truncated == Some(true)),
                        "stderr_truncated":err_cut || (output.stderr_b64.is_none() && output.stderr_truncated == Some(true))}))
                });
                complete_machine(pending, tenant, id, value);
                // Keep the desktop inventory fresh after an arbitrary command.
                self.valid = false;
                self.refresh();
            }
            (Stage::Run, Event::LogError { tenant, id, error }) => {
                complete_machine(pending, tenant, id, Err(error))
            }
            (Stage::Run, Event::AppOpened { request, url, .. }) => {
                let smol_studio::app_routes::Request::Cloud { tenant, id, guest } = &request else {
                    pending
                        .request
                        .complete(Err("Unexpected app location.".into()));
                    return;
                };
                let response = json!({"url":url,"port":guest,"available_while":"Studio is open on this computer"});
                let tenant = tenant.clone();
                let id = id.clone();
                self.app_links.retain(|(key, _)| key != &request);
                if self.app_links.len() >= 128 {
                    self.app_links.remove(0);
                }
                self.app_links.push((request, url));
                self.app_error = None;
                // Agents receive the URL; do not steal clipboard or browser focus.
                complete_machine(pending, tenant, id, Ok(response));
            }
            (_, Event::Error(error)) => {
                self.valid = false;
                self.error = Some(error.clone());
                finish_error(pending, error);
            }
            _ => finish_error(pending, "Unexpected cloud worker response.".into()),
        }
    }

    fn observe_agent(&mut self, mut pending: Pending) {
        let Operation::Cloud(operation) = &pending.request.operation else {
            unreachable!()
        };
        let tenant = operation.account().map(str::to_owned);
        pending.stage = Stage::Observe;
        self.valid = false;
        self.agent = Some(pending);
        self.send_agent(Action::Refresh { tenant });
    }

    pub(super) fn apply_agent_snapshot(&mut self, snapshot: Snapshot) {
        self.snapshot = snapshot;
        self.valid = true;
        self.last = Instant::now();
        self.error = None;
        if !self
            .snapshot
            .machines
            .iter()
            .any(|m| Some(&m.id) == self.selected.as_ref())
        {
            self.selected = self.snapshot.machines.first().map(|m| m.id.clone());
            self.clear_machine_output();
        }
    }
}

// Leave room for JSON escaping in both the desktop frame and MCP text envelope.
fn bounded_text(text: &str) -> (String, bool) {
    let mut end = text.len().min(128 * 1024);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), end < text.len())
}

fn finish_error(pending: Pending, error: String) {
    if matches!(pending.stage, Stage::Observe) {
        let account = match &pending.request.operation {
            Operation::Cloud(op) => op.account(),
            _ => None,
        };
        let value = json!({"completed":true,"location":"cloud","account":account,"created_id":pending.created,"inventory_error":error});
        pending.request.complete(Ok(value));
    } else {
        pending.request.complete(Err(error));
    }
}

fn complete_machine(
    pending: Pending,
    tenant: Option<String>,
    id: String,
    result: Result<Value, String>,
) {
    let Operation::Cloud(Cloud::Machine {
        account,
        id: expected,
        ..
    }) = &pending.request.operation
    else {
        pending
            .request
            .complete(Err("Unexpected cloud machine response.".into()));
        return;
    };
    if tenant.as_deref() != Some(account) || &id != expected {
        pending.request.complete(Err(
            "Cloud response did not match the requested account and machine.".into(),
        ));
        return;
    }
    pending.request.complete(result.map(|mut value| {
        value["location"] = json!("cloud");
        value["account"] = json!(tenant);
        value["id"] = json!(id);
        value
    }));
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
