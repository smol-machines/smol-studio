use super::*;

#[test]
fn builder_header_keeps_actions_visible_and_aligned() {
    for width in [420.0, 640.0, 1200.0] {
        let ctx = egui::Context::default();
        design::theme(&ctx);
        let mut view = DockerView::new(&ctx);
        view.valid = true;
        let name = "buildx_buildkit_default";
        view.details = Some(
            smol_studio::container_details::ContainerDetails::parse(
                &serde_json::to_vec(&serde_json::json!({"Id":"a".repeat(64),"Name":name,
                "Config":{"Image":"moby/buildkit:buildx-stable-1"},"State":{"Status":"running"}}))
                .unwrap(),
            )
            .unwrap(),
        );
        let runtime = Runtime {
            executable: "unused".into(),
            state_dir: None,
        };
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 700.0));
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                view.inspector(ui, &runtime, &eframe::Frame::_new_kittest());
            },
        );
        output.textures_delta.clear();
        let rect = |label: &str| {
            output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                        assert!(
                            screen.contains_rect(rect) && s.clip_rect.contains_rect(rect),
                            "{label} clipped at {width}"
                        );
                        Some(rect)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{label} missing at {width}"))
        };
        let buttons = ["Open terminal", "Stop", "Force stop", "More"].map(rect);
        for pair in buttons.windows(2) {
            assert!(pair[0].right() < pair[1].left());
            assert!((pair[0].center().y - pair[1].center().y).abs() < 2.0);
        }
        assert!(width - buttons[3].right() < 28.0);
        if width >= 640.0 {
            assert!(rect(name).right() < buttons[0].left());
        } else {
            assert!(rect(name).bottom() < buttons[0].top());
        }
    }
}

#[test]
fn engine_startup_and_connection_checks_show_distinct_status() {
    let ctx = egui::Context::default();
    design::theme(&ctx);
    let mut view = DockerView::new(&ctx);
    let runtime = Runtime {
        executable: "unused".into(),
        state_dir: None,
    };
    for (action, label) in [
        (Action::Prepare, "Starting container engine…"),
        (Action::Status, "Checking engine connection…"),
    ] {
        view.pending = Some(action);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            view.connection_content(ui, &runtime)
        });
        output.textures_delta.clear();
        assert!(
            output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text() == label)
            }),
            "missing {label}"
        );
    }
}

#[test]
fn export_dialog_labels_the_selected_image() {
    let ctx = egui::Context::default();
    design::theme(&ctx);
    let mut view = DockerView::new(&ctx);
    view.archive_image = Some(image_archive::Form::export(
        "sha256:1234".into(),
        "alpine:3.20".into(),
    ));
    let runtime = Runtime {
        executable: "unused".into(),
        state_dir: None,
    };
    let frame = eframe::Frame::_new_kittest();
    let mut texts = Vec::new();
    // A new window lays itself out invisibly first; the second pass paints.
    for _ in 0..2 {
        let mut output = ctx.run_ui(Default::default(), |ui| {
            view.image_archive_dialog(ui.ctx(), &runtime, &frame)
        });
        output.textures_delta.clear();
        texts = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
    }
    assert!(texts.iter().any(|t| t == "SELECTED IMAGE"), "{texts:?}");
}

#[cfg(unix)]
#[test]
fn navigation_during_engine_start_waits_for_the_selected_inventory() {
    let mut view = DockerView::new(&egui::Context::default());
    let runtime = Runtime {
        executable: "unused".into(),
        state_dir: None,
    };
    view.pending = Some(Action::Prepare);
    view.navigate(&runtime, Kind::Images);
    assert_eq!(view.destination(), Kind::Images);
    assert!(view.refresh_after_check);
    assert!(matches!(view.pending, Some(Action::Prepare)));

    view.pending = Some(Action::ContainerInventory);
    view.navigate(&runtime, Kind::Volumes);
    assert_eq!(view.destination(), Kind::Images);
}

#[test]
fn reloading_a_list_keeps_the_header_subtitle_it_last_loaded_with() {
    let mut view = DockerView::new(&egui::Context::default());
    view.connection = Some(smol_studio::docker_connection::Connection {
        shared_vm: false,
        state: smol_studio::docker_connection::State::Ready,
        terminal_tools_installed: false,
        cli: String::new(),
        endpoint: None,
        engine: None,
        api: None,
        detail: None,
    });
    view.kind = Kind::Images;
    view.pending = Some(Action::List(Kind::Images));
    assert_eq!(view.header_subtitle(), "This computer");
    view.kind = Kind::Volumes;
    view.valid = true;
    view.rows = vec![serde_json::json!({}), serde_json::json!({})];
    view.pending = None;
    assert_eq!(view.header_subtitle(), "2 volumes");
    view.valid = false;
    view.rows.clear();
    view.pending = Some(Action::List(Kind::Volumes));
    view.pending_since = std::time::Instant::now();
    view.activity = "Connected to Smol".into();
    assert_eq!(view.header_subtitle(), "2 volumes");
    assert_eq!(view.status(), "Connected to Smol");
}

#[cfg(unix)]
#[test]
fn a_failed_container_action_stays_visible_through_later_refreshes() {
    const CHILD: &str = "SMOL_STUDIO_ACTION_ERROR_TEST";
    let Some(root) = std::env::var_os(CHILD) else {
        let root = tempfile::tempdir().unwrap();
        let mut paths = vec![root.path().to_path_buf()];
        paths.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "docker_ui::container_layout_tests::a_failed_container_action_stays_visible_through_later_refreshes",
            ])
            .env(CHILD, root.path())
            .env("PATH", std::env::join_paths(paths).unwrap())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let root = std::path::PathBuf::from(root);
    let docker = root.join("docker");
    crate::test_support::write_executable(
        &docker,
        r#"#!/bin/sh
case "$1 $2 $3 $4" in
 '--context smol container ls') ;;
 '--context smol container start') echo 'port is already allocated' >&2; exit 1 ;;
 *) echo 'unexpected operation' >&2; exit 9 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&docker, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let runtime = Runtime {
        executable: root.join("smol"),
        state_dir: Some(root.clone()),
    };
    let ctx = egui::Context::default();
    let mut view = DockerView::new(&ctx);
    view.connection = Some(smol_studio::docker_connection::Connection {
        shared_vm: false,
        state: smol_studio::docker_connection::State::Ready,
        terminal_tools_installed: false,
        cli: docker.display().to_string(),
        endpoint: None,
        engine: None,
        api: None,
        detail: None,
    });
    view.opened = true;
    let frame = eframe::Frame::_new_kittest();
    let notices = |view: &mut DockerView| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        view.logic(&runtime);
        while view.pending.is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "request did not settle"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
            view.logic(&runtime);
        }
        let mut count = 0;
        for _ in 0..2 {
            let mut output = ctx.run_ui(Default::default(), |ui| view.ui(ui, &runtime, &frame));
            output.textures_delta.clear();
            count = output.shapes.iter().filter(|shape| {
                matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text() == "The container engine couldn’t complete this request.")
            }).count();
        }
        count
    };
    // The failed start's own refresh, then one an engine event requests.
    view.submit(&runtime, Action::Start("a".repeat(64)));
    assert_eq!(notices(&mut view), 1, "{}", view.status());
    view.refresh(&runtime);
    assert_eq!(notices(&mut view), 1);
    // An inventory warning shows beside it, not instead of it.
    std::fs::write(root.join("studio-compose-projects.json"), "not json").unwrap();
    view.refresh(&runtime);
    assert_eq!(notices(&mut view), 2, "{:?}", view.error);
}
