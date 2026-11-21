use eframe::egui;
use serde_json::Value;
use smol_studio::agents::{Operation, Request};
use smol_studio::runtime::Runtime;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

struct Pending {
    runtime: Runtime,
    request: Option<Request>,
    receiver: mpsc::Receiver<Result<Value, String>>,
    cancel: Arc<AtomicBool>,
    mutating: bool,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(request) = self.request.take() {
            request.complete(Err(
                "Kubernetes agent operation stopped; inspect the cluster before retrying.".into(),
            ));
        }
    }
}

#[derive(Default)]
pub struct KubernetesAgent {
    agent: Option<Pending>,
    activity: String,
}
impl KubernetesAgent {
    pub fn status(&self) -> &str {
        &self.activity
    }

    pub fn agent_active(&self) -> bool {
        self.agent.is_some()
    }
    pub fn mutating(&self) -> bool {
        self.agent.as_ref().is_some_and(|a| a.mutating)
    }

    pub fn stop_agent(&mut self) {
        if let Some(pending) = &self.agent {
            pending.cancel.store(true, Ordering::Release);
            if pending.mutating {
                self.activity = "Stopping Kubernetes operation…".into();
            }
        }
    }

    pub fn submit_agent(&mut self, ctx: &egui::Context, runtime: &Runtime, request: Request) {
        if self.agent_active() {
            request.complete(Err(
                "Another Kubernetes operation is running. Retry when it finishes.".into(),
            ));
            return;
        }
        let Operation::Kubernetes(operation) = &request.operation else {
            request.complete(Err("Unexpected Kubernetes agent operation.".into()));
            return;
        };
        let operation = operation.clone();
        let mutating = !operation.is_observation();
        if mutating {
            self.activity = operation.label();
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let worker_runtime = runtime.clone();
        let repaint = ctx.clone();
        self.agent = Some(Pending {
            runtime: runtime.clone(),
            request: Some(request),
            receiver,
            cancel,
            mutating,
        });
        std::thread::spawn(move || {
            let result = operation.execute(&worker_runtime, &worker_cancel);
            let _ = sender.send(result);
            repaint.request_repaint();
        });
    }

    pub fn poll_agent(&mut self, runtime: &Runtime) {
        if self.agent.as_ref().is_some_and(|a| a.runtime != *runtime) {
            self.agent = None;
            return;
        }
        let result = self
            .agent
            .as_ref()
            .and_then(|a| match a.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(
                    "The Kubernetes agent worker stopped; inspect the cluster before retrying."
                        .into(),
                )),
                Err(mpsc::TryRecvError::Empty) => None,
            });
        let Some(result) = result else {
            return;
        };
        let mut pending = self.agent.take().unwrap();
        if pending.mutating {
            self.activity = if result.is_ok() {
                "Kubernetes agent operation finished"
            } else {
                "Kubernetes agent operation needs attention"
            }
            .into();
        }
        pending.request.take().unwrap().complete(result);
    }
}
