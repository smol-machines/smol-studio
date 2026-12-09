use super::*;
use serde_json::json;
use smol_studio::agents::{Operation as AgentOperation, Request};

#[cfg(all(test, target_os = "linux"))]
mod tests;

enum Stage {
    Resolve,
    Run,
    Observe,
}
pub(super) struct Pending {
    request: Request,
    stage: Stage,
}
impl Pending {
    pub(super) fn reports_progress(&self) -> bool {
        !self.request.operation.is_observation()
    }
}

impl Studio {
    pub(super) fn submit_machine_agent(&mut self, request: Request) {
        self.machine_agent = Some(Pending {
            request,
            stage: Stage::Resolve,
        });
        self.submit_machine_agent_operation(Operation::Refresh);
    }

    fn submit_machine_agent_operation(&mut self, operation: Operation) {
        // Use the same submission path as the UI, including app-route holds,
        // command progress, inventory invalidation and shutdown ownership.
        self.submit(operation);
        if self.pending.is_none()
            && let Some(pending) = self.machine_agent.take()
        {
            let error = self
                .error
                .clone()
                .unwrap_or_else(|| "Studio could not start the machine operation.".into());
            if matches!(pending.stage, Stage::Observe) {
                pending
                    .request
                    .complete(Ok(json!({"completed":true,"inventory_error":error})));
            } else {
                pending.request.complete(Err(error));
            }
        }
    }

    pub(super) fn finish_machine_agent(&mut self, result: &Result<Payload, String>) {
        let Some(mut pending) = self.machine_agent.take() else {
            return;
        };
        let AgentOperation::LocalMachine(operation) = &pending.request.operation else {
            pending
                .request
                .complete(Err("Unexpected machine operation.".into()));
            return;
        };
        match (&pending.stage, result) {
            (Stage::Resolve, Ok(Payload::Machines(machines))) => {
                match operation.app_request(&self.runtime, machines) {
                    Ok(Some(app)) => {
                        self.cloud.submit_local_app_agent(pending.request, app);
                        return;
                    }
                    Err(error) => {
                        pending.request.complete(Err(error));
                        return;
                    }
                    Ok(None) => {}
                }
                match operation.prepare(machines) {
                    Ok(Some(action)) => {
                        pending.stage = Stage::Run;
                        self.machine_agent = Some(pending);
                        self.submit_machine_agent_operation(action);
                    }
                    Ok(None) => {
                        let value = operation.inventory(machines);
                        pending.request.complete(Ok(value));
                    }
                    Err(error) => pending.request.complete(Err(error)),
                }
            }
            (Stage::Run, Ok(Payload::Completed)) => {
                pending.stage = Stage::Observe;
                self.machine_agent = Some(pending);
                self.submit_machine_agent_operation(Operation::Refresh);
            }
            (Stage::Run, Ok(Payload::Logs { name, text } | Payload::Output { name, text })) => {
                let result = operation.result(name, text);
                pending.request.complete(result);
            }
            (Stage::Observe, Ok(Payload::Machines(machines))) => {
                let mut value = operation.inventory(machines);
                value["completed"] = json!(true);
                pending.request.complete(Ok(value));
            }
            (Stage::Observe, Err(error)) => {
                // A failed inventory refresh cannot turn an applied mutation
                // into a retryable failure (notably create or delete).
                pending
                    .request
                    .complete(Ok(json!({"completed":true,"inventory_error":error})));
            }
            (_, Err(error)) => pending.request.complete(Err(error.clone())),
            _ => pending
                .request
                .complete(Err("Unexpected machine worker response.".into())),
        }
    }
}
