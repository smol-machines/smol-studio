use super::*;
use crate::{cloud::tests::backend, runtime::Runtime};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

const ARCH: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "amd64"
};

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod native;

#[test]
fn ordinary_start_and_resume_cannot_revive_a_returned_cloud_copy() {
    let server = Server::new();
    let root = tempfile::tempdir().unwrap();
    let mut backend = backend(&server.url);
    let mut record = Record::new(plan(root.path(), &server.url));
    record.phase = Phase::Complete;
    let journal = Journal::create(&backend.transfer_root, &mut record).unwrap();
    for phase in [
        Phase::Complete,
        Phase::Starting,
        Phase::Downloading,
        Phase::Pausing,
    ] {
        record.phase = phase;
        journal.save(&record).unwrap();
        for action in [MachineAction::Resume, MachineAction::Start] {
            let error = backend
                .act(Action::Machine {
                    tenant: Some("team".into()),
                    id: "mach-work".into(),
                    action,
                })
                .err()
                .expect("retained cloud copy was started");
            assert!(error.contains(&record.id), "{error}");
        }
    }
    let repeated = backend
        .prepare_return(
            record.plan.runtime.clone(),
            "mach-work".into(),
            Some("team".into()),
        )
        .err()
        .unwrap();
    assert!(repeated.contains(&record.id));
    let repeated = backend
        .return_machine(
            record.plan.clone(),
            &mut |_| panic!("no second return may start"),
            &smol_cloud::blocking::StreamCancel::new(),
        )
        .err()
        .unwrap();
    assert!(repeated.contains(&record.id));
    assert_eq!(server.count("POST "), 0);
    assert_eq!(server.count("GET /v1/me "), 10);
    assert_eq!(server.count("GET /v1/machines/mach-work "), 10);
    assert!(
        backend
            .check_retained_cloud_start(Some("other-team"), "mach-work")
            .is_ok()
    );
    assert!(
        backend
            .check_retained_cloud_start(Some("team"), "other-machine")
            .is_ok()
    );
    record.phase = Phase::Reviewed;
    journal.save(&record).unwrap();
    assert!(
        backend
            .check_retained_cloud_start(Some("team"), "mach-work")
            .is_ok()
    );
}

#[test]
fn retained_cloud_checks_resolve_default_account_and_distinguish_replacement() {
    let server = Server::new();
    let root = tempfile::tempdir().unwrap();
    let mut backend = backend(&server.url);
    let mut record = Record::new(plan(root.path(), &server.url));
    record.phase = Phase::Complete;
    let journal = Journal::create(&backend.transfer_root, &mut record).unwrap();
    assert!(
        backend
            .check_retained_cloud_start(None, "mach-work")
            .unwrap_err()
            .contains(&record.id)
    );
    record.plan.account = "other-team".into();
    journal.save(&record).unwrap();
    assert!(
        backend
            .check_retained_cloud_start(None, "mach-work")
            .is_ok()
    );
    assert_eq!(server.count("GET /v1/machines/mach-work "), 1);
    record.plan.account = "team".into();
    record.plan.source.created_at = "older-machine".into();
    journal.save(&record).unwrap();
    assert!(
        backend
            .check_retained_cloud_start(Some("team"), "mach-work")
            .is_ok()
    );
    assert_eq!(server.count("POST "), 0);
}

fn machine() -> Value {
    json!({"id":"mach-work","name":"work","createdAt":"original","arch":ARCH,"state":"started",
        "resources":{"cpus":1,"memoryMb":512},"ports":[{"port":8080}],"env":{"SECRET":"never-save"},"labels":{}})
}
fn saved(id: &str, wake: bool) -> Value {
    json!({"machineId":"mach-work","state":"paused","wakeOnRequest":wake,"checkpoint":{
        "id":id,"machineId":"mach-work","status":"available","sizeBytes":4,"createdAt":"capture","arch":ARCH,"downloadUrl":"https://unused.invalid/?secret=do-not-store"
    }})
}
struct Server {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
    pause: Arc<Mutex<Value>>,
    done: Arc<AtomicBool>,
    hold_pause: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Server {
    fn new() -> Self {
        Self::with_download(b"data".to_vec())
    }
    fn with_download(download: Vec<u8>) -> Self {
        Self::with_machine(download, machine())
    }
    fn with_machine(download: Vec<u8>, machine: Value) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let mut metadata = saved("ckpt-work", false);
        metadata["checkpoint"]["sizeBytes"] = json!(download.len());
        let pause = Arc::new(Mutex::new(metadata));
        let done = Arc::new(AtomicBool::new(false));
        let hold_pause = Arc::new(AtomicBool::new(false));
        let pause_gate = hold_pause.clone();
        let (records, state, stop) = (requests.clone(), pause.clone(), done.clone());
        let worker = thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(e) => panic!("accept: {e}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = Vec::new();
                let mut b = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    if stream.read(&mut b).unwrap() == 0 {
                        break;
                    }
                    request.extend(b);
                }
                let request = String::from_utf8(request).unwrap();
                if request.is_empty() {
                    continue;
                }
                let line = request.lines().next().unwrap();
                if line.starts_with("POST /v1/machines/mach-work/pause ") {
                    while pause_gate.load(Ordering::SeqCst) && !stop.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_millis(2));
                    }
                }
                let body = if line.contains("/download ") {
                    download.clone()
                } else {
                    let text = if line.starts_with("GET /v1/me ") {
                        json!({"subject":"test","tenantId":"team","tenantName":"Team","tenantStatus":"active","scopes":["machine:read","machine:create"]}).to_string()
                    } else if line.starts_with("GET /v1/machines/mach-work/pause ") {
                        state.lock().unwrap().to_string()
                    } else if line.starts_with("GET /v1/machines/mach-work ")
                        || line.starts_with("POST /v1/machines/mach-work/resume ")
                        || line.starts_with("POST /v1/machines/mach-work/start?")
                    {
                        machine.to_string()
                    } else if line.starts_with("POST /v1/machines/mach-work/pause ") {
                        "{}".into()
                    } else if line.contains("/download ") {
                        "data".into()
                    } else {
                        panic!("unexpected request: {line}");
                    };
                    text.into_bytes()
                };
                records.lock().unwrap().push(request);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&body);
            }
        });
        Self {
            url,
            requests,
            pause,
            done,
            hold_pause,
            worker: Some(worker),
        }
    }
    fn count(&self, operation: &str) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.starts_with(operation))
            .count()
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.url.trim_start_matches("http://"));
        self.worker.take().unwrap().join().unwrap();
    }
}
/// A free local port that stays free for the whole test: a port the system
/// chose and the fixture released could be given to a parallel test's listener
/// before the return checks it.
fn unassigned_port() -> u16 {
    for _ in 0..10_000 {
        let port = crate::test_support::unassigned_port();
        if TcpListener::bind(("127.0.0.1", port)).is_ok()
            && !matches!(TcpListener::bind(("::1", port)), Err(e) if e.kind() == std::io::ErrorKind::AddrInUse)
        {
            return port;
        }
    }
    panic!("no free local port below the system-assigned range");
}
fn plan(root: &Path, endpoint: &str) -> Plan {
    let host = unassigned_port();
    fs::write(root.join("host-port"), host.to_string()).unwrap();
    let executable = root.join("smol");
    crate::test_support::write_executable(&executable, r#"#!/bin/sh
base=$(dirname "$0")
case "$*" in *--help*) echo --from; exit 0;; esac
printf '%s\n' "$2" >> "$base/commands"
case "$2" in
ls) echo '[]';;
create)
  id=''
  while [ "$#" -gt 0 ]; do
    if [ "$1" = '--label' ]; then shift; id=${1#smol.studio.transfer=}; fi
    shift
  done
  echo "$id" > "$base/owner"
  echo created > "$base/state"
  [ ! -f "$base/fail-create" ] || exit 7
  ;;
start)
  echo running > "$base/state"
  [ ! -f "$base/fail-start" ] || exit 8
  ;;
status)
  [ -f "$base/owner" ] || exit 4
  printf '{"name":"work-local","created_at":42,"pid":123,"state":"%s","labels":{"smol.studio.transfer":"%s"},"port_mappings":[{"host":%s,"guest":8080,"protocol":"tcp"}]}' "$(cat "$base/state")" "$(cat "$base/owner")" "$(cat "$base/host-port")"
  ;;
exec)
  n=100
  [ ! -f "$base/uptime" ] || n=$(cat "$base/uptime")
  if [ -f "$base/rebooted" ]; then echo 22222222-2222-2222-2222-222222222222; else echo 11111111-1111-1111-1111-111111111111; fi
  echo "$n 0"
  [ -f "$base/frozen" ] || echo $((n+1)) > "$base/uptime"
  ;;
*) exit 9;;
esac
"#).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    Plan {
        runtime: Runtime {
            executable,
            state_dir: None,
        },
        source: returning::Source::read(&machine(), "mach-work").unwrap(),
        account: "team".into(),
        account_label: "Team".into(),
        endpoint: endpoint.into(),
        local_name: "work-local".into(),
        ports: vec![crate::model::MachinePort {
            host,
            guest: 8080,
            protocol: "tcp".into(),
        }],
    }
}
fn record(event: Event) -> Record {
    let Event::ReturnFinished(r) = event else {
        panic!("wrong event")
    };
    *r
}
fn commands(root: &Path, command: &str) -> usize {
    fs::read_to_string(root.join("commands"))
        .unwrap()
        .lines()
        .filter(|s| *s == command)
        .count()
}

#[test]
fn occupied_local_port_is_rejected_before_pausing_cloud_execution() {
    let server = Server::new();
    let root = tempfile::tempdir().unwrap();
    let mut backend = backend(&server.url);
    backend.transfer_root = root.path().join("transfers");
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut plan = plan(root.path(), &server.url);
    plan.ports[0].host = occupied.local_addr().unwrap().port();
    let result = backend.return_machine(
        plan,
        &mut |_| {},
        &smol_cloud::blocking::StreamCancel::new(),
    );
    assert_eq!(server.count("POST /v1/machines/mach-work/pause "), 0);
    assert!(result.err().unwrap().contains("port"));
    assert!(!backend.transfer_root.exists());
    assert_eq!(commands(root.path(), "create"), 0);
}

#[test]
fn review_selects_a_free_local_port_without_changing_the_cloud_app_port() {
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let guest = occupied.local_addr().unwrap().port();
    let mut source = machine();
    source["ports"] = json!([{"port":guest}]);
    let server = Server::with_machine(b"data".to_vec(), source);
    let root = tempfile::tempdir().unwrap();
    let fixture = plan(root.path(), &server.url);
    let mut backend = backend(&server.url);
    backend.transfer_root = root.path().join("transfers");
    let Event::ReturnPrepared(plan) = backend
        .prepare_return(fixture.runtime, "mach-work".into(), Some("team".into()))
        .unwrap()
    else {
        panic!("return review");
    };
    assert_eq!(plan.ports[0].guest, guest);
    assert_ne!(plan.ports[0].host, guest);
    assert_ne!(plan.ports[0].host, 0);
    assert_eq!(server.count("POST "), 0);
    assert!(!backend.transfer_root.exists());
}

#[test]
fn a_port_claimed_during_transfer_can_be_retried_without_repausing_or_reimporting() {
    for blocked_phase in [Phase::Downloaded, Phase::Imported] {
        let server = Server::new();
        let root = tempfile::tempdir().unwrap();
        let mut backend = backend(&server.url);
        backend.transfer_root = root.path().join("transfers");
        let plan = plan(root.path(), &server.url);
        let host = plan.ports[0].host;
        let mut occupied = None;
        let first = record(
            backend
                .return_machine(
                    plan,
                    &mut |stage| {
                        if stage == blocked_phase.label() {
                            occupied = Some(TcpListener::bind(("127.0.0.1", host)).unwrap());
                        }
                    },
                    &smol_cloud::blocking::StreamCancel::new(),
                )
                .unwrap(),
        );
        assert_eq!(first.phase, blocked_phase);
        assert!(first.error.as_deref().unwrap().contains(&host.to_string()));
        assert_eq!(
            commands(root.path(), "create"),
            usize::from(blocked_phase == Phase::Imported)
        );
        assert_eq!(commands(root.path(), "start"), 0);
        drop(occupied);
        let resumed = record(
            backend
                .continue_return(
                    &first.id,
                    &mut |_| {},
                    &smol_cloud::blocking::StreamCancel::new(),
                )
                .unwrap(),
        );
        assert_eq!(resumed.phase, Phase::Complete, "{:?}", resumed.error);
        assert!(resumed.error.is_none());
        assert_eq!(server.count("POST /v1/machines/mach-work/pause "), 1);
        assert_eq!(commands(root.path(), "create"), 1);
        assert_eq!(commands(root.path(), "start"), 1);
    }
}

#[test]
fn mismatched_execution_architecture_is_rejected_before_cloud_pause_or_local_commands() {
    let server = Server::new();
    let root = tempfile::tempdir().unwrap();
    let mut backend = backend(&server.url);
    backend.transfer_root = root.path().join("transfers");
    let mut plan = plan(root.path(), &server.url);
    plan.source.arch = if ARCH == "arm64" { "amd64" } else { "arm64" }.into();
    let error = backend
        .return_machine(
            plan,
            &mut |_| {},
            &smol_cloud::blocking::StreamCancel::new(),
        )
        .err()
        .unwrap();
    assert!(error.contains("same architecture"), "{error}");
    assert!(server.requests.lock().unwrap().is_empty());
    assert!(!backend.transfer_root.exists());
    assert!(!root.path().join("commands").exists());
}

#[test]
fn return_moves_exact_execution_through_public_cli_and_keeps_private_metadata_out_of_history() {
    let server = Server::new();
    let root = tempfile::tempdir().unwrap();
    let mut backend = backend(&server.url);
    backend.transfer_root = root.path().join("transfers");
    let plan = plan(root.path(), &server.url);
    let result = record(
        backend
            .return_machine(
                plan,
                &mut |_| {},
                &smol_cloud::blocking::StreamCancel::new(),
            )
            .unwrap(),
    );
    assert!(result.error.is_none(), "{:?}", result.error);
    assert_eq!(result.phase, Phase::Complete);
    assert_eq!(commands(root.path(), "create"), 1);
    assert_eq!(commands(root.path(), "start"), 1);
    assert_eq!(server.count("POST /v1/machines/mach-work/pause "), 1);
    let history = crate::machine_transfer::history_in(&backend.transfer_root, 0).unwrap();
    assert!(matches!(
        history.entries[0].record.as_ref().unwrap(),
        crate::machine_transfer::TransferRecord::ToLocal(_)
    ));
    let text =
        fs::read_to_string(backend.transfer_root.join(&result.id).join("record.json")).unwrap();
    for secret in ["never-save", "downloadUrl", "do-not-store", "test-access"] {
        assert!(!text.contains(secret));
    }
    for request in server.requests.lock().unwrap().iter() {
        assert!(request.to_ascii_lowercase().contains("smol-tenant: team"));
    }
}
#[test]
fn lost_import_reply_is_observed_but_never_imported_twice() {
    let server = Server::new();
    let root = tempfile::tempdir().unwrap();
    let mut backend = backend(&server.url);
    backend.transfer_root = root.path().join("transfers");
    fs::write(root.path().join("fail-create"), "").unwrap();
    let first = record(
        backend
            .return_machine(
                plan(root.path(), &server.url),
                &mut |_| {},
                &smol_cloud::blocking::StreamCancel::new(),
            )
            .unwrap(),
    );
    assert_eq!(first.phase, Phase::Importing);
    assert!(first.error.is_some());
    let second = record(
        backend
            .continue_return(
                &first.id,
                &mut |_| {},
                &smol_cloud::blocking::StreamCancel::new(),
            )
            .unwrap(),
    );
    assert!(second.error.is_none(), "{:?}", second.error);
    assert_eq!(second.phase, Phase::Complete);
    assert_eq!(commands(root.path(), "create"), 1);
    assert_eq!(commands(root.path(), "start"), 1);
}
#[test]
fn lost_start_reply_does_not_restart_or_claim_completion() {
    let server = Server::new();
    let root = tempfile::tempdir().unwrap();
    let mut backend = backend(&server.url);
    backend.transfer_root = root.path().join("transfers");
    fs::write(root.path().join("fail-start"), "").unwrap();
    let first = record(
        backend
            .return_machine(
                plan(root.path(), &server.url),
                &mut |_| {},
                &smol_cloud::blocking::StreamCancel::new(),
            )
            .unwrap(),
    );
    assert_eq!(first.phase, Phase::Starting);
    let second = record(
        backend
            .continue_return(
                &first.id,
                &mut |_| {},
                &smol_cloud::blocking::StreamCancel::new(),
            )
            .unwrap(),
    );
    assert_eq!(second.phase, Phase::Starting);
    assert!(second.error.unwrap().contains("not start it a second time"));
    assert_eq!(commands(root.path(), "start"), 1);
}
#[test]
fn an_idle_pause_cannot_start_local_execution() {
    let server = Server::new();
    let root = tempfile::tempdir().unwrap();
    *server.pause.lock().unwrap() = saved("ckpt-work", true);
    let mut backend = backend(&server.url);
    backend.transfer_root = root.path().join("transfers");
    let result = record(
        backend
            .return_machine(
                plan(root.path(), &server.url),
                &mut |_| {},
                &smol_cloud::blocking::StreamCancel::new(),
            )
            .unwrap(),
    );
    assert_eq!(result.phase, Phase::Pausing);
    assert!(result.error.unwrap().contains("held paused"));
    assert_eq!(commands(root.path(), "create"), 0);
}
#[test]
fn a_frozen_clock_cannot_be_reported_as_a_completed_return() {
    let server = Server::new();
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("frozen"), "").unwrap();
    let mut backend = backend(&server.url);
    backend.transfer_root = root.path().join("transfers");
    let result = record(
        backend
            .return_machine(
                plan(root.path(), &server.url),
                &mut |_| {},
                &smol_cloud::blocking::StreamCancel::new(),
            )
            .unwrap(),
    );
    assert_eq!(result.phase, Phase::Verifying);
    assert!(result.error.unwrap().contains("clock is not advancing"));
}
#[test]
fn changed_pause_association_prevents_import_and_cancellation_does_not_repeat_pause() {
    let server = Server::new();
    let root = tempfile::tempdir().unwrap();
    let mut backend = backend(&server.url);
    backend.transfer_root = root.path().join("transfers");
    let cancel = smol_cloud::blocking::StreamCancel::new();
    let first = record(
        backend
            .return_machine(
                plan(root.path(), &server.url),
                &mut |step| {
                    if step == Phase::Downloaded.label() {
                        cancel.cancel();
                    }
                },
                &cancel,
            )
            .unwrap(),
    );
    assert_eq!(first.phase, Phase::Downloaded);
    assert!(first.stopped);
    *server.pause.lock().unwrap() = saved("ckpt-another", false);
    let next = record(
        backend
            .continue_return(
                &first.id,
                &mut |_| {},
                &smol_cloud::blocking::StreamCancel::new(),
            )
            .unwrap(),
    );
    assert!(next.error.unwrap().contains("different saved execution"));
    assert_eq!(commands(root.path(), "create"), 0);
    assert_eq!(server.count("POST /v1/machines/mach-work/pause "), 1);
}
#[test]
fn changed_local_ownership_blocks_recovery() {
    let server = Server::new();
    let root = tempfile::tempdir().unwrap();
    let mut backend = backend(&server.url);
    backend.transfer_root = root.path().join("transfers");
    fs::write(root.path().join("fail-create"), "").unwrap();
    let first = record(
        backend
            .return_machine(
                plan(root.path(), &server.url),
                &mut |_| {},
                &smol_cloud::blocking::StreamCancel::new(),
            )
            .unwrap(),
    );
    fs::write(root.path().join("owner"), "another-owner").unwrap();
    let second = record(
        backend
            .continue_return(
                &first.id,
                &mut |_| {},
                &smol_cloud::blocking::StreamCancel::new(),
            )
            .unwrap(),
    );
    assert!(second.error.unwrap().contains("does not belong"));
    assert_eq!(commands(root.path(), "start"), 0);
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[ignore = "downloads the saved cloud fixture from a test API, imports it with the real CLI and boots an owned VM; needs SMOL_STUDIO_RETURN_CHECKPOINT, SMOL_STUDIO_SETTINGS_CLI and SMOL_STUDIO_RETURN_PORT"]
fn live_return_worker_downloads_imports_and_verifies_saved_execution() {
    let artifact = std::env::var_os("SMOL_STUDIO_RETURN_CHECKPOINT").expect("saved artifact");
    let server = Server::with_download(fs::read(artifact).unwrap());
    let root = tempfile::Builder::new()
        .prefix("ss-return-flow-")
        .tempdir_in("/tmp")
        .unwrap();
    let runtime = Runtime {
        executable: std::env::var_os("SMOL_STUDIO_SETTINGS_CLI")
            .expect("CLI")
            .into(),
        state_dir: Some(root.path().join("state")),
    };
    let port: u16 = std::env::var("SMOL_STUDIO_RETURN_PORT")
        .expect("local port")
        .parse()
        .unwrap();
    let plan = Plan {
        runtime: runtime.clone(),
        source: returning::Source::read(&machine(), "mach-work").unwrap(),
        account: "team".into(),
        account_label: "Fixture account".into(),
        endpoint: server.url.clone(),
        local_name: "work-local".into(),
        ports: vec![crate::model::MachinePort {
            host: port,
            guest: 8080,
            protocol: "tcp".into(),
        }],
    };
    let mut backend = backend(&server.url);
    backend.transfer_root = root.path().join("transfers");
    // The fresh state directory cannot contain a user machine.
    struct Cleanup(Runtime);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = returning::run(
                &self.0,
                &Operation::Stop("work-local".into()),
                Duration::from_secs(30),
            );
            let _ = returning::run(
                &self.0,
                &Operation::Delete("work-local".into()),
                Duration::from_secs(30),
            );
        }
    }
    let cleanup = Cleanup(runtime.clone());
    let result = record(
        backend
            .return_machine(
                plan,
                &mut |stage| eprintln!("{stage}"),
                &smol_cloud::blocking::StreamCancel::new(),
            )
            .unwrap(),
    );
    assert!(result.error.is_none(), "{:?}", result.error);
    assert_eq!(result.phase, Phase::Complete);
    let sample = || {
        returning::run(&runtime, &Operation::Exec { name: "work-local".into(), command: "set -e; cat /workspace/move-proof; echo; cat /workspace/move-pid; kill -0 \"$(cat /workspace/move-pid)\"; cat /workspace/move-counter; echo; cat /proc/uptime".into() }, Duration::from_secs(20)).unwrap()
    };
    let before = String::from_utf8(sample()).unwrap();
    thread::sleep(Duration::from_millis(2200));
    let after = String::from_utf8(sample()).unwrap();
    eprintln!("before={before:?}\nafter={after:?}");
    assert!(before.contains("studio-move-disk"));
    assert!(after.contains("studio-move-disk"));
    let numbers = |text: &str| {
        text.lines()
            .filter_map(|s| s.trim().parse::<u64>().ok())
            .collect::<Vec<_>>()
    };
    let a = numbers(&before);
    let b = numbers(&after);
    assert_eq!(a[0], b[0]);
    assert!(b[1] > a[1], "the restored workload must keep executing");
    drop(cleanup);
    let inventory = returning::run(&runtime, &Operation::Refresh, Duration::from_secs(20)).unwrap();
    assert!(crate::model::parse_machines(&inventory).unwrap().is_empty());
    eprintln!("owned VM removed; local inventory empty");
}

#[test]
fn recovery_does_not_confuse_a_later_cold_boot_with_saved_execution() {
    let server = Server::new();
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("frozen"), "").unwrap();
    let mut backend = backend(&server.url);
    backend.transfer_root = root.path().join("transfers");
    let first = record(
        backend
            .return_machine(
                plan(root.path(), &server.url),
                &mut |_| {},
                &smol_cloud::blocking::StreamCancel::new(),
            )
            .unwrap(),
    );
    assert_eq!(first.phase, Phase::Verifying);
    fs::remove_file(root.path().join("frozen")).unwrap();
    fs::write(root.path().join("rebooted"), "").unwrap();
    let second = record(
        backend
            .continue_return(
                &first.id,
                &mut |_| {},
                &smol_cloud::blocking::StreamCancel::new(),
            )
            .unwrap(),
    );
    assert!(second.error.unwrap().contains("rebooted after restore"));
    assert_eq!(second.phase, Phase::Verifying);
    assert_eq!(commands(root.path(), "start"), 1);
}

#[test]
fn review_checks_pause_capability_without_mutating_either_machine() {
    let server = Server::new();
    let root = tempfile::tempdir().unwrap();
    let mut backend = backend(&server.url);
    backend.transfer_root = root.path().join("transfers");
    let plan = plan(root.path(), &server.url);
    let event = backend
        .prepare_return(
            plan.runtime.clone(),
            "mach-work".into(),
            Some("team".into()),
        )
        .unwrap();
    let Event::ReturnPrepared(review) = event else {
        panic!("wrong event")
    };
    assert_eq!(review.source.arch, ARCH);
    assert_eq!(review.ports[0].guest, 8080);
    assert!(!backend.transfer_root.exists());
    assert_eq!(server.count("POST "), 0);
    assert!(!root.path().join("commands").exists());
    server
        .pause
        .lock()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("wakeOnRequest");
    assert!(
        backend
            .prepare_return(plan.runtime, "mach-work".into(), Some("team".into()))
            .is_err()
    );
    assert_eq!(server.count("POST "), 0);
}
#[test]
fn changed_download_bytes_are_not_imported() {
    let server = Server::new();
    let root = tempfile::tempdir().unwrap();
    let mut backend = backend(&server.url);
    backend.transfer_root = root.path().join("transfers");
    let cancel = smol_cloud::blocking::StreamCancel::new();
    let first = record(
        backend
            .return_machine(
                plan(root.path(), &server.url),
                &mut |step| {
                    if step == Phase::Downloaded.label() {
                        cancel.cancel();
                    }
                },
                &cancel,
            )
            .unwrap(),
    );
    let (journal, _) = Journal::load(&backend.transfer_root, &first.id).unwrap();
    fs::write(journal.artifact(), b"evil").unwrap();
    let next = record(
        backend
            .continue_return(
                &first.id,
                &mut |_| {},
                &smol_cloud::blocking::StreamCancel::new(),
            )
            .unwrap(),
    );
    assert!(next.error.unwrap().contains("downloaded execution changed"));
    assert_eq!(commands(root.path(), "create"), 0);
}

#[test]
fn worker_announces_saved_return_identity_before_completion_and_accepts_stop() {
    let server = Server::new();
    server.hold_pause.store(true, Ordering::SeqCst);
    let root = tempfile::tempdir().unwrap();
    let mut b = backend(&server.url);
    b.transfer_root = root.path().join("transfers");
    let journal_root = b.transfer_root.clone();
    let plan = plan(root.path(), &server.url);
    let worker = CloudWorker::with_backend(|| {}, move || Ok(b));
    worker.submit(Action::Return(Box::new(plan))).unwrap();
    let Event::TransferStarted {
        record: crate::machine_transfer::TransferRecord::ToLocal(started),
        stage: "Preparing return",
    } = worker.events.recv_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("durable start must be the first transfer event")
    };
    let (_, saved) = Journal::load(&journal_root, &started.id).unwrap();
    assert_eq!(saved.id, started.id);
    assert!(worker.transfer_can_stop());
    worker.stop_transfer_upload();
    server.hold_pause.store(false, Ordering::SeqCst);
    let finished = loop {
        match worker.events.recv_timeout(Duration::from_secs(5)).unwrap() {
            Event::ReturnProgress(_) => {}
            Event::ReturnFinished(record) => break record,
            _ => panic!("unexpected transfer event"),
        }
    };
    assert_eq!(finished.id, started.id);
    assert!(finished.stopped);
    assert_ne!(finished.phase, Phase::Complete);
    assert_eq!(commands(root.path(), "create"), 0);
    assert_eq!(commands(root.path(), "start"), 0);
    let (_, saved) = Journal::load(&journal_root, &finished.id).unwrap();
    assert!(saved.stopped);
}
