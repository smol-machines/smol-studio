use super::*;
use eframe::App;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command, time::Duration};

fn tick(
    ctx: &egui::Context,
    app: &mut Studio,
    frame: &mut eframe::Frame,
    hidden: bool,
    focused: bool,
) {
    let mut raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1180.0, 760.0),
        )),
        ..Default::default()
    };
    let viewport = raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
    viewport.minimized = Some(false);
    viewport.occluded = Some(hidden);
    viewport.focused = Some(focused);
    if hidden {
        let _ = ctx.run_logic(&raw, |ctx| app.logic(ctx, frame));
    } else {
        let mut output = ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx(), frame);
            app.ui(ui, frame);
        });
        output.textures_delta.clear();
    }
}

fn until(phase: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {phase}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn pid(root: &Path, name: &str) -> Option<i32> {
    fs::read_to_string(root.join(name))
        .ok()?
        .trim()
        .parse()
        .ok()
}

fn alive(pid: i32) -> bool {
    assert!(pid > 0);
    // Read-only existence check for a fixture process, never a signal.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[test]
fn occlusion_reaps_log_reader_and_preserves_running_command() {
    const CHILD: &str = "SMOL_STUDIO_VISIBILITY_TEST_ROOT";
    let Some(root) = std::env::var_os(CHILD) else {
        // Isolate the actual UI's preferences, cloud restore and desktop portal
        // from the developer's session without changing process-global env.
        let root = tempfile::tempdir().unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args([
            "--exact",
            "ui::visibility_tests::occlusion_reaps_log_reader_and_preserves_running_command",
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
                "unix:path=/nonexistent-studio-test-bus",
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
    crate::test_support::write_executable(
        &cli,
        r#"#!/bin/sh
case "$*" in
  'machine ls --local --json')
    printf '%s\n' '[{"name":"visibility-fixture","state":"running","cpus":1,"memory_mib":512}]' ;;
  '_engine machine logs '* )
    printf '%s\n' "$$" > "$SMOLVM_DATA_DIR/reader.pid"
    n=0
    while test "$n" -lt 500; do
      n=$((n+1)); printf 'fixture log\n'; sleep 0.02
    done ;;
  '_engine machine exec '* )
    printf '%s\n' "$$" > "$SMOLVM_DATA_DIR/command.pid"
    n=0
    while test ! -e "$SMOLVM_DATA_DIR/finish"; do
      n=$((n+1)); test "$n" -lt 500 || exit 9
      sleep 0.02
    done
    printf 'command completed while hidden\n' ;;
  *) exit 2 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let runtime = Runtime {
        executable: cli,
        state_dir: Some(root.clone()),
    };
    let ctx = egui::Context::default();
    let mut frame = eframe::Frame::_new_kittest();
    let mut app = Studio::new(&eframe::CreationContext::_new_kittest(ctx.clone()), runtime);
    app.workspace = Workspace::Machines;
    until("initial inventory", || {
        tick(&ctx, &mut app, &mut frame, false, false);
        app.inventory_valid
    });
    app.tab = Tab::Logs;
    until("visible log reader", || {
        tick(&ctx, &mut app, &mut frame, false, false);
        pid(&root, "reader.pid").is_some()
    });
    let first = pid(&root, "reader.pid").unwrap();
    assert!(alive(first));
    until("hidden log reader shutdown", || {
        tick(&ctx, &mut app, &mut frame, true, false);
        !alive(first)
    });
    for _ in 0..10 {
        tick(&ctx, &mut app, &mut frame, true, false);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        pid(&root, "reader.pid"),
        Some(first),
        "hidden reader restarted"
    );
    until("log reader reconnection", || {
        tick(&ctx, &mut app, &mut frame, false, false);
        pid(&root, "reader.pid").is_some_and(|next| next != first)
    });
    let second = pid(&root, "reader.pid").unwrap();
    assert!(alive(second), "showing logs must reconnect");
    app.tab = Tab::Console;
    app.submit(Operation::ConsoleExec {
        name: "visibility-fixture".into(),
        command: "fixture command".into(),
    });
    until("command start", || {
        tick(&ctx, &mut app, &mut frame, false, false);
        pid(&root, "command.pid").is_some()
    });
    let command = pid(&root, "command.pid").unwrap();
    tick(&ctx, &mut app, &mut frame, true, false);
    assert!(alive(command), "hiding must preserve a submitted command");
    fs::write(root.join("finish"), "complete").unwrap();
    until("hidden command completion", || {
        tick(&ctx, &mut app, &mut frame, true, false);
        app.pending.is_none()
    });
    assert!(
        app.output
            .as_ref()
            .is_some_and(|(_, text)| text.contains("command completed while hidden")
                && text.contains("Exit status: 0"))
    );
    use smol_studio::resource_monitor::Sampling;
    app.workspace = Workspace::ActivityMonitor;
    tick(&ctx, &mut app, &mut frame, false, true);
    assert_eq!(app.activity_monitor.sampling, Sampling::Visible);
    tick(&ctx, &mut app, &mut frame, false, false);
    assert_eq!(app.activity_monitor.sampling, Sampling::Paused);
    assert!(app.activity_monitor.repaint_after(Instant::now()).is_none());
    tick(&ctx, &mut app, &mut frame, true, true);
    assert_eq!(app.activity_monitor.sampling, Sampling::Background);
    app.activity_monitor.update_unfocused = true;
    tick(&ctx, &mut app, &mut frame, false, false);
    assert_eq!(app.activity_monitor.sampling, Sampling::Visible);
    tick(&ctx, &mut app, &mut frame, true, false);
    assert_eq!(app.activity_monitor.sampling, Sampling::Background);
    let samples = app.activity_monitor.history.len();
    until("fresh sample after refocusing", || {
        tick(&ctx, &mut app, &mut frame, false, true);
        app.activity_monitor.history.len() > samples
    });
    drop(app);
    until("fixture process cleanup", || {
        !alive(second) && !alive(command)
    });
}
