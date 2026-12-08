use super::*;
use crate::app_routes::tests::{App, fetch};
use crate::model::Operation;
use serde_json::json;
use std::{
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{Weak, mpsc},
    time::Instant,
};

struct Fixture {
    state: tempfile::TempDir,
    cli: Arc<tempfile::TempDir>,
}
impl Fixture {
    fn path(&self) -> &Path {
        self.state.path()
    }
}

fn profile(root: &Path, state: &str, pid: Option<u32>, created: u64, host: u16) {
    let value = json!({"name":"dev","state":state,"pid":pid,"created_at":created,
        "cpus":1,"memory_mib":512,"network":true,"storage_gb":1,"overlay_gb":1,
        "mounts":0,"ports":2,"shared_folders":[],"port_mappings":[
            {"host":host,"guest":3000,"protocol":"tcp"},
            {"host":host,"guest":3001,"protocol":"tcp"}]});
    fs::write(root.join("next.json"), value.to_string()).unwrap();
    fs::rename(root.join("next.json"), root.join("status.json")).unwrap();
}
fn cli_fixture() -> Arc<tempfile::TempDir> {
    // Fresh executable scripts can take seconds to launch concurrently on macOS.
    // Initialize the mock CLIs before timing status reads, as we do for the HTTP
    // server. State and synchronization files still belong to each test. A weak
    // reference lets the last fixture remove the shared executables.
    static CLI: Mutex<Weak<tempfile::TempDir>> = Mutex::new(Weak::new());
    let mut cached = CLI.lock().unwrap();
    if let Some(cli) = cached.upgrade() {
        return cli;
    }
    let cli = Arc::new(tempfile::tempdir().unwrap());
    for name in ["smol", "smol-upgraded"] {
        let path = cli.path().join(name);
        crate::test_support::write_executable(
            &path,
            r#"#!/bin/sh
[ "$1" = --fixture-ready ] && exit 0
[ "$1" = machine ] || exit 90
printf '%s\n' "$*" >> "$SMOLVM_DATA_DIR/calls"
case "$2" in
ls)
    case "$*" in
    'machine ls --local --json --watch --name dev'|'machine ls --local --json --watch --name dev --name other') ;;
    *) exit 93;;
    esac
    sequence=0
    while :; do
        smol_test_snapshot=$(cat "$SMOLVM_DATA_DIR/status.json")
        touch "$SMOLVM_DATA_DIR/entered"
        while [ -e "$SMOLVM_DATA_DIR/read-hold" ]; do sleep 0.01; done
        sequence=$((sequence + 1))
        printf '{"version":1,"name":"dev","sequence":%s,"snapshot":{"machine":%s}}\n' "$sequence" "$smol_test_snapshot"
        sleep 0.05
    done;;
status)
    [ "$*" = 'machine status --local --name dev --json' ] || exit 91
    smol_test_snapshot=$(cat "$SMOLVM_DATA_DIR/status.json")
    touch "$SMOLVM_DATA_DIR/entered"
    while [ -e "$SMOLVM_DATA_DIR/read-hold" ]; do sleep 0.01; done
    printf '%s\n' "$smol_test_snapshot";;
stop)
    touch "$SMOLVM_DATA_DIR/stop-entered"
    while [ -e "$SMOLVM_DATA_DIR/stop-hold" ]; do sleep 0.01; done
    cp "$SMOLVM_DATA_DIR/stopped.json" "$SMOLVM_DATA_DIR/status.json";;
*) exit 92;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match crate::runtime::capture(
                std::process::Command::new(&path).arg("--fixture-ready"),
                Duration::from_secs(10),
                1024,
                &AtomicBool::new(false),
            ) {
                Ok(_) => break,
                Err(error) if error.contains("Text file busy") && Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(error) => panic!("mock CLI initialization failed: {error}"),
            }
        }
    }
    *cached = Arc::downgrade(&cli);
    cli
}

fn fixture(host: u16) -> (Fixture, Runtime, Resource, PathBuf) {
    let root = Fixture {
        state: tempfile::tempdir().unwrap(),
        cli: cli_fixture(),
    };
    let runtime = Runtime {
        executable: root.cli.path().join("smol"),
        state_dir: Some(root.path().into()),
    };
    profile(root.path(), "stopped", None, 17, host);
    fs::copy(
        root.path().join("status.json"),
        root.path().join("stopped.json"),
    )
    .unwrap();
    profile(root.path(), "running", Some(42), 17, host);
    let resource = Resource::local(&runtime, "dev", 17).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match fixture_read_status(&runtime, &resource, &AtomicBool::new(false)) {
            Ok(_) => break,
            Err(error) if error.contains("Text file busy") && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(error) => panic!("{error}"),
        }
    }
    fs::remove_file(root.path().join("entered")).unwrap();
    fs::remove_file(root.path().join("calls")).unwrap();
    let path = root.path().join("apps.json");
    (root, runtime, resource, path)
}
fn until(mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !check() {
        assert!(
            Instant::now() < deadline,
            "fixture did not reach the expected state"
        );
        thread::sleep(Duration::from_millis(5));
    }
}
fn shared(runtime: &Runtime) -> Shared {
    let shared = Shared::default();
    shared.set_local_runtime(runtime.clone()).unwrap();
    shared
}

#[test]
fn saved_bookmarks_restore_stop_and_restart_with_one_observer_for_all_ports() {
    let app = App::start();
    let (root, runtime, resource, path) = fixture(app.port);
    let mut before = Registry::load(path.clone()).unwrap();
    let url = before.local(&resource, 3000, app.port, 42).unwrap();
    let second = before.local(&resource, 3001, app.port, 42).unwrap();
    drop(before);
    let shared = shared(&runtime);
    let mut observations = Observations::default();
    let stop = AtomicBool::new(false);
    until(|| {
        observations.step(&shared, &path, &stop).unwrap();
        observations.rows.len() == 2
    });
    for _ in 0..4 {
        observations.step(&shared, &path, &stop).unwrap();
    }
    assert_eq!(fetch(&url).unwrap(), "app");
    assert_eq!(fetch(&second).unwrap(), "app");
    assert_eq!(
        fs::read_to_string(root.path().join("calls"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    profile(root.path(), "stopped", None, 17, app.port);
    until(|| {
        observations.step(&shared, &path, &stop).unwrap();
        fetch(&url).is_err()
    });
    assert_eq!(
        fetch(&format!("http://127.0.0.1:{}/", app.port)).unwrap(),
        "app",
        "upstream is still alive"
    );
    profile(root.path(), "running", Some(43), 17, app.port);
    until(|| {
        observations.step(&shared, &path, &stop).unwrap();
        fetch(&url).is_ok_and(|body| body == "app")
    });
    assert!(
        observations
            .rows
            .iter()
            .any(|(_, status)| status.url == url)
    );
    profile(root.path(), "running", Some(43), 18, app.port);
    until(|| {
        observations.step(&shared, &path, &stop).unwrap();
        observations.rows.is_empty()
    });
    assert_eq!(
        fs::read_to_string(root.path().join("calls"))
            .unwrap()
            .lines()
            .count(),
        1,
        "unchanged reads and external lifecycle changes must reuse one observer"
    );
    assert!(
        fetch(&url).is_err(),
        "same name and PID must not adopt a replacement VM"
    );
    assert!(observations.rows.is_empty());
    let replaced = Resource::local(&runtime, "dev", 18).unwrap();
    let replacement = shared
        .load(path)
        .unwrap()
        .local(&replaced, 3000, app.port, 43)
        .unwrap();
    assert_ne!(replacement, url);
    assert_eq!(fetch(&replacement).unwrap(), "app");
}

#[test]
fn a_status_read_started_before_a_completed_operation_cannot_reopen_its_route() {
    let app = App::start();
    let (root, runtime, resource, path) = fixture(app.port);
    let shared = shared(&runtime);
    let url = shared
        .load(path.clone())
        .unwrap()
        .local(&resource, 3000, app.port, 42)
        .unwrap();
    fs::write(root.path().join("read-hold"), "").unwrap();
    let worker_shared = shared.clone();
    let worker_path = path.clone();
    let worker = thread::spawn(move || {
        let mut observations = Observations::default();
        observations
            .step(&worker_shared, &worker_path, &AtomicBool::new(false))
            .unwrap();
        observations
    });
    until(|| root.path().join("entered").exists());
    let hold = shared.hold_local(&runtime, "dev").unwrap();
    assert!(fetch(&url).is_err());
    profile(root.path(), "stopped", None, 17, app.port);
    drop(hold);
    fs::remove_file(root.path().join("read-hold")).unwrap();
    let mut observations = worker.join().unwrap();
    assert!(
        fetch(&url).is_err(),
        "late running snapshot crossed the operation boundary"
    );
    assert!(observations.rows.is_empty());
    until(|| {
        observations
            .step(&shared, &path, &AtomicBool::new(false))
            .unwrap();
        !observations.rows.is_empty()
    });
    assert!(observations.rows[0].1.error.is_some());
    assert!(fetch(&url).is_err());
}

#[test]
fn command_worker_owns_the_hold_until_stop_finishes_without_ui_polling() {
    let app = App::start();
    let (root, runtime, resource, path) = fixture(app.port);
    let shared = shared(&runtime);
    let url = shared
        .load(path.clone())
        .unwrap()
        .local(&resource, 3000, app.port, 42)
        .unwrap();
    fs::write(root.path().join("stop-hold"), "").unwrap();
    let commands = crate::runtime::Worker::new(|| {});
    commands
        .submit_with_app_hold(
            runtime.clone(),
            Operation::Stop("dev".into()),
            Some(shared.hold_local(&runtime, "dev").unwrap()),
        )
        .unwrap();
    until(|| root.path().join("stop-entered").exists());
    let mut observations = Observations::default();
    let wait = observations
        .step(&shared, &path, &AtomicBool::new(false))
        .unwrap();
    assert!(
        wait.timeout.is_none(),
        "an active command owns this hold and wakes its release"
    );
    assert!(fetch(&url).is_err());
    assert!(
        !root.path().join("entered").exists(),
        "held machine must not be polled"
    );
    assert!(
        shared
            .load(path.clone())
            .unwrap()
            .local(&resource, 3000, app.port, 42)
            .is_err()
    );
    fs::remove_file(root.path().join("stop-hold")).unwrap();
    assert!(
        commands
            .responses
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .result
            .is_ok()
    );
    assert!(shared.inner.lock().unwrap().local_holds.is_empty());
    observations
        .step(&shared, &path, &AtomicBool::new(false))
        .unwrap();
    assert!(fetch(&url).is_err());
    profile(root.path(), "running", Some(43), 17, app.port);
    until(|| {
        observations
            .step(&shared, &path, &AtomicBool::new(false))
            .unwrap();
        fetch(&url).is_ok_and(|body| body == "app")
    });
}

#[test]
fn persisted_transfer_holds_and_other_state_directories_are_never_polled() {
    let app = App::start();
    let (root, runtime, resource, path) = fixture(app.port);
    let mut before = Registry::load(path.clone()).unwrap();
    let url = before.local(&resource, 3000, app.port, 42).unwrap();
    before.hold(&resource, "move-owned").unwrap();
    drop(before);
    let shared = shared(&runtime);
    let mut observations = Observations::default();
    observations
        .step(&shared, &path, &AtomicBool::new(false))
        .unwrap();
    assert!(!root.path().join("calls").exists());
    assert!(fetch(&url).is_err());
    assert!(
        observations.rows[0]
            .1
            .error
            .as_ref()
            .unwrap()
            .contains("transfer")
    );
    let other = tempfile::tempdir().unwrap();
    shared
        .set_local_runtime(Runtime {
            state_dir: Some(other.path().into()),
            ..runtime
        })
        .unwrap();
    observations
        .step(&shared, &path, &AtomicBool::new(false))
        .unwrap();
    assert!(observations.rows.is_empty());
    assert!(!root.path().join("calls").exists());
}

#[test]
fn observer_restores_without_ui_and_cancels_a_stalled_status_read_on_shutdown() {
    let app = App::start();
    let (root, runtime, resource, path) = fixture(app.port);
    let mut before = Registry::load(path.clone()).unwrap();
    let url = before.local(&resource, 3000, app.port, 42).unwrap();
    drop(before);
    let shared = Shared::default();
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let observer = Observer::new(shared.clone(), path, runtime, stop, move |rows, error| {
        let _ = tx.send((rows, error));
    });
    let (rows, error) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(error.is_none());
    assert_eq!(rows[0].url, url);
    assert_eq!(fetch(&url).unwrap(), "app");
    fs::remove_file(root.path().join("entered")).unwrap();
    fs::write(root.path().join("read-hold"), "").unwrap();
    shared.wake_local();
    until(|| root.path().join("entered").exists());
    let start = Instant::now();
    drop(observer);
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "shutdown waited for the CLI timeout"
    );
    assert!(fetch(&url).is_err());
    fs::remove_file(root.path().join("read-hold")).unwrap();
}

#[test]
fn no_saved_apps_means_no_cli_reads() {
    let app = App::start();
    let (root, runtime, _, path) = fixture(app.port);
    let shared = shared(&runtime);
    let mut observations = Observations::default();
    assert_eq!(
        observations
            .step(&shared, &path, &AtomicBool::new(false))
            .unwrap()
            .timeout,
        None
    );
    assert!(!root.path().join("calls").exists());
    assert!(observations.rows.is_empty());
}

#[test]
fn upgrading_the_cli_preserves_urls_and_discards_the_previous_clis_observation() {
    let app = App::start();
    let (root, runtime, resource, path) = fixture(app.port);
    let shared = shared(&runtime);
    let url = shared
        .load(path.clone())
        .unwrap()
        .local(&resource, 3000, app.port, 42)
        .unwrap();
    let epoch = shared.inner.lock().unwrap().epoch;
    let old = Observation {
        runtime: runtime.clone(),
        resource: resource.clone(),
        epoch,
        apps: shared.load(path.clone()).unwrap().saved_apps(),
        held: false,
    };
    let checked = fixture_read_status(&runtime, &resource, &AtomicBool::new(false));
    let upgraded = Runtime {
        executable: root.cli.path().join("smol-upgraded"),
        ..runtime
    };
    shared.set_local_runtime(upgraded).unwrap();
    let mut observations = Observations::default();
    observations
        .apply(&shared, &path, old, checked, &AtomicBool::new(false))
        .unwrap();
    assert!(observations.rows.is_empty());
    assert!(fetch(&url).is_err());
    until(|| {
        observations
            .step(&shared, &path, &AtomicBool::new(false))
            .unwrap();
        !observations.rows.is_empty()
    });
    assert_eq!(observations.rows[0].1.url, url);
    assert!(
        observations.rows[0].1.error.is_none(),
        "upgraded CLI did not restore the route: {:?}",
        observations.rows[0].1.error
    );
    assert_eq!(fetch(&url).unwrap(), "app");
}

#[test]
fn an_occupied_bookmark_port_is_reported_and_retried_without_changing_the_url() {
    let app = App::start();
    let (_root, runtime, resource, path) = fixture(app.port);
    // Reserve the conflicting port first. Closing a tunnel and rebinding its
    // port allowed another parallel fixture to acquire it in between.
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = occupied.local_addr().unwrap().port();
    let id = "e".repeat(32);
    let url = format!("http://smol-{id}.localhost:{port}/");
    let saved = serde_json::to_vec(&vec![Saved {
        hostname: None,
        id,
        port,
        guest: 3000,
        resource,
        hold: None,
    }])
    .unwrap();
    fs::write(&path, &saved).unwrap();
    let shared = shared(&runtime);
    let mut observations = Observations::default();
    until(|| {
        observations
            .step(&shared, &path, &AtomicBool::new(false))
            .unwrap();
        !observations.rows.is_empty()
    });
    assert!(
        observations.rows[0]
            .1
            .error
            .as_ref()
            .unwrap()
            .contains("busy")
    );
    assert_eq!(fs::read(&path).unwrap(), saved);
    drop(occupied);
    until(|| {
        observations
            .step(&shared, &path, &AtomicBool::new(false))
            .unwrap();
        observations
            .rows
            .iter()
            .any(|(_, status)| status.url == url && status.error.is_none())
    });
    assert_eq!(observations.rows[0].1.url, url);
    assert_eq!(fetch(&url).unwrap(), "app");
}

#[test]
fn held_apps_sleep_until_release_and_reconnect_without_waiting_for_a_timer() {
    let app = App::start();
    let (root, runtime, resource, path) = fixture(app.port);
    let shared = shared(&runtime);
    let other = Resource::local(&runtime, "other", 18).unwrap();
    let url;
    {
        let mut apps = shared.load(path.clone()).unwrap();
        url = apps.local(&resource, 3000, app.port, 42).unwrap();
        apps.local(&other, 3000, app.port, 43).unwrap();
        apps.hold(&resource, "move-dev").unwrap();
        apps.hold(&other, "move-other").unwrap();
    }
    let stop = AtomicBool::new(false);
    let mut observations = Observations::default();
    // Every held bookmark must be reported before entering an untimed wait.
    let wait = observations.step(&shared, &path, &stop).unwrap();
    assert!(
        wait.timeout.is_none(),
        "held apps still schedule idle wakeups"
    );
    assert_eq!(observations.rows.len(), 2);
    assert!(observations.rows.iter().all(|(_, row)| row.error.is_some()));
    assert!(!root.path().join("calls").exists());
    let (tx, rx) = mpsc::channel();
    let observer = Observer::new(
        shared.clone(),
        path.clone(),
        runtime,
        Arc::new(AtomicBool::new(false)),
        move |rows, error| {
            let _ = tx.send((rows, error));
        },
    );
    let (rows, error) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(error.is_none());
    assert_eq!(rows.len(), 2, "held app statuses must arrive in one update");
    shared
        .load(path)
        .unwrap()
        .release(&resource, "move-dev")
        .unwrap();
    loop {
        let (rows, error) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(error.is_none());
        if rows.iter().any(|row| row.url == url && row.error.is_none()) {
            break;
        }
    }
    assert_eq!(fetch(&url).unwrap(), "app");
    let start = Instant::now();
    drop(observer);
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_peer_without_observations_does_not_delay_or_disconnect_a_ready_app() {
    let app = App::start();
    let (root, runtime, resource, path) = fixture(app.port);
    let other = Resource::local(&runtime, "other", 18).unwrap();
    let (url, other_url) = {
        let mut saved = Registry::load(path.clone()).unwrap();
        (
            saved.local(&resource, 3000, app.port, 42).unwrap(),
            saved.local(&other, 3000, app.port, 43).unwrap(),
        )
    };
    // This fixture only emits dev observations; other stays unresponsive.
    let (tx, rx) = mpsc::channel();
    let observer = Observer::new(
        shared(&runtime),
        path,
        runtime,
        Arc::new(AtomicBool::new(false)),
        move |rows, error| {
            let _ = tx.send((rows, error));
        },
    );
    let (rows, error) = rx.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(error.is_none());
    assert!(rows.iter().any(|row| row.url == url && row.error.is_none()));
    assert_eq!(fetch(&url).unwrap(), "app");
    loop {
        let (rows, error) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(
            error.is_none(),
            "a peer failure suspended the shared observer"
        );
        assert!(rows.iter().any(|row| row.url == url && row.error.is_none()));
        if rows
            .iter()
            .any(|row| row.url == other_url && row.error.is_some())
        {
            break;
        }
    }
    assert_eq!(fetch(&url).unwrap(), "app");
    assert!(fetch(&other_url).is_err());
    assert_eq!(
        fs::read_to_string(root.path().join("calls"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    drop(observer);
}

#[test]
fn mixed_transfer_holds_exclude_held_machine_from_the_shared_observer() {
    let app = App::start();
    let (root, runtime, resource, path) = fixture(app.port);
    let shared = shared(&runtime);
    let other = Resource::local(&runtime, "other", 18).unwrap();
    {
        let mut apps = shared.load(path.clone()).unwrap();
        apps.local(&resource, 3000, app.port, 42).unwrap();
        apps.local(&other, 3000, app.port, 43).unwrap();
    }
    let stop = AtomicBool::new(false);
    let mut observations = Observations::default();
    observations.step(&shared, &path, &stop).unwrap();
    assert_eq!(
        observations.stream.as_ref().unwrap().names,
        ["dev", "other"]
    );
    shared
        .load(path.clone())
        .unwrap()
        .hold(&other, "move-other")
        .unwrap();
    // Reconciliation may select the held resource first. It must close the old
    // observer immediately, then observe only the remaining machine.
    observations.step(&shared, &path, &stop).unwrap();
    assert!(
        observations
            .stream
            .as_ref()
            .is_none_or(|s| s.names == ["dev"])
    );
    observations.step(&shared, &path, &stop).unwrap();
    assert_eq!(observations.stream.as_ref().unwrap().names, ["dev"]);
    until(|| {
        fs::read_to_string(root.path().join("calls")).is_ok_and(|calls| {
            calls.lines().last() == Some("machine ls --local --json --watch --name dev")
        })
    });
    let calls = fs::read_to_string(root.path().join("calls")).unwrap();
    assert_eq!(
        calls.lines().last(),
        Some("machine ls --local --json --watch --name dev")
    );
}

#[test]
fn held_current_scope_keeps_discovery_for_unheld_bookmarks_in_another_scope() {
    let app = App::start();
    let (_root, runtime, resource, path) = fixture(app.port);
    let (_other, _, other_resource, _) = fixture(app.port);
    let shared = shared(&runtime);
    {
        let mut apps = shared.load(path.clone()).unwrap();
        apps.local(&resource, 3000, app.port, 42).unwrap();
        apps.local(&other_resource, 3000, app.port, 42).unwrap();
    }
    let mut observations = Observations::default();
    observations
        .step(&shared, &path, &AtomicBool::new(false))
        .unwrap();
    assert!(observations.stream.is_some());
    shared
        .load(path.clone())
        .unwrap()
        .hold(&resource, "move-current")
        .unwrap();
    assert!(
        observations
            .step(&shared, &path, &AtomicBool::new(false))
            .unwrap()
            .timeout
            .is_some()
    );
    assert!(
        observations.stream.is_none(),
        "a transfer hold must close the active observer"
    );
    shared
        .load(path.clone())
        .unwrap()
        .hold(&other_resource, "move-other")
        .unwrap();
    assert!(
        observations
            .step(&shared, &path, &AtomicBool::new(false))
            .unwrap()
            .timeout
            .is_none()
    );
}

#[test]
fn idle_observer_discovers_new_app_and_stops_without_a_timer() {
    let app = App::start();
    let (root, runtime, resource, path) = fixture(app.port);
    let shared = Shared::default();
    let (tx, rx) = mpsc::channel();
    let observer = Observer::new(
        shared.clone(),
        path.clone(),
        runtime,
        Arc::new(AtomicBool::new(false)),
        move |rows, error| {
            tx.send((rows, error)).unwrap();
        },
    );
    until(|| shared.inner.lock().unwrap().registry.is_some());
    // A real empty observer must not need a CLI process to remain ready.
    assert!(!root.path().join("calls").exists());
    let url = shared
        .load(path)
        .unwrap()
        .local(&resource, 3000, app.port, 42)
        .unwrap();
    let (rows, error) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(error.is_none());
    assert_eq!(rows[0].url, url);
    assert_eq!(fetch(&url).unwrap(), "app");
    drop(observer);

    let empty = Shared::default();
    let (_root, runtime, _, path) = fixture(app.port);
    let observer = Observer::new(
        empty.clone(),
        path,
        runtime,
        Arc::new(AtomicBool::new(false)),
        |_, _| {},
    );
    until(|| empty.inner.lock().unwrap().registry.is_some());
    let start = Instant::now();
    drop(observer);
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn registration_between_empty_observation_and_wait_is_not_lost() {
    let app = App::start();
    let (_root, runtime, resource, path) = fixture(app.port);
    let (_other_root, other_runtime, other_resource, _) = fixture(app.port);
    let shared = shared(&runtime);
    shared
        .load(path.clone())
        .unwrap()
        .local(&resource, 3000, app.port, 42)
        .unwrap();
    let (tx, rx) = mpsc::channel();
    let callback_shared = shared.clone();
    let callback_path = path.clone();
    let observer = Observer::new(
        shared.clone(),
        path,
        runtime,
        Arc::new(AtomicBool::new(false)),
        move |rows, error| {
            assert!(error.is_none());
            if rows.is_empty() {
                // Publishing happens after the observation releases its mutex
                // but before the worker reacquires it to wait. Force the race.
                callback_shared
                    .load(callback_path.clone())
                    .unwrap()
                    .local(&other_resource, 3000, app.port, 43)
                    .unwrap();
            }
            tx.send(rows).unwrap();
        },
    );
    assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap().len(), 1);
    shared.set_local_runtime(other_runtime.clone()).unwrap();
    assert!(rx.recv_timeout(Duration::from_secs(3)).unwrap().is_empty());
    let rows = rx
        .recv_timeout(Duration::from_secs(3))
        .expect("registration notification was lost");
    assert_eq!(rows.len(), 1);
    assert!(matches!(&rows[0].request, Request::Local {runtime, ..} if runtime == &other_runtime));
    assert_eq!(fetch(&rows[0].url).unwrap(), "app");
    drop(observer);
}

#[test]
fn returning_cloud_app_wakes_an_empty_local_observer() {
    let app = App::start();
    let (_root, runtime, resource, path) = fixture(app.port);
    let cloud = Resource::Cloud {
        endpoint: "https://example.invalid".into(),
        account: "test".into(),
        id: "dev".into(),
    };
    let shared = shared(&runtime);
    let url = {
        let mut registry = shared.load(path.clone()).unwrap();
        let url = registry.local(&resource, 3000, app.port, 42).unwrap();
        registry.hold(&resource, "outbound").unwrap();
        registry.hand_off(&resource, &cloud, "outbound").unwrap();
        url
    };
    let (tx, rx) = mpsc::channel();
    let observer = Observer::new(
        shared.clone(),
        path.clone(),
        runtime,
        Arc::new(AtomicBool::new(false)),
        move |rows, error| {
            tx.send((rows, error)).unwrap();
        },
    );
    // The app exists but has no local owner, so the observer's wait has no timer.
    assert!(
        Observations::default()
            .step(&shared, &path, &AtomicBool::new(false))
            .unwrap()
            .timeout
            .is_none()
    );
    {
        let mut registry = shared.load(path).unwrap();
        registry.hold(&cloud, "returning").unwrap();
        registry.hand_off(&cloud, &resource, "returning").unwrap();
    }
    let (rows, error) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(error.is_none());
    assert_eq!(rows[0].url, url);
    assert_eq!(fetch(&url).unwrap(), "app");
    drop(observer);
}

#[test]
fn redirected_state_directory_rediscovers_saved_apps_without_a_ui_change() {
    use std::os::unix::fs::symlink;
    let app = App::start();
    let (root, runtime, resource, path) = fixture(app.port);
    let (other, _, _, _) = fixture(app.port);
    let link_root = tempfile::tempdir().unwrap();
    let link = link_root.path().join("selected-state");
    symlink(other.path(), &link).unwrap();
    let shared = shared(&runtime);
    let url = shared
        .load(path.clone())
        .unwrap()
        .local(&resource, 3000, app.port, 42)
        .unwrap();
    let (tx, rx) = mpsc::channel();
    let redirect = link.clone();
    let destination = root.path().to_owned();
    let observer = Observer::new(
        shared.clone(),
        path,
        runtime.clone(),
        Arc::new(AtomicBool::new(false)),
        move |rows, error| {
            assert!(error.is_none());
            if rows.is_empty() {
                // An external path change after the empty observation sends
                // no condition-variable notification. It still needs recovery.
                fs::remove_file(&redirect).unwrap();
                symlink(&destination, &redirect).unwrap();
            }
            tx.send(rows).unwrap();
        },
    );
    assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap().len(), 1);
    shared
        .set_local_runtime(Runtime {
            state_dir: Some(link),
            ..runtime
        })
        .unwrap();
    assert!(rx.recv_timeout(Duration::from_secs(3)).unwrap().is_empty());
    let rows = rx
        .recv_timeout(PERIOD + Duration::from_secs(2))
        .expect("redirected state directory was never reconciled");
    assert_eq!(rows[0].url, url);
    assert_eq!(fetch(&url).unwrap(), "app");
    drop(observer);
}

fn fixture_read_status(
    runtime: &Runtime,
    resource: &Resource,
    stop: &AtomicBool,
) -> Result<(Settings, Option<u32>)> {
    let Resource::Local { name, .. } = resource else {
        unreachable!()
    };
    let bytes = crate::runtime::capture(
        &mut runtime.command(&Operation::ReadSettings(name.clone()))?,
        STATUS_TIMEOUT,
        4 * 1024 * 1024,
        stop,
    )?;
    let settings = Settings::parse(&bytes, name)?;
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "Cannot read the machine process identity.")?;
    let pid = value["pid"]
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok());
    Ok((settings, pid))
}
