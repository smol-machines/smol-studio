//! Desktop lifetime and setup orchestration. The UI only exchanges latest
//! commands/results; OS prompts and helper operations run on one owned worker.
#[cfg(any(target_os = "macos", test))]
use super::engine::Client;
use super::{proxy::Gateway, session::Session};
#[cfg(any(target_os = "macos", test))]
mod identity;
#[cfg(any(target_os = "macos", test))]
mod install;
#[cfg(target_os = "macos")]
use install::install_script;
use std::{
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::reserve_before_threads;

/// Explicit setup from the packaged executable, sharing the desktop's native
/// authorization and trust flow. Requires the desktop to be closed first.
#[cfg(target_os = "macos")]
pub fn setup_local_apps() -> Result<(), String> {
    let _instance = crate::preferences::instance_lock().map_err(|e| e.to_string())?;
    macos::Platform::new()
        .setup(&AtomicBool::new(false))
        .map_err(|problem| match problem {
            Problem::Failure(message) => message,
            Problem::Setup => "Local app setup did not complete.".into(),
        })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Waiting,
    Starting,
    NeedsSetup,
    Ready,
    RestartRequired,
    Failed(String),
    Unsupported,
}
#[derive(Debug)]
pub enum Problem {
    Setup,
    Failure(String),
}
impl From<String> for Problem {
    fn from(value: String) -> Self {
        Self::Failure(value)
    }
}
pub(crate) struct Running {
    pub _gateway: Gateway,
    pub session: Session,
}
#[cfg(any(target_os = "macos", test))]
pub(crate) type Wake = Arc<dyn Fn() + Send + Sync>;
#[cfg(any(target_os = "macos", test))]
pub(crate) trait Platform: Send + 'static {
    fn retry_credentials(&mut self) {}
    fn start(
        &mut self,
        client: Client,
        cancel: &AtomicBool,
        authorize: bool,
        wake: Wake,
    ) -> Result<Running, Problem>;
    fn setup(&mut self, cancel: &AtomicBool) -> Result<(), Problem>;
}
struct Command {
    revision: u64,
    socket: PathBuf,
    setup: bool,
    retry_credentials: bool,
    cancel: Arc<AtomicBool>,
}
struct Mailbox {
    command: Option<Command>,
    result: Option<(u64, Result<Option<Running>, Problem>)>,
    revision: u64,
    closed: bool,
    setting_up: bool,
}
struct Shared {
    state: Mutex<Mailbox>,
    changed: Condvar,
}
pub struct Controller {
    shared: Arc<Shared>,
    cancel: Arc<AtomicBool>,
    target: Option<PathBuf>,
    running: Option<Running>,
    phase: Phase,
}
impl Controller {
    #[cfg(target_os = "macos")]
    pub fn native(wake: impl Fn() + Send + Sync + 'static) -> std::io::Result<Self> {
        Self::with_platform(macos::Platform::new(), Arc::new(wake))
    }
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn with_platform(mut platform: impl Platform, wake: Wake) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(Mailbox {
                command: None,
                result: None,
                revision: 0,
                closed: false,
                setting_up: false,
            }),
            changed: Condvar::new(),
        });
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("studio-app-setup".into())
            .spawn(move || {
                loop {
                    let command = {
                        let mut state = worker.state.lock().unwrap();
                        while state.command.is_none() && !state.closed {
                            state = worker.changed.wait(state).unwrap();
                        }
                        if state.closed {
                            return;
                        }
                        let command = state.command.take().unwrap();
                        state.setting_up = command.setup;
                        command
                    };
                    if command.retry_credentials {
                        platform.retry_credentials();
                    }
                    let result = if command.setup {
                        platform.setup(&command.cancel).map(|()| None)
                    } else {
                        Client::new(command.socket)
                            .map_err(|e| Problem::Failure(e.to_string()))
                            .and_then(|client| {
                                platform.start(
                                    client,
                                    &command.cancel,
                                    command.retry_credentials,
                                    wake.clone(),
                                )
                            })
                            .map(Some)
                    };
                    let old = {
                        let mut state = worker.state.lock().unwrap();
                        state.setting_up = false;
                        if state.closed
                            || command.revision != state.revision
                            || command.cancel.load(Ordering::Acquire)
                        {
                            drop(state);
                            drop(result);
                            wake();
                            continue;
                        }
                        state.result.replace((command.revision, result))
                    };
                    drop(old);
                    wake();
                }
            })?;
        Ok(Self {
            shared,
            cancel: Arc::new(AtomicBool::new(false)),
            target: None,
            running: None,
            phase: Phase::Waiting,
        })
    }
    pub fn select(&mut self, endpoint: Option<&str>) {
        let socket = endpoint
            .and_then(|s| s.strip_prefix("unix://"))
            .map(PathBuf::from)
            .filter(|p| p.is_absolute());
        if self.target == socket {
            return;
        }
        self.cancel.store(true, Ordering::Release);
        self.running = None;
        self.target = socket;
        self.request(false, false);
    }
    pub fn retry(&mut self) {
        self.request(false, true);
    }
    pub fn setup(&mut self) {
        self.request(true, true);
    }
    fn request(&mut self, setup: bool, retry_credentials: bool) {
        self.cancel.store(true, Ordering::Release);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.running = None;
        let mut state = self.shared.state.lock().unwrap();
        state.revision = state.revision.wrapping_add(1);
        let old = state.result.take();
        state.command = self.target.clone().map(|socket| Command {
            revision: state.revision,
            socket,
            setup,
            retry_credentials,
            cancel: self.cancel.clone(),
        });
        self.phase = if state.command.is_some() {
            Phase::Starting
        } else {
            Phase::Waiting
        };
        self.shared.changed.notify_one();
        drop(state);
        drop(old);
    }
    pub fn poll(&mut self) {
        let result = self.shared.state.lock().unwrap().result.take();
        if let Some((_, result)) = result {
            match result {
                Ok(Some(running)) => {
                    self.running = Some(running);
                    self.phase = Phase::Ready;
                }
                Ok(None) => self.phase = Phase::RestartRequired,
                Err(Problem::Setup) => self.phase = Phase::NeedsSetup,
                Err(Problem::Failure(error)) => self.phase = Phase::Failed(error),
            }
        }
    }
    pub fn phase(&self) -> &Phase {
        &self.phase
    }
    /// Keep normal quit/restart guards active until an explicit setup operation
    /// has returned, even if its target was changed while an OS prompt was open.
    pub fn setting_up(&self) -> bool {
        let state = self.shared.state.lock().unwrap();
        state.setting_up || state.command.as_ref().is_some_and(|c| c.setup)
    }
    pub fn session(&self) -> Option<super::session::State> {
        self.running.as_ref().map(|r| r.session.state())
    }
    /// Inspection never runs setup, opens an OS prompt, or starts another gateway.
    pub fn access(
        &self,
        details: &crate::container_details::ContainerDetails,
    ) -> super::access::Access {
        use super::access::{Access, Status};
        match &self.phase {
            Phase::Ready => Access::from_session(details, self.session().as_ref()),
            Phase::Waiting => Access::unavailable(Status::Waiting, "Waiting for local workloads."),
            Phase::Starting => {
                Access::unavailable(Status::Starting, "Preparing local app addresses.")
            }
            Phase::NeedsSetup => Access::unavailable(
                Status::SetupRequired,
                "Enable local app addresses in Studio's container App access card; this requires user consent.",
            ),
            Phase::RestartRequired => Access::unavailable(
                Status::RestartRequired,
                "Restart Studio to activate app addresses.",
            ),
            Phase::Failed(error) => Access::unavailable(Status::Failed, error),
            Phase::Unsupported => Access::unavailable(
                Status::Unsupported,
                "Automatic app addresses are unavailable for this engine.",
            ),
        }
    }
    pub fn refresh(&self) {
        if let Some(running) = &self.running {
            running.session.refresh();
        }
    }
}
impl Drop for Controller {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        let mut state = self.shared.state.lock().unwrap();
        state.closed = true;
        state.command = None;
        let result = state.result.take();
        self.shared.changed.notify_one();
        drop(state);
        drop(result);
        // A credential prompt may outlive this controller. No UI join waits on it;
        // the one worker discards its result and releases resources on return.
    }
}

#[cfg(test)]
mod tests;
