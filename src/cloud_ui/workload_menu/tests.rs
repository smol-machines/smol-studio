use super::*;
use crate::desktop_menu::model::Snapshot as MenuSnapshot;
use std::process::Command;

#[test]
fn cloud_app_menu_requires_current_account_permissions_and_ready_machine() {
    const CHILD: &str = "SMOL_STUDIO_CLOUD_MENU_TEST";
    let Some(root) = std::env::var_os(CHILD) else {
        let root = tempfile::tempdir().unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "cloud_ui::workload_menu::tests::cloud_app_menu_requires_current_account_permissions_and_ready_machine", "--nocapture"]);
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("SMOL") {
                command.env_remove(key);
            }
        }
        let output = command
            .env(CHILD, root.path())
            .env("XDG_CONFIG_HOME", root.path().join("config"))
            .env("XDG_DATA_HOME", root.path().join("data"))
            .env("XDG_CACHE_HOME", root.path().join("cache"))
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/nonexistent-studio-cloud-menu-bus",
            )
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
    let mut view = CloudView::new(
        &egui::Context::default(),
        smol_studio::runtime::Runtime {
            executable: std::path::PathBuf::from(root).join("unused-cli"),
            state_dir: None,
        },
    );
    view.snapshot.identity = Some(serde_json::from_value(serde_json::json!({"subject":"account-a","tenantId":"team-a","tenantStatus":"active","scopes":["machine:read","machine:exec"]})).unwrap());
    view.tenant = Some("team-a".into());
    view.valid = true;
    view.snapshot.endpoint = "https://original.invalid".into();
    assert!(view.transfer_account_matches("https://original.invalid", "team-a"));
    assert!(!view.transfer_account_matches("https://another.invalid", "team-a"));
    assert!(!view.transfer_account_matches("https://original.invalid", "team-b"));
    view.valid = false;
    assert!(!view.transfer_account_matches("https://original.invalid", "team-a"));
    view.valid = true;
    view.snapshot.machines = vec![serde_json::from_value(serde_json::json!({"id":"machine-a","state":"started","ready":true,"ports":[{"port":3000}]})).unwrap()];
    let menu = |view: &CloudView| MenuSnapshot {
        virtual_machines: view.workload_menu(true),
        containers: vec![],
    };
    let snapshot = menu(&view);
    let action = snapshot.virtual_machines[0].children[0].choices[0]
        .action
        .clone();
    assert!(snapshot.permits(&action));
    assert!(
        matches!(&action.target,Target::MachineApp {subject:Some(subject),request:smol_studio::app_routes::Request::Cloud {tenant:Some(tenant),id,guest:3000}} if subject=="account-a" && tenant=="team-a" && id=="machine-a")
    );
    view.pending = true;
    assert!(!menu(&view).permits(&action));
    view.pending = false;
    view.account_open = true;
    assert!(!menu(&view).permits(&action));
    view.account_open = false;
    view.snapshot.machines[0].ready = Some(false);
    assert!(!menu(&view).permits(&action));
    view.snapshot.machines[0].ready = Some(true);
    view.snapshot.identity.as_mut().unwrap().scopes = vec!["machine:read".into()];
    assert!(!view.transfer_account_matches("https://original.invalid", "team-a"));
    assert!(!menu(&view).permits(&action));
    view.snapshot
        .identity
        .as_mut()
        .unwrap()
        .scopes
        .push("machine:exec".into());
    assert!(menu(&view).permits(&action));
    view.snapshot.identity.as_mut().unwrap().subject = "account-b".into();
    assert!(!menu(&view).permits(&action));
    view.snapshot.identity.as_mut().unwrap().subject = "account-a".into();
    view.tenant = Some("team-b".into());
    assert!(!view.transfer_account_matches("https://original.invalid", "team-a"));
    assert!(!menu(&view).permits(&action));
    view.snapshot.identity = None;
    assert!(view.workload_menu(true).is_empty());
}
