use super::*;
use crate::cloud::tests::{backend, server_with};
use crate::runtime::Runtime;
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

mod local_backup;
mod preflight;
mod rejected_pause;

fn format_supported() -> (u16, String) {
    (200, json!({"supported":true}).to_string())
}
fn is_read_request(request: &str) -> bool {
    request.starts_with("GET ") || request.starts_with("POST /v1/checkpoints/check-format ")
}

const BOOT: &str = "7f0f9472-3741-48c6-899b-92817f81bedc";
fn execution() -> String {
    json!({"checkpointId":"ckpt-owned","requestId":"$REQUEST_ID","machineId":"mach-owned","idleAction":"pause","bootId":BOOT}).to_string()
}
fn server(replies: Vec<(u16, String)>) -> (String, mpsc::Receiver<String>, thread::JoinHandle<()>) {
    server_with(replies, |request, body| {
        if body.contains("$REQUEST_ID") {
            assert!(request.starts_with("GET /v1/checkpoints/ckpt-owned/restores/"));
            assert!(
                request
                    .lines()
                    .next()
                    .unwrap()
                    .ends_with("/execution HTTP/1.1")
            );
            body.replace("$REQUEST_ID", request.split('/').nth(5).unwrap())
        } else {
            body
        }
    })
}

fn fixture(root: &Path, endpoint: &str) -> Plan {
    let checkpoint = root.join("saved.checkpoint");
    fs::write(&checkpoint, b"data").unwrap();
    let mut status = json!({"name":"dev","created_at":42,"pid":17,"state":"running","running":true,"cpus":1,"memory_mib":512,"branchable":false,"mounts":0,"image":null});
    fs::write(root.join("status.json"), status.to_string()).unwrap();
    fs::write(root.join("running.json"), status.to_string()).unwrap();
    status["state"] = "paused".into();
    status["pid"] = Value::Null;
    status["running"] = false.into();
    status["paused_checkpoint"] = json!(checkpoint);
    fs::write(root.join("paused.json"), status.to_string()).unwrap();
    fs::write(
        root.join("pause-result.json"),
        json!({"name":"dev","created_at":42,"state":"paused","checkpoint":checkpoint}).to_string(),
    )
    .unwrap();
    fs::write(root.join("boot-id"), BOOT).unwrap();
    fs::write(
        root.join("requirements.json"),
        json!({
            "name":"dev", "created_at":42, "pid":17, "pid_start_time":12345,
            "architecture":"arm64", "engine_version":"1.35.0", "format_version":4,
            "device_profile":"smolvm-image-archive-v1", "cpus":1, "memory_mib":512
        })
        .to_string(),
    )
    .unwrap();
    let executable = root.join("smol");
    crate::test_support::write_executable(
        &executable,
        r#"#!/bin/sh
base=$(dirname "$0")
case "$*" in *--help*) echo --json; exit 0;; esac
printf '%s\n' "$2" >> "$base/commands"
case "$2" in
ls)
    [ "$*" = 'machine ls --local --json --watch --name dev' ] || exit 83
    sequence=0
    while :; do
        sequence=$((sequence + 1))
        printf '{"version":1,"name":"dev","sequence":%s,"snapshot":{"machine":%s}}\n' "$sequence" "$(cat "$base/status.json")"
        sleep 0.05
    done;;
status) cat "$base/status.json";;
checkpoint-requirements) cat "$base/requirements.json";;
exec)
    [ ! -f "$base/fail-recovery-exec" ] || exit 7
    cat "$base/boot-id"
    if [ -f "$base/after-identity-status.json" ]; then
        cp "$base/after-identity-status.json" "$base/status.json"
    fi
    ;;
pause)
    if [ -f "$base/reject-pause" ]; then
        if [ -f "$base/after-rejected-pause.json" ]; then
            cp "$base/after-rejected-pause.json" "$base/status.json"
        fi
        if [ -f "$base/after-rejected-boot-id" ]; then
            cp "$base/after-rejected-boot-id" "$base/boot-id"
        fi
        if [ -f "$base/reject-identity-read" ]; then
            touch "$base/fail-recovery-exec"
        fi
        if [ -f "$base/change-after-recovery-read.json" ]; then
            cp "$base/change-after-recovery-read.json" "$base/after-identity-status.json"
        fi
        echo 'checkpoint profile does not support SSH agent forwarding' >&2
        exit 8
    fi
    cp "$base/paused.json" "$base/status.json"; cat "$base/pause-result.json";;
resume)
    [ "$*" = "machine resume --local --name dev" ] || exit 82
    grep -q '"kept_local":true' "$base"/journal/move-*/record.json || exit 81
    [ ! -f "$base/fail-resume" ] || exit 8
    cp "$base/running.json" "$base/status.json"
    [ ! -f "$base/lose-resume-reply" ] || exit 7
    ;;
*) exit 9;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let runtime = Runtime {
        executable,
        state_dir: None,
    };
    // A parallel test can fork while fs::write still holds this executable
    // open; its child briefly inherits the writer until exec closes it.
    // Retry only that launch error during fixture setup, never a mutation.
    let deadline = Instant::now() + Duration::from_secs(2);
    let source = loop {
        match transfer::source(&runtime, "dev") {
            Ok(source) => break source,
            Err(error) if error.contains("Text file busy") && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("{error}"),
        }
    };
    Plan {
        runtime,
        source,
        account: "t-team".into(),
        account_label: "Team".into(),
        endpoint: endpoint.into(),
        cloud_name: "cloud-dev".into(),
        outbound: false,
    }
}
fn identity(tenant: &str) -> String {
    json!({"subject":"test","tenantId":tenant,"tenantName":"Team","tenantStatus":"active","checkpointRestoreVersion":1,"scopes":["machine:read","machine:create","machine:exec"]}).to_string()
}

#[test]
fn incompatible_cloud_is_refused_before_source_commands_or_transfer_creation() {
    for version in [None, Some(0), Some(2)] {
        let root = tempfile::tempdir().unwrap();
        let mut identity: Value = serde_json::from_str(&identity("t-team")).unwrap();
        identity
            .as_object_mut()
            .unwrap()
            .remove("checkpointRestoreVersion");
        if let Some(version) = version {
            identity["checkpointRestoreVersion"] = json!(version);
        }
        let (endpoint, requests, join) = server(vec![
            (200, identity.to_string()),
            (200, identity.to_string()),
        ]);
        let plan = fixture(root.path(), &endpoint);
        let before = fs::read(root.path().join("commands")).unwrap();
        let mut b = backend(&endpoint);
        b.transfer_root = root.path().join("journal");
        let prepared = b.prepare_move(plan.runtime.clone(), "dev".into(), Some("t-team".into()));
        assert!(prepared.err().unwrap().contains("has not been paused"));
        let moved = b.move_machine(plan, &mut |_| panic!("no transfer stage may run"));
        assert!(moved.err().unwrap().contains("has not been paused"));
        assert_eq!(fs::read(root.path().join("commands")).unwrap(), before);
        assert!(!b.transfer_root.exists());
        join.join().unwrap();
        let requests: Vec<_> = requests.try_iter().collect();
        assert_eq!(requests.len(), 2);
        assert!(requests.iter().all(|r| r.starts_with("GET /v1/me ")));
    }
}
fn checkpoint() -> Value {
    json!({"id":"ckpt-owned","machineId":"","status":"available","sizeBytes":4,"arch":"amd64","createdAt":"now"})
}
fn upload(url: &str) -> String {
    json!({"checkpoint":checkpoint(),"partSizeBytes":4,"uploadUrls":[format!("{url}/part?signature=must-not-persist")],"expiresAt":"later"}).to_string()
}
fn requests_scoped(rows: &[String]) {
    for r in rows {
        let headers = r.split("\r\n\r\n").next().unwrap().to_lowercase();
        assert!(headers.contains("smol-tenant: t-team"));
        assert!(headers.contains("authorization: bearer test-access"));
    }
}
fn finished(event: Event) -> Record {
    match event {
        Event::MoveFinished(r) => *r,
        _ => panic!("transfer result missing"),
    }
}
fn journal(root: &Path) -> Record {
    let latest: String =
        serde_json::from_slice(&fs::read(root.join("latest.json")).unwrap()).unwrap();
    let bytes = fs::read(root.join(latest).join("record.json")).unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(!text.contains("test-access"));
    assert!(!text.contains("signature="));
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn rejected_checkpoint_keeps_ordinary_source_running_without_allocating_cloud_resources() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        format_supported(),
        (200, "[]".into()),
    ]);
    let plan = fixture(root.path(), &url);
    assert!(!plan.source.branchable);
    fs::write(root.path().join("reject-pause"), b"").unwrap();
    let original = fs::read(root.path().join("status.json")).unwrap();
    let mut backend = backend(&url);
    backend.transfer_root = root.path().join("journal");
    let source = crate::app_routes::Resource::local(&plan.runtime, "dev", 42).unwrap();
    let bookmark = backend.apps().unwrap().local(&source, 8080, 9, 17).unwrap();
    let result = finished(backend.move_machine(plan, &mut |_| {}).unwrap());
    assert!(
        result
            .error
            .as_deref()
            .unwrap()
            .contains("SSH agent forwarding")
    );
    assert!(!result.complete);
    assert!(result.checkpoint_file.is_none());
    assert!(result.checkpoint_id.is_none());
    assert!(result.machine_id.is_none());
    assert_eq!(fs::read(root.path().join("status.json")).unwrap(), original);
    assert_eq!(journal(&backend.transfer_root).error, result.error);
    let apps = backend.apps().unwrap().saved_apps();
    assert_eq!(apps[0].url, bookmark);
    assert!(
        !apps[0].held,
        "rejected pause must not strand a running app"
    );
    join.join().unwrap();
    let rows: Vec<_> = requests.try_iter().collect();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|request| is_read_request(request)));
    let commands = fs::read_to_string(root.path().join("commands")).unwrap();
    assert!(commands.lines().any(|command| command == "pause"));
    assert!(!commands.lines().any(|command| command == "resume"));
}

#[test]
fn reviewed_move_scopes_requests_and_records_ids_before_upload_and_start() {
    let root = tempfile::tempdir().unwrap();
    let (objects, object_requests, object_join) = server(vec![(200, String::new())]);
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        format_supported(),
        (200, "[]".into()),
        (201, upload(&objects)),
        (200, checkpoint().to_string()),
        (
            201,
            json!({"id":"mach-owned","idleAction":"pause","state":"stopped"}).to_string(),
        ),
        (
            200,
            json!({"id":"mach-owned","idleAction":"pause","state":"started","ready":true})
                .to_string(),
        ),
        (
            200,
            json!({"id":"mach-owned","idleAction":"pause","state":"started","ready":true})
                .to_string(),
        ),
        (200, execution()),
    ]);
    let plan = fixture(root.path(), &url);
    let mut backend = backend(&url);
    backend.transfer_root = root.path().join("journal");
    let saved = backend.transfer_root.clone();
    let record = finished(
        backend
            .move_machine(plan, &mut |stage| {
                let r = journal(&saved);
                if stage == "Pausing local execution" {
                    assert_eq!(r.boot_id.as_deref(), Some(BOOT));
                }
                if stage == "Uploading saved execution" {
                    assert_eq!(r.checkpoint_id.as_deref(), Some("ckpt-owned"));
                }
                if stage == "Starting cloud machine" {
                    assert_eq!(r.machine_id.as_deref(), Some("mach-owned"));
                }
                if stage == "Restoring in cloud" {
                    let key = r.restore_request_id.as_deref().unwrap();
                    assert_eq!(key.len(), 32);
                    assert!(key.bytes().all(|b| b.is_ascii_hexdigit()));
                }
            })
            .unwrap(),
    );
    assert!(record.complete);
    assert!(record.error.is_none());
    assert!(journal(&saved).complete);
    assert!(
        fs::read_to_string(root.path().join("status.json"))
            .unwrap()
            .contains("paused")
    );
    join.join().unwrap();
    object_join.join().unwrap();
    let rows: Vec<_> = requests.try_iter().collect();
    assert_eq!(rows.len(), 9);
    requests_scoped(&rows);
    assert!(rows[5].contains("\"mode\":\"blocked\""));
    assert!(rows[5].contains("\"idleAction\":\"pause\""));
    let key = record.restore_request_id.as_deref().unwrap();
    assert!(rows[5].contains(&format!("\"requestId\":\"{key}\"")));
    assert!(rows[6].starts_with(&format!(
        "POST /v1/checkpoints/ckpt-owned/restores/{key}/start "
    )));
    let r = object_requests.recv().unwrap().to_lowercase();
    assert!(!r.contains("authorization:"));
    assert!(!r.contains("smol-tenant:"));
    assert!(
        !fs::read_to_string(root.path().join("commands"))
            .unwrap()
            .contains("resume")
    );
}

#[test]
fn account_change_refuses_before_pausing_or_allocating() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![(200, identity("other"))]);
    let plan = fixture(root.path(), &url);
    let mut backend = backend(&url);
    backend.transfer_root = root.path().join("journal");
    assert!(backend.move_machine(plan, &mut |_| {}).is_err());
    assert!(!backend.transfer_root.exists());
    assert!(
        !fs::read_to_string(root.path().join("commands"))
            .unwrap()
            .contains("pause")
    );
    join.join().unwrap();
    requests_scoped(&requests.try_iter().collect::<Vec<_>>());
}

#[test]
fn another_pause_generation_leaves_cloud_copy_stopped() {
    let root = tempfile::tempdir().unwrap();
    let (objects, _, object_join) = server(vec![(200, String::new())]);
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        format_supported(),
        (200, "[]".into()),
        (201, upload(&objects)),
        (200, checkpoint().to_string()),
        (
            201,
            json!({"id":"mach-owned","idleAction":"pause","state":"stopped"}).to_string(),
        ),
    ]);
    let plan = fixture(root.path(), &url);
    let mut backend = backend(&url);
    backend.transfer_root = root.path().join("journal");
    let record = finished(
        backend
            .move_machine(plan, &mut |stage| {
                if stage == "Starting cloud machine" {
                    let path = root.path().join("status.json");
                    let mut status: Value =
                        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                    status["paused_checkpoint"] =
                        json!(root.path().join("a-later-pause.checkpoint"));
                    fs::write(path, status.to_string()).unwrap();
                }
            })
            .unwrap(),
    );
    assert!(!record.complete);
    assert!(
        record
            .error
            .as_deref()
            .unwrap()
            .contains("changed or resumed")
    );
    assert_eq!(
        journal(&backend.transfer_root).machine_id.as_deref(),
        Some("mach-owned")
    );
    join.join().unwrap();
    object_join.join().unwrap();
    assert_eq!(requests.try_iter().count(), 6);
}

#[test]
fn upload_waits_for_durable_ownership_and_failure_keeps_known_id() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        format_supported(),
        (200, "[]".into()),
        (201, upload("http://127.0.0.1:9")),
    ]);
    let plan = fixture(root.path(), &url);
    let mut backend = backend(&url);
    backend.transfer_root = root.path().join("journal");
    let saved = backend.transfer_root.clone();
    let record = finished(
        backend
            .move_machine(plan, &mut |stage| {
                if stage == "Allocating cloud checkpoint" {
                    let latest: String =
                        serde_json::from_slice(&fs::read(saved.join("latest.json")).unwrap())
                            .unwrap();
                    fs::remove_dir_all(saved.join(latest)).unwrap();
                }
            })
            .unwrap(),
    );
    assert!(!record.complete);
    assert!(record.error.is_some());
    assert_eq!(record.checkpoint_id.as_deref(), Some("ckpt-owned"));
    assert!(record.machine_id.is_none());
    join.join().unwrap();
    assert_eq!(requests.try_iter().count(), 4);
}

#[test]
fn start_failure_preserves_both_resources_and_never_resumes_local_automatically() {
    let root = tempfile::tempdir().unwrap();
    let (objects, _, object_join) = server(vec![(200, String::new())]);
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        format_supported(),
        (200, "[]".into()),
        (201, upload(&objects)),
        (200, checkpoint().to_string()),
        (
            201,
            json!({"id":"mach-owned","idleAction":"pause","state":"stopped"}).to_string(),
        ),
        (403, "private signed URL diagnostic".into()),
    ]);
    let plan = fixture(root.path(), &url);
    let mut backend = backend(&url);
    backend.transfer_root = root.path().join("journal");
    let record = finished(backend.move_machine(plan, &mut |_| {}).unwrap());
    assert!(!record.complete);
    assert!(record.error.is_some());
    assert!(!record.error.unwrap().contains("private signed"));
    let saved = journal(&backend.transfer_root);
    assert_eq!(saved.machine_id.as_deref(), Some("mach-owned"));
    assert_eq!(saved.checkpoint_id.as_deref(), Some("ckpt-owned"));
    assert!(
        !fs::read_to_string(root.path().join("commands"))
            .unwrap()
            .contains("resume")
    );
    join.join().unwrap();
    object_join.join().unwrap();
    let rows: Vec<_> = requests.try_iter().collect();
    assert_eq!(rows.len(), 7);
    requests_scoped(&rows);
}

#[test]
#[ignore = "moves an explicitly owned local fixture to cloud; requires SMOL_STUDIO_LIVE_MUTATION=1 and SMOL_STUDIO_TRANSFER_FIXTURE"]
fn live_owned_local_to_cloud_move() {
    live_owned_move(false);
}

#[test]
#[ignore = "interrupts and recovers an explicitly owned cloud transfer; requires SMOL_STUDIO_LIVE_MUTATION=1 and SMOL_STUDIO_TRANSFER_FIXTURE"]
fn live_owned_interrupted_move_recovers_from_journal() {
    live_owned_move(true);
}

fn live_owned_move(interrupt: bool) {
    assert_eq!(
        std::env::var("SMOL_STUDIO_LIVE_MUTATION").as_deref(),
        Ok("1")
    );
    let fixture_path = std::path::PathBuf::from(
        std::env::var_os("SMOL_STUDIO_TRANSFER_FIXTURE").expect("owned fixture record"),
    );
    let fixture: Value = serde_json::from_slice(&fs::read(&fixture_path).unwrap()).unwrap();
    assert_eq!(fixture["phase"], "ready");
    let name = fixture["name"].as_str().unwrap().to_owned();
    assert!(name.starts_with("studio-handoff-"));
    let runtime = Runtime {
        executable: fixture["cli"].as_str().unwrap().into(),
        state_dir: Some(fixture["root"].as_str().unwrap().into()),
    };
    let mut b = backend(DEFAULT_BASE_URL);
    b.http = http_client().unwrap();
    b.act(Action::UseCli).unwrap();
    b.transfer_root = fixture["journal_root"]
        .as_str()
        .map(Into::into)
        .unwrap_or_else(|| fixture_path.parent().unwrap().join("live-transfer-journal"));
    assert!(
        !b.transfer_root.exists(),
        "inspect the prior transfer before rerunning"
    );
    let Event::MovePrepared(plan) = b.prepare_move(runtime, name.clone(), None).unwrap() else {
        panic!("expected reviewed move");
    };
    assert_eq!(Some(plan.source.created_at), fixture["created_at"].as_u64());
    let original_pid = crate::runtime::capture(
        &mut plan
            .runtime
            .command(&crate::model::Operation::Exec {
                name,
                command: "cat /workspace/transfer-pid".into(),
            })
            .unwrap(),
        Duration::from_secs(30),
        4096,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    struct InterruptedAfterRestore;
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        b.move_machine(*plan, &mut |stage| {
            println!("{stage}");
            if interrupt && stage == "Starting cloud machine" {
                std::panic::panic_any(InterruptedAfterRestore);
            }
        })
    }));
    let record = match outcome {
        Ok(result) => finished(result.unwrap()),
        Err(reason) if reason.is::<InterruptedAfterRestore>() => {
            let root = b.transfer_root.clone();
            let saved = journal(&root);
            assert!(saved.machine_id.is_some());
            assert!(!saved.complete);
            // Fresh worker/session, with no plan or resource IDs supplied by
            // the old UI; ownership comes entirely from the durable journal.
            b = backend(DEFAULT_BASE_URL);
            b.http = http_client().unwrap();
            b.act(Action::UseCli).unwrap();
            b.transfer_root = root;
            println!("Fresh backend recovering saved transfer {}", saved.id);
            finished(
                b.continue_move(&saved.id, &mut |stage| println!("{stage}"))
                    .unwrap(),
            )
        }
        Err(reason) => std::panic::resume_unwind(reason),
    };
    let client = b.transfer_client(&record.plan).unwrap();
    let verified: Result<()> = (|| {
        if let Some(error) = &record.error {
            return Err(error.clone());
        }
        if !record.complete {
            return Err("Move did not complete".into());
        }
        transfer::ensure_paused(&record.plan, record.checkpoint_file.as_deref().unwrap())?;
        let machine = record
            .machine_id
            .as_deref()
            .ok_or("missing cloud machine")?;
        let output = client.exec(machine, &smol_cloud::types::Command {
            command: vec!["sh".into(), "-c".into(),
                "set -eux; test \"$(cat /workspace/transfer-marker)\" = studio-handoff-data; kill -0 \"$(cat /workspace/transfer-pid)\"; before=$(cat /workspace/transfer-counter); sleep 2; after=$(cat /workspace/transfer-counter); test \"$after\" -gt \"$before\"; cat /workspace/transfer-pid".into()],
            timeout_seconds: Some(20),
            ..Default::default()
        }, Duration::from_secs(30)).map_err(cloud_error)?;
        if output.exit_code != Some(0) || output.stdout_bytes() != original_pid {
            return Err(format!(
                "Cloud continuity check: exit={:?}, expected PID={:?}, actual PID={:?}, diagnostics={}",
                output.exit_code,
                String::from_utf8_lossy(&original_pid),
                String::from_utf8_lossy(&output.stdout_bytes()),
                String::from_utf8_lossy(&output.stderr_bytes())
            ));
        }
        println!(
            "Verified saved files, original process PID, advancing heartbeat, and paused local source."
        );
        if let Some(port) = fixture["app_port"].as_u64() {
            if !record.ports_configured || record.app_url.is_none() {
                return Err("The moved app has no confirmed ports or browser URL.".into());
            }
            let body = b.request(
                Method::GET,
                &format!("/v1/machines/{machine}/connect/{port}"),
                Some(&record.plan.account),
                None,
            )?;
            if String::from_utf8_lossy(&body).trim() != "studio-handoff-app" {
                return Err("The moved app did not return its original HTTP payload.".into());
            }
            println!(
                "Verified published app port, cloud browser URL, and authenticated HTTP payload after transfer recovery."
            );
        }
        Ok(())
    })();
    // Remove only IDs returned by this move; retain the journal for recovery if cleanup fails.
    if let Some(id) = &record.machine_id {
        client
            .delete(id)
            .map_err(cloud_error)
            .expect("delete owned cloud machine");
        assert_eq!(client.machine(id).unwrap_err().status(), Some(404));
    }
    if let Some(id) = &record.checkpoint_id {
        client
            .delete_checkpoint(id)
            .map_err(cloud_error)
            .expect("delete owned checkpoint");
        assert_eq!(client.get_checkpoint(id).unwrap_err().status(), Some(404));
    }
    println!("Owned cloud resources removed.");
    verified.unwrap();
}

mod live;
mod ports;
mod recovery;

#[test]
fn upload_progress_can_stop_in_flight_without_completing_the_cloud_move() {
    use std::io::{BufRead, BufReader, Read};
    use std::net::TcpListener;

    const SIZE: u64 = 2 * 1_048_576;
    let root = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let object_url = format!("http://{}/part", listener.local_addr().unwrap());
    let object_join = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("upload never connected: {e}"),
            }
        };
        // BSD sockets inherit O_NONBLOCK from the listener; this fixture uses
        // blocking reads with a deadline after the bounded accept loop.
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut input = BufReader::new(socket);
        let mut headers = String::new();
        loop {
            let mut line = String::new();
            assert!(input.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            headers.push_str(&line);
        }
        assert!(headers.starts_with("PUT /part "));
        assert!(
            headers
                .to_lowercase()
                .contains(&format!("content-length: {SIZE}"))
        );
        assert_eq!(
            std::io::copy(&mut input.by_ref().take(SIZE), &mut std::io::sink()).unwrap(),
            SIZE
        );
        // Keep the response pending. Cancellation must close this in-flight
        // upload even when all bytes have been handed to the transport.
        assert_eq!(input.read(&mut [0; 1]).unwrap(), 0);
    });
    let mut allocation: Value = serde_json::from_str(&upload("unused")).unwrap();
    allocation["checkpoint"]["sizeBytes"] = json!(SIZE);
    allocation["partSizeBytes"] = json!(SIZE);
    allocation["uploadUrls"] = json!([object_url]);
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        format_supported(),
        (200, "[]".into()),
        (201, allocation.to_string()),
    ]);
    let plan = fixture(root.path(), &url);
    fs::write(
        root.path().join("saved.checkpoint"),
        vec![b'x'; SIZE as usize],
    )
    .unwrap();
    let mut b = backend(&url);
    b.transfer_root = root.path().join("journal");
    let saved = b.transfer_root.clone();
    let token = smol_cloud::blocking::StreamCancel::new();
    let mut observed = Vec::new();
    let record = finished(
        b.move_machine_cancellable(
            plan,
            &mut |_| {},
            &mut |bytes, total| {
                assert_eq!(total, SIZE);
                assert!(bytes <= total);
                let durable = journal(&saved);
                assert_eq!(durable.stage, "Uploading saved execution");
                assert!(!durable.complete);
                assert_eq!(durable.checkpoint_id.as_deref(), Some("ckpt-owned"));
                observed.push((bytes, total));
                if bytes == total {
                    token.cancel();
                }
            },
            &token,
        )
        .unwrap(),
    );
    assert_eq!(observed.last(), Some(&(SIZE, SIZE)));
    assert!(record.stopped && !record.complete && record.error.is_none());
    assert!(record.machine_id.is_none());
    transfer::ensure_paused(&record.plan, record.checkpoint_file.as_deref().unwrap()).unwrap();
    join.join().unwrap();
    object_join.join().unwrap();
    assert_eq!(
        requests.try_iter().count(),
        4,
        "no cloud completion or restore may follow cancellation"
    );
}

#[test]
fn stopping_upload_retains_owned_checkpoint_without_completing_or_resuming() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        format_supported(),
        (200, "[]".into()),
        (201, upload("http://127.0.0.1:9")),
    ]);
    let plan = fixture(root.path(), &url);
    let mut b = backend(&url);
    b.transfer_root = root.path().join("journal");
    let token = smol_cloud::blocking::StreamCancel::new();
    let record = finished(
        b.move_machine_cancellable(
            plan,
            &mut |stage| {
                if stage == "Uploading saved execution" {
                    token.cancel();
                }
            },
            &mut |_, _| {},
            &token,
        )
        .unwrap(),
    );
    assert!(record.stopped);
    assert!(!record.complete);
    assert!(record.error.is_none());
    assert_eq!(record.checkpoint_id.as_deref(), Some("ckpt-owned"));
    assert!(record.machine_id.is_none());
    assert!(journal(&b.transfer_root).stopped);
    transfer::ensure_paused(&record.plan, record.checkpoint_file.as_ref().unwrap()).unwrap();
    join.join().unwrap();
    let rows: Vec<_> = requests.try_iter().collect();
    assert_eq!(rows.len(), 4);
    requests_scoped(&rows);
    assert!(
        !fs::read_to_string(root.path().join("commands"))
            .unwrap()
            .contains("resume")
    );
}

#[test]
fn missing_exec_permission_or_invalid_local_identity_refuses_before_pause() {
    for scoped in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut responses = vec![(
            200,
            if scoped {
                identity("t-team")
            } else {
                let mut identity: Value = serde_json::from_str(&identity("t-team")).unwrap();
                identity["scopes"] = json!(["machine:read", "machine:create"]);
                identity.to_string()
            },
        )];
        if scoped {
            responses.push(format_supported());
            responses.push((200, "[]".into()));
        }
        let (url, requests, join) = server(responses);
        let plan = fixture(root.path(), &url);
        fs::write(root.path().join("boot-id"), "invalid-guest-output").unwrap();
        let mut b = backend(&url);
        b.transfer_root = root.path().join("journal");
        let outcome = b.move_machine(plan, &mut |_| {});
        if scoped {
            let record = finished(outcome.unwrap());
            assert!(!record.complete);
            assert!(record.error.unwrap().contains("boot identity"));
            assert!(record.checkpoint_id.is_none());
        } else {
            assert!(outcome.is_err());
        }
        let commands = fs::read_to_string(root.path().join("commands")).unwrap();
        assert!(!commands.contains("pause"));
        assert!(!commands.contains("resume"));
        join.join().unwrap();
        assert!(requests.try_iter().all(|r| is_read_request(&r)));
    }
}

#[test]
fn ignored_or_unsupported_idle_pause_preserves_owned_machine_without_starting() {
    for idle in [None, Some("stop"), Some("future-policy")] {
        let root = tempfile::tempdir().unwrap();
        let (objects, _, object_join) = server(vec![(200, String::new())]);
        let (url, requests, join) = server(vec![
            (200, identity("t-team")),
            format_supported(),
            (200, "[]".into()),
            (201, upload(&objects)),
            (200, checkpoint().to_string()),
            (
                201,
                json!({"id":"mach-owned","state":"stopped","idleAction":idle}).to_string(),
            ),
        ]);
        let plan = fixture(root.path(), &url);
        let source = crate::app_routes::Resource::local(&plan.runtime, "dev", 42).unwrap();
        let mut b = backend(&url);
        b.transfer_root = root.path().join("journal");
        let bookmark = b.apps().unwrap().local(&source, 8080, 18080, 17).unwrap();
        let record = finished(b.move_machine(plan, &mut |_| {}).unwrap());
        assert!(!record.complete);
        let error = record.error.as_deref().unwrap();
        assert!(error.contains("save its memory"), "{error}");
        let saved = journal(&b.transfer_root);
        assert_eq!(saved.machine_id.as_deref(), Some("mach-owned"));
        assert_eq!(saved.checkpoint_id.as_deref(), Some("ckpt-owned"));
        transfer::ensure_paused(&saved.plan, saved.checkpoint_file.as_deref().unwrap()).unwrap();
        let apps = b.apps().unwrap().saved_apps();
        assert!(apps[0].held);
        assert_eq!(apps[0].url, bookmark);
        assert_eq!(apps[0].resource, source);
        join.join().unwrap();
        object_join.join().unwrap();
        let rows: Vec<_> = requests.try_iter().collect();
        assert_eq!(rows.len(), 6);
        assert!(rows[5].contains("\"idleAction\":\"pause\""));
        assert!(
            !rows
                .iter()
                .any(|r| r.contains("/start ") || r.starts_with("DELETE "))
        );
    }
}

#[test]
fn transfer_start_notification_is_durable_and_can_stop_before_pausing() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        format_supported(),
        (200, "[]".into()),
    ]);
    let plan = fixture(root.path(), &url);
    let mut b = backend(&url);
    b.transfer_root = root.path().join("journal");
    let journal_root = b.transfer_root.clone();
    let token = smol_cloud::blocking::StreamCancel::new();
    let cancel = token.clone();
    let (sent, received) = mpsc::channel();
    b.transfer_started = Some(Box::new(move |record, stage| {
        assert_eq!(stage, "Preparing move to cloud");
        let transfer::TransferRecord::ToCloud(record) = record else {
            panic!("wrong direction")
        };
        let (_, saved) = Journal::load(journal_root.clone(), &record.id).unwrap();
        assert_eq!(saved.id, record.id);
        assert!(!saved.complete);
        assert!(saved.checkpoint_file.is_none());
        sent.send(record.id.clone()).unwrap();
        cancel.cancel();
    }));
    let record = finished(
        b.move_machine_cancellable(plan, &mut |_| {}, &mut |_, _| {}, &token)
            .unwrap(),
    );
    assert_eq!(
        record.id,
        received.recv_timeout(Duration::from_secs(2)).unwrap()
    );
    assert!(record.stopped);
    assert!(!record.complete);
    assert!(record.checkpoint_file.is_none());
    let commands = fs::read_to_string(root.path().join("commands")).unwrap();
    assert!(!commands.lines().any(|line| line == "pause"));
    join.join().unwrap();
    assert_eq!(requests.try_iter().count(), 3);
}
