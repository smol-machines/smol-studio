use super::*;
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, process::Command, time::Duration};

fn call(app: &mut Studio, name: &str, arguments: Value) -> Result<Value, String> {
    let name = name.to_owned();
    let request = std::thread::spawn(move || smol_studio::agents::call_desktop(&name, arguments));
    let deadline = Instant::now() + Duration::from_secs(15);
    let ctx = egui::Context::default();
    while !request.is_finished() {
        app.receive();
        app.receive_agents(&ctx);
        app.cloud.logic(&ctx, false);
        app.kubernetes.logic(&ctx, &app.runtime, false);
        assert!(Instant::now() < deadline, "agent call timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        ctx.output(|o| o.commands.is_empty()),
        "agent calls must not replace clipboard or open a browser"
    );
    request.join().unwrap()
}

#[test]
fn machine_tools_use_desktop_worker_and_report_applied_changes() {
    const CHILD: &str = "SMOL_STUDIO_MACHINE_AGENT_TEST";
    let Some(root) = std::env::var_os(CHILD) else {
        let root = tempfile::tempdir().unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args([
            "--exact",
            "ui::agents::tests::machine_tools_use_desktop_worker_and_report_applied_changes",
            "--nocapture",
        ]);
        for (key, _) in std::env::vars_os() {
            let name = key.to_string_lossy();
            if name.starts_with("SMOL") || name.starts_with("DOCKER_") {
                command.env_remove(key);
            }
        }
        command
            .env(CHILD, root.path())
            .env("XDG_CONFIG_HOME", root.path().join("config"))
            .env("XDG_DATA_HOME", root.path().join("data"))
            .env("XDG_CACHE_HOME", root.path().join("cache"))
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/nonexistent-studio-agent-test-bus",
            );
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let root = std::path::PathBuf::from(root);
    let server = AppServer::new();
    fs::write(root.join("app-port"), server.port.to_string()).unwrap();
    fs::write(root.join("status-pid"), "42").unwrap();
    let cli = root.join("smol");
    crate::test_support::write_executable(&cli, r#"#!/bin/sh
set -eu
d=$SMOLVM_DATA_DIR
case "$*" in
  'machine ls --local --json')
    [ ! -f "$d/fail-refresh" ] || exit 7
    printf '['
    if [ -f "$d/state" ]; then printf '{"name":"agent-vm","state":"%s","pid":42,"cpus":1,"memory_mib":512,"port_mappings":[{"guest":8080,"host":%s,"protocol":"tcp"}]},' "$(cat "$d/state")" "$(cat "$d/app-port")"; fi
    printf '{"name":"builder","state":"stopped","cpus":1,"memory_mib":512,"labels":{"smolvm.engine.builder":"owned"}}]\n' ;;
  'machine ls --local --json --watch --name agent-vm')
    sequence=0
    while :; do
      sequence=$((sequence + 1))
      printf '{"version":1,"name":"agent-vm","sequence":%s,"snapshot":{"machine":' "$sequence"
    printf '{"name":"agent-vm","state":"%s","pid":%s,"created_at":17,"cpus":1,"memory_mib":512,"network":true,"mounts":0,"ports":1,"shared_folders":[],"port_mappings":[{"guest":8080,"host":%s,"protocol":"tcp"}]}' "$(cat "$d/state")" "$(cat "$d/status-pid")" "$(cat "$d/app-port")"
      printf '}}\n'
      sleep 0.05
    done ;;
  'machine status --local --name agent-vm --json')
    printf '{"name":"agent-vm","state":"%s","pid":%s,"created_at":17,"cpus":1,"memory_mib":512,"network":true,"mounts":0,"ports":1,"shared_folders":[],"port_mappings":[{"guest":8080,"host":%s,"protocol":"tcp"}]}' "$(cat "$d/state")" "$(cat "$d/status-pid")" "$(cat "$d/app-port")" ;;
  'machine create --local --name agent-vm '*) echo created > "$d/state" ;;
  'machine start --local --name agent-vm') echo running > "$d/state" ;;
  'machine pause --local --name agent-vm') echo paused > "$d/state" ;;
  'machine resume --local --name agent-vm') echo running > "$d/state" ;;
  'machine stop --local --name agent-vm') echo stopped > "$d/state" ;;
  'machine rm --local --name agent-vm --yes') rm "$d/state"; touch "$d/fail-refresh" ;;
  '_engine machine logs --name agent-vm --tail 200') printf 'machine-log-marker\n' ;;
  '_engine machine exec --name agent-vm '*) printf 'command-output-marker\n'; exit 7 ;;
  *) printf 'unexpected fixture operation\n' >&2; exit 3 ;;
esac
"#).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let runtime = Runtime {
        executable: cli,
        state_dir: Some(root.clone()),
    };
    let ctx = egui::Context::default();
    let mut app =
        Studio::new(&eframe::CreationContext::_new_kittest(ctx.clone()), runtime).with_agents(&ctx);
    assert!(app.agent_error.is_none());
    let listed = call(&mut app, "studio_local_machines", json!({})).unwrap();
    assert_eq!(listed["machines"], json!([]));
    assert!(
        call(
            &mut app,
            "studio_local_machine",
            json!({"name":"builder","action":"delete"})
        )
        .is_err()
    );
    app.open_settings();
    assert!(!app.modal_open());
    app.delete = Some("pending confirmation".into());
    assert!(
        call(&mut app, "studio_local_machines", json!({}))
            .unwrap_err()
            .contains("busy")
    );
    app.delete = None;
    let created = call(
        &mut app,
        "studio_create_local_machine",
        json!({"name":"agent-vm","image":"alpine","cpus":1,"memory_mib":512}),
    )
    .unwrap();
    assert_eq!(created["completed"], true);
    assert_eq!(created["machine"]["state"], "created");
    assert_eq!(app.selected.as_deref(), Some("agent-vm"));
    assert!(
        call(
            &mut app,
            "studio_create_local_machine",
            json!({"name":"agent-vm","image":"alpine"})
        )
        .is_err()
    );
    for (action, state) in [
        ("start", "running"),
        ("pause", "paused"),
        ("resume", "running"),
    ] {
        let result = call(
            &mut app,
            "studio_local_machine",
            json!({"name":"agent-vm","action":action}),
        )
        .unwrap();
        assert_eq!(result["completed"], true);
        assert_eq!(result["machine"]["state"], state);
    }
    assert!(
        call(
            &mut app,
            "studio_local_machine",
            json!({"name":"agent-vm","action":"delete"})
        )
        .is_err()
    );
    let inspected = call(
        &mut app,
        "studio_local_machine",
        json!({"name":"agent-vm","action":"inspect"}),
    )
    .unwrap();
    assert_eq!(inspected["machine"]["state"], "running");
    let url_call = |app: &mut Studio| {
        call(
            app,
            "studio_local_machine",
            json!({"name":"agent-vm","action":"app_url","port":8080}),
        )
    };
    let opened = url_call(&mut app).unwrap();
    let url = opened["url"].as_str().unwrap().to_owned();
    assert!(url.starts_with("http://smol-"));
    assert!(url.contains(".localhost:"));
    assert_eq!(opened["location"], "local");
    assert_eq!(fetch(&url), "local-agent-app");
    assert!(
        call(
            &mut app,
            "studio_local_machine",
            json!({"name":"agent-vm","action":"app_url","port":8081})
        )
        .is_err()
    );
    fs::write(root.join("status-pid"), "43").unwrap();
    assert!(
        url_call(&mut app)
            .unwrap_err()
            .contains("changed or stopped")
    );
    fs::write(root.join("status-pid"), "42").unwrap();
    assert_eq!(url_call(&mut app).unwrap()["url"], url);
    call(
        &mut app,
        "studio_local_machine",
        json!({"name":"agent-vm","action":"pause"}),
    )
    .unwrap();
    assert!(url_call(&mut app).is_err());
    call(
        &mut app,
        "studio_local_machine",
        json!({"name":"agent-vm","action":"resume"}),
    )
    .unwrap();
    assert_eq!(url_call(&mut app).unwrap()["url"], url);
    assert_eq!(fetch(&url), "local-agent-app");
    let logs = call(
        &mut app,
        "studio_local_machine",
        json!({"name":"agent-vm","action":"logs"}),
    )
    .unwrap();
    assert!(
        logs["text"]
            .as_str()
            .unwrap()
            .contains("machine-log-marker")
    );
    let output = call(
        &mut app,
        "studio_local_machine",
        json!({"name":"agent-vm","action":"exec","command":"printf command-output-marker; exit 7"}),
    )
    .unwrap();
    assert!(
        output["text"]
            .as_str()
            .unwrap()
            .contains("command-output-marker")
    );
    assert!(output["text"].as_str().unwrap().contains("Exit status: 7"));
    assert!(app.output.as_ref().unwrap().1.contains("Exit status: 7"));
    let stopped = call(
        &mut app,
        "studio_local_machine",
        json!({"name":"agent-vm","action":"stop"}),
    )
    .unwrap();
    assert_eq!(stopped["machine"]["state"], "stopped");
    let deleted = call(
        &mut app,
        "studio_local_machine",
        json!({"name":"agent-vm","action":"delete"}),
    )
    .unwrap();
    assert_eq!(deleted["completed"], true);
    assert!(
        deleted["inventory_error"].is_string(),
        "Applied delete must not become a retryable error when refresh fails"
    );
    assert!(!root.join("state").exists());
    fs::remove_file(root.join("fail-refresh")).unwrap();
    assert_eq!(
        call(&mut app, "studio_local_machines", json!({})).unwrap()["machines"],
        json!([])
    );
    assert!(app.machine_agent.is_none());
    assert!(app.pending.is_none());
}

struct AppServer {
    port: u16,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl AppServer {
    fn new() -> Self {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            },
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let worker = std::thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        stream
                            .set_write_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let mut headers = Vec::new();
                        let mut byte = [0];
                        while !headers.ends_with(b"\r\n\r\n") && headers.len() < 32768 {
                            if stream.read_exact(&mut byte).is_err() {
                                break;
                            }
                            headers.push(byte[0]);
                        }
                        let body = "local-agent-app";
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2))
                    }
                    Err(error) => panic!("{error}"),
                }
            }
        });
        Self {
            port,
            stop,
            worker: Some(worker),
        }
    }
}
impl Drop for AppServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        self.worker.take().unwrap().join().unwrap();
    }
}
fn fetch(url: &str) -> String {
    let parsed = reqwest::Url::parse(url).unwrap();
    reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .resolve(parsed.host_str().unwrap(), "127.0.0.1:0".parse().unwrap())
        .build()
        .unwrap()
        .get(url)
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .unwrap()
}

#[test]
fn kubernetes_tools_use_the_desktop_runtime_and_keep_applied_mutations_successful() {
    const CHILD: &str = "SMOL_STUDIO_KUBE_AGENT_TEST";
    let Some(root) = std::env::var_os(CHILD) else {
        let root = tempfile::tempdir().unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "ui::agents::tests::kubernetes_tools_use_the_desktop_runtime_and_keep_applied_mutations_successful", "--nocapture"]);
        for (key, _) in std::env::vars_os() {
            let name = key.to_string_lossy();
            if name.starts_with("SMOL") || name.starts_with("DOCKER_") {
                command.env_remove(key);
            }
        }
        command
            .env(CHILD, root.path())
            .env("XDG_CONFIG_HOME", root.path().join("config"))
            .env("XDG_DATA_HOME", root.path().join("data"))
            .env("XDG_CACHE_HOME", root.path().join("cache"))
            .env("KUBECONFIG", root.path().join("kubeconfig"))
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/nonexistent-studio-agent-test-bus",
            );
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let root = std::path::PathBuf::from(root);
    let cli = root.join("smol");
    crate::test_support::write_executable(&cli,r#"#!/bin/sh
set -eu
d=$SMOLVM_DATA_DIR
cluster() { printf '{"name":"dev","machine":"smol-k8s-dev","phase":"%s","version":"test"}' "$(cat "$d/state")"; }
case "$*" in
 'machine ls --local --json') echo '[]' ;;
 'kubernetes list') [ ! -f "$d/fail-list" ] || exit 7; printf '['; if [ -f "$d/state" ]; then cluster; fi; printf ']\n' ;;
 'kubernetes status dev') cluster ;;
 'kubernetes images dev') echo '{"mode":"automatic","images":[]}' ;;
 'kubernetes kubectl dev -- get '*) echo '{"items":[]}' ;;
 'kubernetes create dev '*) echo ready > "$d/state" ;;
 'kubernetes stop dev') touch "$d/stop-entered"; if [ -f "$d/slow-stop" ]; then sleep 20; fi; echo stopped > "$d/state" ;;
 'kubernetes start dev') echo ready > "$d/state" ;;
 'kubernetes delete dev --yes') rm "$d/state"; touch "$d/fail-list" ;;
 'kubernetes logs dev --lines 200') printf 'server-log-marker\n' ;;
 'kubernetes kubectl dev -- logs app --namespace default --container app --tail=200 --timestamps=true') printf 'pod-log-marker\n' ;;
 *) echo 'unexpected fixture operation' >&2; exit 3 ;;
esac
"#).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let runtime = Runtime {
        executable: cli,
        state_dir: Some(root.clone()),
    };
    let ctx = egui::Context::default();
    let mut app =
        Studio::new(&eframe::CreationContext::_new_kittest(ctx.clone()), runtime).with_agents(&ctx);
    assert!(app.agent_error.is_none());
    assert_eq!(
        call(&mut app, "studio_kubernetes_clusters", json!({})).unwrap()["clusters"],
        json!([])
    );
    assert!(
        call(
            &mut app,
            "studio_kubernetes_cluster",
            json!({"name":"foreign","action":"delete"})
        )
        .is_err()
    );
    let created = call(
        &mut app,
        "studio_create_kubernetes_cluster",
        json!({"name":"dev"}),
    )
    .unwrap();
    assert_eq!(created["completed"], true);
    assert_eq!(created["clusters"][0]["phase"], "ready");
    let details = call(
        &mut app,
        "studio_kubernetes_cluster",
        json!({"name":"dev","action":"inspect"}),
    )
    .unwrap();
    assert_eq!(details["details"]["cluster"]["name"], "dev");
    assert!(details.to_string().find("client-key").is_none());
    fs::write(root.join("slow-stop"), b"owned cancellation fixture").unwrap();
    let stopping = std::thread::spawn(|| {
        smol_studio::agents::call_desktop(
            "studio_kubernetes_cluster",
            json!({"name":"dev","action":"stop"}),
        )
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !root.join("stop-entered").exists() {
        app.receive();
        app.receive_agents(&ctx);
        app.kubernetes.logic(&ctx, &app.runtime, false);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.kubernetes.mutating() && app.kubernetes.agent_active());
    app.kubernetes.stop_agent();
    while !stopping.is_finished() {
        app.kubernetes.logic(&ctx, &app.runtime, false);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(stopping.join().unwrap().is_err());
    assert_eq!(
        fs::read_to_string(root.join("state")).unwrap().trim(),
        "ready"
    );
    assert!(!app.kubernetes.mutating() && !app.kubernetes.agent_active());
    fs::remove_file(root.join("slow-stop")).unwrap();
    let pod = call(
        &mut app,
        "studio_kubernetes_cluster",
        json!({"name":"dev","action":"logs","namespace":"default","pod":"app","container":"app"}),
    )
    .unwrap();
    assert!(pod["text"].as_str().unwrap().contains("pod-log-marker"));
    call(
        &mut app,
        "studio_kubernetes_cluster",
        json!({"name":"dev","action":"stop"}),
    )
    .unwrap();
    assert!(
        call(
            &mut app,
            "studio_kubernetes_cluster",
            json!({"name":"dev","action":"host_access"})
        )
        .is_err()
    );
    // An invalid existing host identity makes host repair fail after a successful
    // lifecycle command; agents must not retry the already-applied mutation.
    let private = root.join("config/studio/kubernetes-private");
    fs::create_dir_all(&private).unwrap();
    fs::write(private.join("installation-id"), b"invalid").unwrap();
    let started = call(
        &mut app,
        "studio_kubernetes_cluster",
        json!({"name":"dev","action":"start"}),
    )
    .unwrap();
    assert_eq!(started["completed"], true);
    assert!(started["warning"].as_str().unwrap().contains("started"));
    let removed = call(
        &mut app,
        "studio_kubernetes_cluster",
        json!({"name":"dev","action":"delete"}),
    )
    .unwrap();
    assert_eq!(removed["completed"], true);
    assert!(removed["warning"].as_str().unwrap().contains("deleted"));
    assert!(removed["inventory_error"].is_string());
    assert!(!root.join("state").exists());
}
