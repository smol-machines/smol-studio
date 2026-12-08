use super::*;
use std::{fs, os::unix::fs::PermissionsExt, process::Command, time::Duration};

#[test]
fn menu_actions_use_the_worker_and_reject_busy_modal_and_replaced_targets() {
    const CHILD: &str = "SMOL_STUDIO_WORKLOAD_MENU_TEST";
    let Some(root) = std::env::var_os(CHILD) else {
        let root = tempfile::tempdir().unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "ui::workload_menu::tests::menu_actions_use_the_worker_and_reject_busy_modal_and_replaced_targets", "--nocapture"]);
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
                "unix:path=/nonexistent-studio-menu-test-bus",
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
    fs::write(root.join("state"), "stopped").unwrap();
    let cli = root.join("smol");
    crate::test_support::write_executable(&cli, r#"#!/bin/sh
set -eu
case "$*" in
'machine ls --local --json') state=$(cat "$SMOLVM_DATA_DIR/state"); pid=null; if test "$state" = running; then pid=456; fi; printf '[{"name":"menu-a","state":"%s","pid":%s,"cpus":1,"memory_mib":512},{"name":"menu-b","state":"stopped","cpus":1,"memory_mib":512} ]\n' "$state" "$pid" ;;
'machine start --local --name menu-a') echo running > "$SMOLVM_DATA_DIR/state"; echo start >> "$SMOLVM_DATA_DIR/actions" ;;
'machine stop --local --name menu-a') if test -f "$SMOLVM_DATA_DIR/block-stop"; then touch "$SMOLVM_DATA_DIR/stopping"; exec sleep 60; fi; echo stopped > "$SMOLVM_DATA_DIR/state"; echo stop >> "$SMOLVM_DATA_DIR/actions" ;;
*) echo 'unexpected operation'  >&2; exit 3 ;;
esac
"#).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let engine = root.join("smolvm");
    crate::test_support::write_executable(
        &engine,
        r#"#!/bin/sh
set -eu
test "$*" = "machine stop --force --name menu-a --pid 456"
echo stopped > "$SMOLVM_DATA_DIR/state"
echo kill >> "$SMOLVM_DATA_DIR/actions"
"#,
    )
    .unwrap();
    fs::set_permissions(engine, fs::Permissions::from_mode(0o700)).unwrap();
    let runtime = Runtime {
        executable: cli,
        state_dir: Some(root.clone()),
    };
    let ctx = egui::Context::default();
    let mut app = Studio::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
        runtime.clone(),
    );
    fn settle(app: &mut Studio) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !app.local_ready() || app.inventory.busy() {
            app.receive();
            app.receive_inventory();
            assert!(
                Instant::now() < deadline,
                "worker/inventory did not settle: {:?}",
                app.error
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    settle(&mut app);
    let action = |verb| Action {
        target: Target::Local(runtime.clone(), "menu-a".into()),
        verb,
    };
    app.open_settings();
    assert!(!app.modal_open());
    app.delete = Some("pending confirmation".into());
    assert!(!app.workload_menu_action(&ctx, action(Verb::Start)));
    app.delete = None;
    assert!(app.workload_menu_action(&ctx, action(Verb::Start)));
    assert!(
        !app.workload_menu_action(&ctx, action(Verb::Start)),
        "queued duplicate cannot bypass busy guard"
    );
    settle(&mut app);
    assert_eq!(fs::read_to_string(root.join("actions")).unwrap(), "start\n");
    assert_eq!(
        app.machines
            .iter()
            .find(|m| m.name == "menu-b")
            .unwrap()
            .state,
        "stopped"
    );
    assert!(
        !app.workload_menu_action(&ctx, action(Verb::Start)),
        "state changed after start"
    );
    assert!(app.workload_menu_action(&ctx, action(Verb::Files)));
    assert_eq!(app.selected.as_deref(), Some("menu-a"));
    assert_eq!(app.tab, Tab::Files);
    assert!(app.workload_menu_action(&ctx, action(Verb::Logs)));
    assert_eq!(app.tab, Tab::Logs);
    assert!(app.workload_menu_action(&ctx, action(Verb::Terminal)));
    assert_eq!(app.tab, Tab::Console);
    app.runtime.state_dir = Some(root.join("replacement"));
    assert!(
        !app.workload_menu_action(&ctx, action(Verb::Stop)),
        "same name in a new runtime is not the selected workload"
    );
    app.runtime = runtime.clone();
    let removed = Action {
        target: Target::Local(runtime.clone(), "removed-machine".into()),
        verb: Verb::Stop,
    };
    assert!(!app.workload_menu_action(&ctx, removed));
    assert!(app.workload_menu_action(&ctx, action(Verb::Stop)));
    settle(&mut app);
    assert_eq!(
        fs::read_to_string(root.join("actions")).unwrap(),
        "start\nstop\n"
    );
    assert!(app.machines.iter().all(|m| m.state == "stopped"));
    // A change made outside Studio must appear after the next menu opening,
    // while the main workspace and its selection remain unchanged.
    app.workspace = Workspace::ActivityMonitor;
    fs::write(root.join("state"), "running").unwrap();
    app.refresh_workload_menu(&ctx);
    app.refresh_workload_menu(&ctx);
    assert!(
        !app.workload_menu().permits(&action(Verb::Start)),
        "cached lifecycle state is disabled during the read"
    );
    settle(&mut app);
    assert!(app.workspace == Workspace::ActivityMonitor);
    assert!(app.workload_menu().permits(&action(Verb::Stop)));
    assert!(!app.workload_menu().permits(&action(Verb::Start)));
    assert_eq!(
        fs::read_to_string(root.join("actions")).unwrap(),
        "start\nstop\n",
        "refresh must not execute a mutation"
    );
    let machine = app
        .machines
        .iter_mut()
        .find(|m| m.name == "menu-a")
        .unwrap();
    machine.pid = Some(12345);
    machine.port_mappings = Some(vec![
        smol_studio::model::MachinePort {
            host: 8080,
            guest: 3000,
            protocol: "tcp".into(),
        },
        smol_studio::model::MachinePort {
            host: 5353,
            guest: 53,
            protocol: "udp".into(),
        },
    ]);
    let app_action = Action {
        target: Target::MachineApp {
            subject: None,
            request: smol_studio::app_routes::Request::Local {
                runtime: runtime.clone(),
                name: "menu-a".into(),
                pid: Some(12345),
                guest: 3000,
            },
        },
        verb: Verb::OpenApp,
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !app.workload_menu().permits(&app_action) {
        app.cloud.logic(&ctx, false);
        assert!(
            Instant::now() < deadline,
            "initial account restore did not settle"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.workload_menu().permits(&app_action));
    assert_eq!(
        app.workload_menu()
            .virtual_machines
            .iter()
            .find(|e| e.title.starts_with("menu-a"))
            .unwrap()
            .children
            .len(),
        1
    );
    app.machines
        .iter_mut()
        .find(|m| m.name == "menu-a")
        .unwrap()
        .pid = Some(54321);
    assert!(
        !app.workload_menu_action(&ctx, app_action),
        "a queued app action must not follow a replacement process"
    );
    assert!(app.workspace == Workspace::ActivityMonitor);
    let request = smol_studio::app_routes::Request::Local {
        runtime: runtime.clone(),
        name: "menu-a".into(),
        pid: Some(54321),
        guest: 3000,
    };
    assert!(app.workload_menu_action(
        &ctx,
        Action {
            target: Target::MachineApp {
                subject: None,
                request
            },
            verb: Verb::OpenApp
        }
    ));
    // The owned CLI deliberately rejects the app's settings read. Surface that
    // failure at the selected machine instead of silently losing a hidden action.
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.workspace == Workspace::ActivityMonitor {
        app.cloud.logic(&ctx, false);
        app.receive_menu_app_failure(&ctx);
        assert!(
            Instant::now() < deadline,
            "failed menu app did not become visible"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.workspace == Workspace::Machines);
    assert_eq!(app.selected.as_deref(), Some("menu-a"));
    assert_eq!(app.tab, Tab::Overview);
    app.refresh_inventory();
    settle(&mut app);
    app.confirm_force_stop("menu-a".into(), Some(123));
    settle(&mut app);
    assert!(
        app.error
            .as_deref()
            .is_some_and(|e| e.contains("machine changed"))
    );
    fs::write(root.join("block-stop"), "").unwrap();
    assert!(app.workload_menu_action(&ctx, action(Verb::Stop)));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !root.join("stopping").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.workload_menu_action(&ctx, action(Verb::ForceStop)));
    let (name, pid) = app.force_stop.clone().unwrap();
    app.confirm_force_stop(name, pid);
    settle(&mut app);
    assert!(app.machines.iter().all(|m| m.state == "stopped"));
    assert_eq!(
        fs::read_to_string(root.join("actions")).unwrap(),
        "start\nstop\nkill\n"
    );
}
