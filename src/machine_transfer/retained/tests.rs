use super::*;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

#[test]
fn retained_local_source_requires_recovery_but_replacements_and_other_roots_do_not() {
    let root = tempfile::tempdir().unwrap();
    let executable = root.path().join("smol");
    crate::test_support::write_executable(&executable, "#!/bin/sh\nbase=$(dirname \"$0\")\nprintf '%s\\n' \"$*\" >> \"$base/commands\"\ncat \"$base/status.json\"\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let state = root.path().join("state");
    fs::create_dir(&state).unwrap();
    let runtime = Runtime {
        executable,
        state_dir: Some(state.clone()),
    };
    let mut record: Record = serde_json::from_value(json!({
        "plan": {"runtime":runtime,"source":{"name":"dev","created_at":42,"pid":17,"state":"running","cpus":1,"memory_mib":512,"branchable":false,"mounts":0,"image":null},
        "account":"team","account_label":"Team","endpoint":"https://example.invalid","cloud_name":"dev","outbound":false},
        "stage":"Running in cloud","checkpoint_file":null,"checkpoint_id":"ckpt-owned","machine_id":"mach-owned","complete":true,"error":null
    })).unwrap();
    let transfers = root.path().join("transfers");
    let journal = Journal::create_in(transfers.clone(), &mut record).unwrap();
    let status = root.path().join("status.json");
    fs::write(
        &status,
        json!({"name":"dev","created_at":42,"state":"paused"}).to_string(),
    )
    .unwrap();
    let cancel = AtomicBool::new(false);
    let check = |runtime: &Runtime, name| check_local_start_in(&transfers, runtime, name, &cancel);
    assert!(check(&runtime, "dev").unwrap_err().contains(&record.id));
    assert!(check(&runtime, "other").is_ok());
    let unrelated = Runtime {
        state_dir: Some(root.path().join("other")),
        ..runtime.clone()
    };
    assert!(check(&unrelated, "dev").is_ok());
    let alias = root.path().join("alias");
    std::os::unix::fs::symlink(&state, &alias).unwrap();
    assert!(
        check(
            &Runtime {
                state_dir: Some(alias),
                ..runtime.clone()
            },
            "dev"
        )
        .unwrap_err()
        .contains(&record.id)
    );

    fs::write(&status, json!({"name":"dev","created_at":43}).to_string()).unwrap();
    assert!(
        check(&runtime, "dev").is_ok(),
        "recreated machine inherited old handoff"
    );
    fs::write(&status, json!({"name":"dev","created_at":42}).to_string()).unwrap();
    record.complete = false;
    record.machine_id = None;
    record.stage = "Uploading saved execution".into();
    journal.save(&record).unwrap();
    assert!(
        check(&runtime, "dev")
            .unwrap_err()
            .contains("Keep running locally")
    );
    record.kept_local = true;
    journal.save(&record).unwrap();
    assert!(check(&runtime, "dev").is_ok());
    record.kept_local = false;
    record.checkpoint_id = None;
    for stage in ["Pausing local execution", "Allocating cloud checkpoint"] {
        record.stage = stage.into();
        journal.save(&record).unwrap();
        assert!(
            check(&runtime, "dev").is_ok(),
            "failed pre-upload move blocked ordinary local use"
        );
    }
    assert!(
        fs::read_to_string(root.path().join("commands"))
            .unwrap()
            .lines()
            .all(|line| line == "machine status --local --name dev --json")
    );
}

#[test]
fn unreadable_handoff_does_not_authorize_start_and_empty_history_needs_no_cli() {
    let root = tempfile::tempdir().unwrap();
    let runtime = Runtime {
        executable: "must-not-run".into(),
        state_dir: None,
    };
    let cancel = AtomicBool::new(false);
    let transfers = root.path().join("transfers");
    assert!(check_local_start_in(&transfers, &runtime, "dev", &cancel).is_ok());
    fs::create_dir_all(transfers.join("move-broken")).unwrap();
    fs::write(transfers.join("move-broken/record.json"), b"truncated").unwrap();
    assert!(
        check_local_start_in(&transfers, &runtime, "dev", &cancel)
            .unwrap_err()
            .contains("move-broken")
    );
}
