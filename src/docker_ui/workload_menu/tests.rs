use super::*;
use smol_studio::docker_connection::{Connection, State};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::Command,
    time::{Duration, Instant},
};

#[test]
fn opening_refreshes_once_without_replacing_the_visible_inventory_or_retrying_in_the_background() {
    const CHILD: &str = "SMOL_STUDIO_MENU_REFRESH_TEST";
    let Some(root) = std::env::var_os(CHILD) else {
        let root = tempfile::tempdir().unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "docker_ui::workload_menu::tests::opening_refreshes_once_without_replacing_the_visible_inventory_or_retrying_in_the_background", "--nocapture"]);
        for (key, _) in std::env::vars_os() {
            let name = key.to_string_lossy();
            if name.starts_with("SMOL") || name.starts_with("DOCKER_") {
                command.env_remove(key);
            }
        }
        let mut paths = vec![root.path().to_path_buf()];
        paths.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        command
            .env(CHILD, root.path())
            .env("PATH", std::env::join_paths(paths).unwrap())
            .env("XDG_CONFIG_HOME", root.path().join("config"))
            .env("XDG_DATA_HOME", root.path().join("data"))
            .env("XDG_CACHE_HOME", root.path().join("cache"))
            .env("DOCKER_CONFIG", root.path().join("docker-config"))
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/nonexistent-studio-menu-refresh-bus",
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
    let docker = root.join("docker");
    crate::test_support::write_executable(&docker,r#"#!/bin/sh
set -eu
case "$1 $2 $3 $4" in
 '--context smol container ls')
    echo read >> "$SMOL_STUDIO_MENU_REFRESH_TEST/reads"
    if test -f "$SMOL_STUDIO_MENU_REFRESH_TEST/fail"; then echo 'owned inventory failure' >&2; exit 7; fi
    cat "$SMOL_STUDIO_MENU_REFRESH_TEST/inventory" ;;
 *) echo 'unexpected operation' >&2; exit 9 ;;
esac
"#).unwrap();
    fs::set_permissions(&docker, fs::Permissions::from_mode(0o700)).unwrap();
    let payload = |state: &str| {
        serde_json::json!({"id":"a".repeat(64),"name":"shop-web-1","image":"owned-fixture","state":state,"project":"shop","service":"web","one_off":"False"}).to_string()+"\n"
    };
    fs::write(root.join("inventory"), payload("running")).unwrap();
    let runtime = Runtime {
        executable: root.join("smol"),
        state_dir: Some(root.join("state")),
    };
    let ctx = egui::Context::default();
    let mut view = DockerView::new(&ctx);
    view.connection = Some(Connection {
        shared_vm: false,
        state: State::Ready,
        terminal_tools_installed: false,
        cli: docker.display().to_string(),
        endpoint: Some("unix:///owned-test/engine.sock".into()),
        engine: None,
        api: None,
        detail: None,
    });
    view.kind = Kind::Images;
    view.rows =
        vec![serde_json::json!({"ID":"selected-image","Repository":"keep-this-image-grid"})];
    view.storage_selected = Some("selected-image".into());
    view.valid = true;
    view.error = Some("An existing image operation needs attention".into());
    view.activity = "Existing image activity".into();
    let old_rows = view.rows.clone();
    fn settle(view: &mut DockerView, runtime: &Runtime) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while view.pending.is_some() || view.menu_refresh_requested {
            view.logic(runtime);
            assert!(Instant::now() < deadline, "menu read did not settle");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let reads = || {
        fs::read_to_string(root.join("reads"))
            .unwrap()
            .lines()
            .count()
    };
    view.refresh_workload_menu(&runtime);
    assert_eq!(
        view.workload_menu(&runtime, true)[0].title,
        "Updating containers…"
    );
    view.refresh_workload_menu(&runtime);
    settle(&mut view, &runtime);
    assert_eq!(
        reads(),
        1,
        "duplicate opens must coalesce with the pending read"
    );
    assert_eq!(view.kind, Kind::Images);
    assert_eq!(view.rows, old_rows);
    assert_eq!(view.storage_selected.as_deref(), Some("selected-image"));
    assert!(view.projects.is_empty());
    assert_eq!(
        view.error.as_deref(),
        Some("An existing image operation needs attention")
    );
    assert_eq!(view.activity, "Existing image activity");
    let entries = view.workload_menu(&runtime, true);
    assert_eq!(entries.len(), 1);
    assert!(entries[0].title.contains("shop"));
    assert_eq!(entries[0].children.len(), 1);
    assert!(
        entries[0].children[0]
            .choices
            .iter()
            .any(|c| c.action.verb == Verb::Stop && c.enabled)
    );
    fs::write(root.join("inventory"), payload("exited")).unwrap();
    view.refresh_workload_menu(&runtime);
    settle(&mut view, &runtime);
    let entries = view.workload_menu(&runtime, true);
    assert!(
        entries[0].children[0]
            .choices
            .iter()
            .any(|c| c.action.verb == Verb::Start && c.enabled)
    );
    assert!(
        !entries[0].children[0]
            .choices
            .iter()
            .any(|c| c.action.verb == Verb::Stop)
    );
    fs::write(root.join("fail"), "").unwrap();
    view.refresh_workload_menu(&runtime);
    view.refresh_workload_menu(&runtime);
    settle(&mut view, &runtime);
    assert!(view.menu_failed);
    assert!(!view.menu_valid);
    assert_eq!(
        view.error.as_deref(),
        Some("An existing image operation needs attention")
    );
    assert!(view.valid);
    let failed_reads = reads();
    for _ in 0..10 {
        view.logic(&runtime);
    }
    assert_eq!(
        reads(),
        failed_reads,
        "failure must wait for another explicit menu opening"
    );
    assert_eq!(view.rows, old_rows);
    assert_eq!(view.kind, Kind::Images);
    let mut other = runtime.clone();
    other.state_dir = Some(root.join("other"));
    assert!(view.workload_menu(&other, true).is_empty());
    fs::remove_file(root.join("fail")).unwrap();
    view.refresh_workload_menu(&runtime);
    settle(&mut view, &runtime);
    assert!(view.menu_valid);
    assert!(!view.menu_failed);
    assert_eq!(reads(), failed_reads + 1);

    assert!(!view.inventory_matches(&other));
    let endpoint = view.connection.as_mut().unwrap().endpoint.take();
    assert!(!view.inventory_matches(&runtime));
    view.connection.as_mut().unwrap().endpoint = endpoint;

    // The previous snapshot is visible before the worker delivers the updated list.
    fs::write(root.join("inventory"), "").unwrap();
    view.navigate(&runtime, Kind::Containers);
    assert!(matches!(view.pending, Some(Action::ContainerInventory)));
    assert_eq!(
        view.inventory_rows(Kind::Containers).unwrap()[0]["State"],
        "exited"
    );
    assert_eq!(view.projects[0].name, "shop");
    settle(&mut view, &runtime);
    assert!(view.inventory_rows(Kind::Containers).unwrap().is_empty());
    assert!(view.projects.is_empty());

    view.navigate(&runtime, Kind::Containers);
    assert!(matches!(view.pending, Some(Action::ContainerInventory)));
    assert!(view.inventory_rows(Kind::Containers).unwrap().is_empty());
    settle(&mut view, &runtime);
    assert_eq!(reads(), failed_reads + 3);
}

#[test]
fn app_actions_bind_the_current_generation_and_choose_the_container_address_first() {
    use crate::{desktop_menu::model::Snapshot, local_apps_ui::Link};
    let runtime = Runtime {
        executable: "/fixture/smol".into(),
        state_dir: None,
    };
    let id = "a".repeat(64);
    let link = |url: &str, generation: &str| Link {
        container: id.clone(),
        started_at: generation.into(),
        url: url.into(),
    };
    let links = vec![
        link("https://aaa.project.smol.localhost/", "first"),
        link("https://web.smol.localhost/", "first"),
        Link {
            container: "b".repeat(64),
            ..link("https://other.smol.localhost/", "first")
        },
    ];
    let snapshot = |links: &[Link], enabled| {
        let mut entry = Entry::new("web", "Container", "running");
        add_app_links(&mut entry, &runtime, &id, "web", links, enabled);
        Snapshot {
            containers: vec![entry],
            virtual_machines: vec![],
            contexts: Default::default(),
        }
    };
    let first = snapshot(&links, true);
    let open = first.containers[0].choices[0].action.clone();
    assert_eq!(open.verb, Verb::OpenApp);
    assert!(matches!(&open.target,Target::App {url,..} if url=="https://web.smol.localhost/"));
    assert!(first.permits(&open));
    assert!(!open.verb.opens_studio());
    assert!(!first.containers[0].choices[1].action.verb.opens_studio());
    assert_eq!(first.containers[0].children.len(), 1);
    assert_eq!(
        first.containers[0].children[0].title,
        "https://aaa.project.smol.localhost/"
    );
    assert!(!snapshot(&links, false).permits(&open));
    assert!(!snapshot(&[], true).permits(&open));
    assert!(!snapshot(&[link("https://web.smol.localhost/", "second")], true).permits(&open));
    let mut wrong_runtime = open.clone();
    if let Target::App { runtime, .. } = &mut wrong_runtime.target {
        runtime.state_dir = Some("/different".into());
    }
    assert!(!first.permits(&wrong_runtime));
}
