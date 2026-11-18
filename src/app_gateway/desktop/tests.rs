use super::*;
use std::{sync::atomic::AtomicUsize, time::Duration};

#[derive(Default)]
struct Gate {
    entered: AtomicUsize,
    authorizations: Mutex<Vec<bool>>,
    blocked: Mutex<bool>,
    release: Condvar,
    finished: AtomicBool,
}
struct Fake(Arc<Gate>);
#[test]
fn agent_inspection_reports_setup_without_starting_a_worker_operation() {
    use crate::app_gateway::access::Status;
    let gate = Arc::new(Gate::default());
    let mut controller = Controller::with_platform(Fake(gate.clone()), Arc::new(|| {})).unwrap();
    let details = crate::container_details::ContainerDetails::parse(br#"{"Id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","Name":"/web","State":{"Status":"running","StartedAt":"now"},"Config":{},"NetworkSettings":{}}"#).unwrap();
    for (phase, expected) in [
        (Phase::Waiting, Status::Waiting),
        (Phase::Starting, Status::Starting),
        (Phase::NeedsSetup, Status::SetupRequired),
        (Phase::RestartRequired, Status::RestartRequired),
        (Phase::Unsupported, Status::Unsupported),
        (Phase::Failed("failed".into()), Status::Failed),
    ] {
        controller.phase = phase;
        let access = controller.access(&details);
        assert_eq!(access.status, expected);
        assert!(access.urls.is_empty());
        assert!(!controller.setting_up());
    }
    assert_eq!(gate.entered.load(Ordering::SeqCst), 0);
    assert!(controller.shared.state.lock().unwrap().command.is_none());
}
impl Fake {
    fn wait(&self) {
        self.0.entered.fetch_add(1, Ordering::SeqCst);
        let mut blocked = self.0.blocked.lock().unwrap();
        while *blocked {
            blocked = self.0.release.wait(blocked).unwrap();
        }
    }
}
impl Drop for Fake {
    fn drop(&mut self) {
        self.0.finished.store(true, Ordering::Release);
    }
}
impl Platform for Fake {
    fn start(
        &mut self,
        client: Client,
        _: &AtomicBool,
        authorize: bool,
        _: Wake,
    ) -> Result<Running, Problem> {
        self.0.authorizations.lock().unwrap().push(authorize);
        self.wait();
        Err(Problem::Failure(
            client.socket().to_string_lossy().into_owned(),
        ))
    }
    fn setup(&mut self, _: &AtomicBool) -> Result<(), Problem> {
        self.wait();
        Ok(())
    }
}
#[test]
fn setup_remains_a_mutation_until_a_cancelled_prompt_returns() {
    let gate = Arc::new(Gate::default());
    let mut controller = Controller::with_platform(Fake(gate.clone()), Arc::new(|| {})).unwrap();
    controller.select(Some("unix:///local.sock"));
    until(|| {
        controller.poll();
        matches!(controller.phase(), Phase::Failed(_))
    });
    *gate.blocked.lock().unwrap() = true;
    let release = Unblock(gate.clone());
    controller.setup();
    assert!(controller.setting_up());
    until(|| gate.entered.load(Ordering::SeqCst) == 2);
    controller.select(None);
    assert_eq!(controller.phase(), &Phase::Waiting);
    assert!(controller.setting_up());
    drop(release);
    until(|| !controller.setting_up());
    controller.poll();
    assert_eq!(controller.phase(), &Phase::Waiting);
}

#[test]
fn completed_setup_releases_the_quit_guard_and_requests_restart() {
    let gate = Arc::new(Gate::default());
    let mut controller = Controller::with_platform(Fake(gate), Arc::new(|| {})).unwrap();
    controller.select(Some("unix:///local.sock"));
    until(|| {
        controller.poll();
        matches!(controller.phase(), Phase::Failed(_))
    });
    controller.setup();
    until(|| {
        controller.poll();
        controller.phase() == &Phase::RestartRequired
    });
    assert!(!controller.setting_up());
}
fn until(mut condition: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !condition() {
        assert!(
            std::time::Instant::now() < deadline,
            "controller did not converge"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}
struct Unblock(Arc<Gate>);
impl Drop for Unblock {
    fn drop(&mut self) {
        *self.0.blocked.lock().unwrap() = false;
        self.0.release.notify_all();
    }
}
#[test]
fn stale_start_is_discarded_and_many_target_changes_coalesce_to_the_latest() {
    let gate = Arc::new(Gate::default());
    *gate.blocked.lock().unwrap() = true;
    let mut controller = Controller::with_platform(Fake(gate.clone()), Arc::new(|| {})).unwrap();
    let release = Unblock(gate.clone());
    controller.select(Some("unix:///old.sock"));
    until(|| gate.entered.load(Ordering::SeqCst) == 1);
    for n in 0..100 {
        controller.select(Some(&format!("unix:///new-{n}.sock")));
    }
    drop(release);
    until(|| {
        controller.poll();
        matches!(controller.phase(),Phase::Failed(error) if error=="/new-99.sock")
    });
    assert_eq!(gate.entered.load(Ordering::SeqCst), 2);
    controller.select(Some("tcp://remote.example:2375"));
    assert_eq!(controller.phase(), &Phase::Waiting);
    controller.poll();
    assert_eq!(controller.phase(), &Phase::Waiting);
}
#[test]
fn setup_requires_a_selected_local_engine_and_drop_never_joins_a_prompt() {
    let gate = Arc::new(Gate::default());
    *gate.blocked.lock().unwrap() = true;
    let mut controller = Controller::with_platform(Fake(gate.clone()), Arc::new(|| {})).unwrap();
    let release = Unblock(gate.clone());
    controller.setup();
    assert_eq!(controller.phase(), &Phase::Waiting);
    controller.select(Some("unix:///local.sock"));
    until(|| gate.entered.load(Ordering::SeqCst) == 1);
    let start = std::time::Instant::now();
    drop(controller);
    assert!(start.elapsed() < Duration::from_secs(1));
    drop(release);
    until(|| gate.finished.load(Ordering::Acquire));
}
#[test]
fn privileged_install_script_quotes_paths_and_rejects_invalid_hashes() {
    use std::io::Write;
    let path =
        std::path::Path::new("/Applications/Studio's $(not-a-command) app/Contents/Helpers/helper");
    let script = super::install::install_script(path, &"a".repeat(64)).unwrap();
    assert!(script.contains(
        "/bin/cp '/Applications/Studio'\\''s $(not-a-command) app/Contents/Helpers/helper'"
    ));
    assert!(super::install::install_script(path, "hash; touch /tmp/anything").is_err());
    let mut parser = std::process::Command::new("/bin/sh")
        .arg("-n")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    parser
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    assert!(parser.wait().unwrap().success()); // Parse only; no privileged action executes.
}

#[test]
fn explicit_authorization_does_not_carry_over_to_automatic_starts() {
    let gate = Arc::new(Gate::default());
    let mut controller = Controller::with_platform(Fake(gate.clone()), Arc::new(|| {})).unwrap();
    controller.select(Some("unix:///local.sock"));
    until(|| {
        controller.poll();
        matches!(controller.phase(), Phase::Failed(_))
    });
    controller.retry();
    until(|| {
        controller.poll();
        matches!(controller.phase(), Phase::Failed(_))
    });
    controller.select(Some("unix:///other.sock"));
    until(|| {
        controller.poll();
        matches!(controller.phase(), Phase::Failed(_))
    });
    controller.setup();
    until(|| {
        controller.poll();
        controller.phase() == &Phase::RestartRequired
    });
    controller.select(Some("unix:///local.sock"));
    until(|| {
        controller.poll();
        matches!(controller.phase(), Phase::Failed(_))
    });
    assert_eq!(
        *gate.authorizations.lock().unwrap(),
        [false, true, false, false]
    );
}
