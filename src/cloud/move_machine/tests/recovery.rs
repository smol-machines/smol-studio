use super::*;
use transfer::Continuation;

fn owned(root: &Path, url: &str, stage: &str, machine: bool) -> (Backend, Record) {
    let plan = fixture(root, url);
    fs::copy(root.join("paused.json"), root.join("status.json")).unwrap();
    let mut record = Record::new(plan);
    record.boot_id = Some(BOOT.into());
    record.stage = stage.into();
    record.checkpoint_file = Some(root.join("saved.checkpoint"));
    record.checkpoint_id = Some("ckpt-owned".into());
    record.machine_id = machine.then(|| "mach-owned".into());
    record.error = Some("Original request interrupted".into());
    let mut b = backend(url);
    b.transfer_root = root.join("journal");
    Journal::create_in(b.transfer_root.clone(), &mut record).unwrap();
    (b, record)
}
fn tracked(b: &Backend, record: &Record) -> Record {
    let (journal, mut record) = Journal::load(b.transfer_root.clone(), &record.id).unwrap();
    record.restore_request_id = Some("restore-owned".into());
    journal.save(&record).unwrap();
    record
}
pub(super) fn receipt(pending: Option<&str>) -> String {
    json!({"checkpointId":"ckpt-owned","requestId":"restore-owned","machineId":"mach-owned","pendingCheckpointId":pending}).to_string()
}
fn machine(state: &str) -> String {
    json!({"id":"mach-owned","name":"cloud-dev","idleAction":"pause","state":state,"ready":state=="started"}).to_string()
}
fn inspected(event: Event) -> transfer::Recovery {
    match event {
        Event::MoveInspected(r) => *r,
        _ => panic!("inspection result missing"),
    }
}

#[test]
fn local_only_status_is_fresh_read_only_and_available_without_cloud_sign_in() {
    for kept_local in [false, true] {
        for state in ["running", "paused", "stopped", "replaced"] {
            let root = tempfile::tempdir().unwrap();
            let plan = fixture(root.path(), "http://127.0.0.1:9");
            let mut record = Record::new(plan);
            record.stage = if kept_local {
                "Resuming locally"
            } else {
                "Pausing local execution"
            }
            .into();
            record.kept_local = kept_local;
            record.error = Some("Original pause or resume failed".into());
            let mut b = backend("http://127.0.0.1:9");
            b.session = None;
            b.cli = None;
            b.transfer_root = root.path().join("journal");
            Journal::create_in(b.transfer_root.clone(), &mut record).unwrap();
            let before = serde_json::to_value(journal(&b.transfer_root)).unwrap();
            let mut status: Value =
                serde_json::from_slice(&fs::read(root.path().join("status.json")).unwrap())
                    .unwrap();
            match state {
                "paused" => {
                    status =
                        serde_json::from_slice(&fs::read(root.path().join("paused.json")).unwrap())
                            .unwrap();
                }
                "stopped" => {
                    status["state"] = json!("stopped");
                    status["running"] = json!(false);
                    status["pid"] = Value::Null;
                }
                "replaced" => {
                    status["created_at"] = json!(99);
                }
                _ => {}
            }
            fs::write(root.path().join("status.json"), status.to_string()).unwrap();
            fs::write(root.path().join("commands"), b"").unwrap();
            let recovery = inspected(b.inspect_move(&record.id).unwrap());
            assert_eq!(
                recovery.local,
                match state {
                    "running" => "Running locally",
                    "paused" => "Paused locally",
                    _ => "Needs inspection",
                }
            );
            assert_eq!(recovery.cloud, "Restore was not attempted");
            assert!(recovery.continuation.is_none());
            assert_eq!(
                fs::read_to_string(root.path().join("commands")).unwrap(),
                "status\n"
            );
            assert_eq!(
                serde_json::to_value(journal(&b.transfer_root)).unwrap(),
                before
            );
            assert_eq!(recovery.record.error, record.error);
        }
    }
}

#[test]
fn cloud_owned_or_ambiguous_steps_do_not_use_local_only_inspection() {
    for case in [
        "allocated",
        "restoring",
        "restore-id",
        "machine-id",
        "complete",
        "unknown",
    ] {
        let root = tempfile::tempdir().unwrap();
        let plan = fixture(root.path(), "http://127.0.0.1:9");
        let mut record = Record::new(plan);
        record.stage = "Pausing local execution".into();
        match case {
            "allocated" => record.checkpoint_id = Some("ckpt-owned".into()),
            "restoring" => record.stage = "Restoring in cloud".into(),
            "restore-id" => record.restore_request_id = Some("restore-owned".into()),
            "machine-id" => record.machine_id = Some("machine-owned".into()),
            "complete" => record.complete = true,
            "unknown" => record.stage = "A future stage".into(),
            _ => unreachable!(),
        }
        assert!(!record.can_inspect_locally(), "{case}");
        let mut b = backend("http://127.0.0.1:9");
        b.session = None;
        b.cli = None;
        b.transfer_root = root.path().join("journal");
        Journal::create_in(b.transfer_root.clone(), &mut record).unwrap();
        fs::write(root.path().join("commands"), b"").unwrap();
        assert!(
            b.inspect_move(&record.id)
                .err()
                .unwrap()
                .contains("Sign in")
        );
        assert!(fs::read(root.path().join("commands")).unwrap().is_empty());
        if matches!(case, "restore-id" | "machine-id" | "complete") {
            record.kept_local = true;
            Journal::load(b.transfer_root.clone(), &record.id)
                .unwrap()
                .0
                .save(&record)
                .unwrap();
            assert!(
                b.continue_move(&record.id, &mut |_| {})
                    .err()
                    .unwrap()
                    .contains("cannot continue automatically")
            );
            assert!(fs::read(root.path().join("commands")).unwrap().is_empty());
        }
    }
}

#[test]
fn interrupted_start_uses_the_owned_machine_and_saves_completion() {
    for state in ["stopped", "error"] {
        let root = tempfile::tempdir().unwrap();
        let (url, requests, join) = server(vec![
            (200, identity("t-team")),
            (200, receipt(Some("ckpt-owned"))),
            (200, machine(state)),
            (200, checkpoint().to_string()),
            (200, machine("started")),
            (200, machine("started")),
            (200, execution()),
        ]);
        let (mut b, saved) = owned(root.path(), &url, "Starting cloud machine", true);
        let saved = tracked(&b, &saved);
        let record = finished(b.continue_move(&saved.id, &mut |_| {}).unwrap());
        assert!(record.complete);
        assert!(record.error.is_none());
        assert_eq!(record.machine_id, saved.machine_id);
        assert!(journal(&b.transfer_root).complete);
        join.join().unwrap();
        let rows: Vec<_> = requests.try_iter().collect();
        requests_scoped(&rows);
        assert_eq!(rows.iter().filter(|r| r.starts_with("POST ")).count(), 1);
        assert!(
            rows[4].starts_with("POST /v1/checkpoints/ckpt-owned/restores/restore-owned/start ")
        );
    }
}

#[test]
fn lost_start_reply_observes_readiness_without_repeating_start() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (200, receipt(None)),
        (200, machine("started")),
        (200, checkpoint().to_string()),
        (200, machine("started")),
        (200, execution()),
    ]);
    let (mut b, record) = owned(root.path(), &url, "Starting cloud machine", true);
    let record = tracked(&b, &record);
    assert!(finished(b.continue_move(&record.id, &mut |_| {}).unwrap()).complete);
    join.join().unwrap();
    let rows: Vec<_> = requests.try_iter().collect();
    assert_eq!(rows.len(), 6);
    assert!(rows.iter().all(|r| r.starts_with("GET ")));
    requests_scoped(&rows);
}

#[test]
fn ambiguous_restore_does_not_create_or_adopt_a_machine_by_name() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (200, checkpoint().to_string()),
    ]);
    let (mut b, record) = owned(root.path(), &url, "Restoring in cloud", false);
    let recovery = inspected(b.continue_move(&record.id, &mut |_| {}).unwrap());
    assert!(recovery.continuation.is_none());
    assert!(recovery.detail.contains("reply was lost"));
    assert!(journal(&b.transfer_root).machine_id.is_none());
    join.join().unwrap();
    let rows: Vec<_> = requests.try_iter().collect();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.starts_with("GET ")));
}

#[test]
fn lost_restore_reply_recovers_the_committed_identity_before_starting() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (200, receipt(Some("ckpt-owned"))),
        (200, machine("stopped")),
        (200, checkpoint().to_string()),
        (200, machine("started")),
        (200, machine("started")),
        (200, execution()),
    ]);
    let (mut b, record) = owned(root.path(), &url, "Restoring in cloud", false);
    let record = tracked(&b, &record);
    let saved = b.transfer_root.clone();
    let result = finished(
        b.continue_move(&record.id, &mut |stage| {
            if stage == "Starting cloud machine" {
                assert_eq!(journal(&saved).machine_id.as_deref(), Some("mach-owned"));
            }
        })
        .unwrap(),
    );
    assert!(result.complete);
    assert!(result.error.is_none());
    assert_eq!(
        journal(&b.transfer_root).machine_id.as_deref(),
        Some("mach-owned")
    );
    join.join().unwrap();
    let rows: Vec<_> = requests.try_iter().collect();
    requests_scoped(&rows);
    assert!(rows[1].starts_with("GET /v1/checkpoints/ckpt-owned/restores/restore-owned "));
    let mutations: Vec<_> = rows.iter().filter(|r| !r.starts_with("GET ")).collect();
    assert_eq!(mutations.len(), 1);
    assert!(
        mutations[0].starts_with("POST /v1/checkpoints/ckpt-owned/restores/restore-owned/start ")
    );
}

#[test]
fn recovered_running_machine_is_observed_without_a_second_start() {
    for state in ["started", "starting", "creating"] {
        let root = tempfile::tempdir().unwrap();
        let (url, requests, join) = server(vec![
            (200, identity("t-team")),
            (200, receipt(None)),
            (200, machine(state)),
            (200, checkpoint().to_string()),
            (200, machine("started")),
            (200, execution()),
        ]);
        let (mut b, record) = owned(root.path(), &url, "Restoring in cloud", false);
        let record = tracked(&b, &record);
        assert!(finished(b.continue_move(&record.id, &mut |_| {}).unwrap()).complete);
        join.join().unwrap();
        assert!(requests.try_iter().all(|r| r.starts_with("GET ")));
    }
}

#[test]
fn inspecting_a_missing_receipt_repeats_no_restore() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (404, "{}".into()),
        (200, checkpoint().to_string()),
        (200, identity("t-team")),
        (200, receipt(Some("ckpt-owned"))),
        (200, machine("stopped")),
        (200, checkpoint().to_string()),
    ]);
    let (mut b, record) = owned(root.path(), &url, "Restoring in cloud", false);
    let record = tracked(&b, &record);
    let pending = inspected(b.inspect_move(&record.id).unwrap());
    assert_eq!(pending.continuation, Some(Continuation::Restore));
    assert!(journal(&b.transfer_root).machine_id.is_none());
    let settled = inspected(b.inspect_move(&record.id).unwrap());
    assert_eq!(settled.continuation, Some(Continuation::Start));
    assert_eq!(
        journal(&b.transfer_root).machine_id.as_deref(),
        Some("mach-owned")
    );
    join.join().unwrap();
    assert!(requests.try_iter().all(|r| r.starts_with("GET ")));
    assert!(
        !fs::read_to_string(root.path().join("commands"))
            .unwrap()
            .contains("resume")
    );
}

#[test]
fn consumed_checkpoint_and_legacy_stopped_machine_cannot_be_cold_booted_by_recovery() {
    for tracked_restore in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let mut responses = vec![(200, identity("t-team"))];
        if tracked_restore {
            responses.push((200, receipt(None)));
        }
        responses.extend([(200, machine("stopped")), (200, checkpoint().to_string())]);
        let (url, requests, join) = server(responses);
        let (mut b, mut record) = owned(root.path(), &url, "Starting cloud machine", true);
        if tracked_restore {
            record = tracked(&b, &record);
        }
        let recovery = inspected(b.continue_move(&record.id, &mut |_| {}).unwrap());
        assert!(recovery.continuation.is_none());
        assert!(recovery.detail.contains("fresh machine"));
        assert!(!journal(&b.transfer_root).complete);
        join.join().unwrap();
        assert!(requests.try_iter().all(|r| r.starts_with("GET ")));
    }
}

#[test]
fn a_receipt_cannot_replace_a_previously_recorded_machine() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (
            200,
            receipt(Some("ckpt-owned")).replace("mach-owned", "mach-other"),
        ),
    ]);
    let (mut b, record) = owned(root.path(), &url, "Starting cloud machine", true);
    let record = tracked(&b, &record);
    assert!(
        b.continue_move(&record.id, &mut |_| {})
            .err()
            .unwrap()
            .contains("different cloud machine")
    );
    assert_eq!(
        journal(&b.transfer_root).machine_id.as_deref(),
        Some("mach-owned")
    );
    join.join().unwrap();
    assert!(requests.try_iter().all(|r| r.starts_with("GET ")));
}

#[test]
fn guarded_start_refusal_or_wrong_identity_never_falls_back_or_releases_the_source() {
    for status in [200, 404, 409, 503] {
        let root = tempfile::tempdir().unwrap();
        let (url, requests, join) = server(vec![
            (200, identity("t-team")),
            (200, receipt(Some("ckpt-owned"))),
            (200, machine("stopped")),
            (200, checkpoint().to_string()),
            (
                status,
                machine("started").replace("mach-owned", "mach-other"),
            ),
        ]);
        let (mut b, record) = owned(root.path(), &url, "Starting cloud machine", true);
        let record = tracked(&b, &record);
        let result = finished(b.continue_move(&record.id, &mut |_| {}).unwrap());
        assert!(!result.complete);
        assert!(result.error.is_some());
        assert_eq!(
            journal(&b.transfer_root).machine_id.as_deref(),
            Some("mach-owned")
        );
        transfer::ensure_paused(&record.plan, record.checkpoint_file.as_deref().unwrap()).unwrap();
        join.join().unwrap();
        let rows: Vec<_> = requests.try_iter().collect();
        assert_eq!(rows.len(), 5);
        assert!(
            rows[4].starts_with("POST /v1/checkpoints/ckpt-owned/restores/restore-owned/start ")
        );
        assert!(!rows.iter().any(|r| r.starts_with("POST /v1/machines/")));
        assert!(
            !fs::read_to_string(root.path().join("commands"))
                .unwrap()
                .contains("resume")
        );
    }
}

#[test]
fn validated_checkpoint_continues_once_and_records_new_machine_before_start() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (200, checkpoint().to_string()),
        (200, "[]".into()),
        (201, machine("stopped")),
        (200, machine("started")),
        (200, machine("started")),
        (200, execution()),
    ]);
    let (mut b, record) = owned(root.path(), &url, "Validating cloud checkpoint", false);
    let saved = b.transfer_root.clone();
    assert!(
        finished(
            b.continue_move(&record.id, &mut |stage| {
                if stage == "Starting cloud machine" {
                    assert_eq!(journal(&saved).machine_id.as_deref(), Some("mach-owned"));
                }
            })
            .unwrap()
        )
        .complete
    );
    join.join().unwrap();
    let rows: Vec<_> = requests.try_iter().collect();
    assert_eq!(rows.len(), 7);
    requests_scoped(&rows);
    assert!(rows[3].starts_with("POST /v1/checkpoints/ckpt-owned/restore "));
    assert!(rows[3].contains("\"mode\":\"blocked\""));
    let persisted = journal(&b.transfer_root).restore_request_id.unwrap();
    assert!(rows[3].contains(&format!("\"requestId\":\"{persisted}\"")));
}

#[test]
fn refused_restore_shows_the_clouds_reason_on_move_and_continue() {
    let reason = "machine count quota exceeded: your free plan allows 20 machines";
    let refused = (
        422,
        json!({"status":422,"detail":reason,"code":"quota_exceeded"}).to_string(),
    );
    for case in ["move", "continue", "resend"] {
        let root = tempfile::tempdir().unwrap();
        let record = if case != "move" {
            let mut replies = vec![(200, identity("t-team"))];
            if case == "resend" {
                replies.push((404, "{}".into()));
            }
            replies.extend([
                (200, checkpoint().to_string()),
                (200, "[]".into()),
                refused.clone(),
                (404, "{}".into()),
            ]);
            let (url, requests, join) = server(replies);
            let (mut b, mut record) = if case == "resend" {
                // A restore stuck with its key and no receipt, as one the
                // cloud refused before refusals returned to the checkpoint.
                let (b, record) = owned(root.path(), &url, "Restoring in cloud", false);
                let record = tracked(&b, &record);
                (b, record)
            } else {
                owned(root.path(), &url, "Validating cloud checkpoint", false)
            };
            record = finished(b.continue_move(&record.id, &mut |_| {}).unwrap());
            join.join().unwrap();
            let posts: Vec<_> = requests
                .try_iter()
                .filter(|r| r.starts_with("POST "))
                .collect();
            assert_eq!(posts.len(), 1, "{case}");
            if case == "resend" {
                assert!(
                    posts[0].contains("\"requestId\":\"restore-owned\""),
                    "{}",
                    posts[0]
                );
            }
            record
        } else {
            let (objects, _, object_join) = server(vec![(200, String::new())]);
            let (url, _, join) = server(vec![
                (200, identity("t-team")),
                format_supported(),
                (200, "[]".into()),
                (201, upload(&objects)),
                (200, checkpoint().to_string()),
                refused.clone(),
                (404, "{}".into()),
            ]);
            let mut b = backend(&url);
            b.transfer_root = root.path().join("journal");
            let record = finished(
                b.move_machine(fixture(root.path(), &url), &mut |_| {})
                    .unwrap(),
            );
            join.join().unwrap();
            object_join.join().unwrap();
            record
        };
        let error = record.error.as_deref().unwrap();
        assert!(error.contains(&format!("Cloud said: {reason}.")), "{error}");
        assert!(record.machine_id.is_none());
        // The refused restore created nothing, so the move can still be kept
        // local; it used to stay at the restore with no way out.
        assert_eq!(record.stage, "Validating cloud checkpoint");
        assert!(record.restore_request_id.is_none() && record.can_keep_local());
    }
}

// A presigned upload address carries its signature, so an object-store reply
// keeps only its status even though control-plane replies now show their reason.
#[test]
fn object_store_failures_never_show_their_signed_address() {
    let error = |line: &str| {
        smol_cloud::Error::new(smol_cloud::ErrorKind::from_status(403), line)
            .with_response(403, Some("forbidden".into()), false, None)
            .with_request_id(Some("req-9".into()))
    };
    let upload = cloud_error(error(
        "PUT https://store.example/ckpt?X-Amz-Signature=secret → 403 Forbidden: SignatureDoesNotMatch",
    ));
    assert!(!upload.contains("Signature"), "{upload}");
    assert!(upload.ends_with("\nRequest ID: req-9"), "{upload}");
    let control = cloud_error(error("POST /v1/checkpoints → 403 Forbidden: missing scope"));
    assert!(
        control.contains("\nCloud said: missing scope."),
        "{control}"
    );
}

#[test]
fn continue_rechecks_local_state_instead_of_using_stale_inspection() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (200, receipt(Some("ckpt-owned"))),
        (200, machine("stopped")),
        (200, checkpoint().to_string()),
        (200, identity("t-team")),
        (200, receipt(Some("ckpt-owned"))),
        (200, machine("stopped")),
        (200, checkpoint().to_string()),
    ]);
    let (mut b, record) = owned(root.path(), &url, "Starting cloud machine", true);
    let record = tracked(&b, &record);
    assert_eq!(
        inspected(b.inspect_move(&record.id).unwrap()).continuation,
        Some(Continuation::Start)
    );
    // A live process contradicts the stale DB state even if the saved path matches.
    let path = root.path().join("status.json");
    let mut status: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    status["pid"] = 99.into();
    status["running"] = true.into();
    fs::write(path, status.to_string()).unwrap();
    let recovery = inspected(b.continue_move(&record.id, &mut |_| {}).unwrap());
    assert!(recovery.continuation.is_none());
    assert!(recovery.detail.contains("changed or resumed"));
    assert!(!journal(&b.transfer_root).complete);
    join.join().unwrap();
    assert!(requests.try_iter().all(|r| r.starts_with("GET ")));
}

#[test]
fn account_change_cannot_recover_another_accounts_saved_resources() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![(200, identity("another-account"))]);
    let (mut b, record) = owned(root.path(), &url, "Starting cloud machine", true);
    assert!(
        b.continue_move(&record.id, &mut |_| {})
            .err()
            .unwrap()
            .contains("original account")
    );
    join.join().unwrap();
    assert_eq!(requests.try_iter().count(), 1);
}

#[test]
fn local_resume_during_cloud_start_is_reported_without_destroying_either_copy() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (200, receipt(Some("ckpt-owned"))),
        (200, machine("stopped")),
        (200, checkpoint().to_string()),
        (200, machine("started")),
        (200, machine("started")),
        (200, execution()),
    ]);
    let (mut b, record) = owned(root.path(), &url, "Starting cloud machine", true);
    let record = tracked(&b, &record);
    let result = finished(
        b.continue_move(&record.id, &mut |stage| {
            if stage == "Checking cloud readiness" {
                let path = root.path().join("status.json");
                let mut status: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                status["running"] = true.into();
                fs::write(path, status.to_string()).unwrap();
            }
        })
        .unwrap(),
    );
    assert!(!result.complete);
    assert!(result.error.unwrap().contains("changed or resumed"));
    assert_eq!(
        journal(&b.transfer_root).machine_id.as_deref(),
        Some("mach-owned")
    );
    join.join().unwrap();
    let rows: Vec<_> = requests.try_iter().collect();
    assert_eq!(rows.len(), 7);
    assert!(rows.iter().all(|r| !r.starts_with("DELETE ")));
    assert!(
        !fs::read_to_string(root.path().join("commands"))
            .unwrap()
            .contains("resume")
    );
}

#[test]
fn recovery_loads_legacy_identity_and_refuses_path_or_record_mismatch() {
    let root = tempfile::tempdir().unwrap();
    let (b, record) = owned(
        root.path(),
        "http://127.0.0.1:9",
        "Starting cloud machine",
        true,
    );
    let path = b.transfer_root.join(&record.id).join("record.json");
    let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    value.as_object_mut().unwrap().remove("id");
    value.as_object_mut().unwrap().remove("restore_request_id");
    fs::write(&path, value.to_string()).unwrap();
    let (_, loaded) = Journal::load(b.transfer_root.clone(), &record.id).unwrap();
    assert_eq!(loaded.id, record.id);
    assert!(loaded.restore_request_id.is_none());
    assert!(Journal::load(b.transfer_root.clone(), "../outside").is_err());
    value["id"] = "move-another".into();
    fs::write(&path, value.to_string()).unwrap();
    assert!(Journal::load(b.transfer_root, &record.id).is_err());
}

#[test]
fn history_and_open_work_signed_out_and_reload_the_selected_record() {
    let root = tempfile::tempdir().unwrap();
    let (mut b, original) = owned(
        root.path(),
        "http://127.0.0.1:9",
        "Starting cloud machine",
        true,
    );
    let mut newer = Record::new(original.plan.clone());
    newer.plan.account = "another-account".into();
    Journal::create_in(b.transfer_root.clone(), &mut newer).unwrap();
    let commands_before = fs::read(root.path().join("commands")).unwrap();
    b.session = None;
    b.cli = None;
    let history = match b.act(Action::ListMoves(0)).unwrap() {
        Event::MovesListed(h) => h,
        _ => panic!("history missing"),
    };
    assert_eq!(history.total, 2);
    assert!(history.entries.iter().any(|e| e.id == original.id));
    // Opening a row must load the current journal, not the list's cached record.
    let (journal, mut changed) = Journal::load(b.transfer_root.clone(), &original.id).unwrap();
    changed.error = Some("Changed after history was read".into());
    journal.save(&changed).unwrap();
    let loaded = match b.act(Action::LoadMove(original.id.clone())).unwrap() {
        Event::MoveLoaded(r) => r,
        _ => panic!("selected transfer missing"),
    };
    assert_eq!(loaded.id, original.id);
    assert_eq!(loaded.plan.account, "t-team");
    assert_eq!(
        loaded.error.as_deref(),
        Some("Changed after history was read")
    );
    assert_eq!(
        fs::read(root.path().join("commands")).unwrap(),
        commands_before
    );
    assert_eq!(super::journal(&b.transfer_root).id, newer.id);
}

fn cleanup_identity() -> String {
    json!({"subject":"test","tenantId":"t-team","tenantStatus":"active","scopes":["machine:read","machine:delete"]})
        .to_string()
}

#[test]
fn upload_cleanup_uses_saved_account_and_confirms_absence_without_touching_local() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, cleanup_identity()),
        (200, checkpoint().to_string()),
        (204, String::new()),
        (404, "{}".into()),
    ]);
    let (mut b, record) = owned(root.path(), &url, "Uploading saved execution", false);
    fs::remove_file(root.path().join("status.json")).unwrap();
    let before = fs::read(root.path().join("commands")).unwrap();
    let root_path = b.transfer_root.clone();
    let (sent, received) = mpsc::channel();
    b.transfer_started = Some(Box::new(move |record, stage| {
        let transfer::TransferRecord::ToCloud(record) = record else {
            panic!("unexpected direction")
        };
        assert_eq!(stage, "Removing saved upload");
        let (_, saved) = Journal::load(root_path.clone(), &record.id).unwrap();
        assert!(!saved.upload_removed);
        sent.send(record.id).unwrap();
    }));
    let result = finished(b.remove_move_upload(&record.id).unwrap());
    assert_eq!(
        received.recv_timeout(Duration::from_secs(2)).unwrap(),
        result.id
    );
    assert!(result.upload_removed);
    assert_eq!(result.checkpoint_id, record.checkpoint_id);
    assert!(journal(&b.transfer_root).upload_removed);
    assert_eq!(fs::read(root.path().join("commands")).unwrap(), before);
    join.join().unwrap();
    let rows: Vec<_> = requests.try_iter().collect();
    requests_scoped(&rows);
    assert_eq!(rows.len(), 4);
    assert!(rows[2].starts_with("DELETE /v1/checkpoints/ckpt-owned "));
    assert!(rows[3].starts_with("GET /v1/checkpoints/ckpt-owned "));
}

#[test]
fn upload_cleanup_retains_identity_when_server_refuses_and_can_reconcile_lost_reply() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, cleanup_identity()),
        (200, checkpoint().to_string()),
        (409, "{}".into()),
        (200, cleanup_identity()),
        (404, "{}".into()),
    ]);
    let (mut b, record) = owned(root.path(), &url, "Uploading saved execution", false);
    let failed = finished(b.remove_move_upload(&record.id).unwrap());
    assert!(!failed.upload_removed);
    assert!(failed.error.is_some());
    assert_eq!(
        journal(&b.transfer_root).checkpoint_id,
        record.checkpoint_id
    );
    let retried = finished(b.remove_move_upload(&record.id).unwrap());
    assert!(retried.upload_removed);
    assert!(retried.error.is_none());
    join.join().unwrap();
    assert_eq!(
        requests
            .try_iter()
            .filter(|r| r.starts_with("DELETE "))
            .count(),
        1
    );
}

#[test]
fn upload_cleanup_refuses_known_or_ambiguous_restores_without_requests() {
    let root = tempfile::tempdir().unwrap();
    let (mut b, record) = owned(
        root.path(),
        "http://127.0.0.1:9",
        "Restoring in cloud",
        false,
    );
    assert!(b.remove_move_upload(&record.id).is_err());
    let (j, mut r) = Journal::load(b.transfer_root.clone(), &record.id).unwrap();
    r.stage = "Uploading saved execution".into();
    r.machine_id = Some("mach-owned".into());
    j.save(&r).unwrap();
    assert!(b.remove_move_upload(&record.id).is_err());
    assert!(!journal(&b.transfer_root).upload_removed);
}

#[test]
fn upload_cleanup_rejects_different_account_before_deleting() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![(200, identity("other-account"))]);
    let (mut b, record) = owned(root.path(), &url, "Uploading saved execution", false);
    assert!(b.remove_move_upload(&record.id).is_err());
    join.join().unwrap();
    assert_eq!(requests.try_iter().count(), 1);
    assert!(!journal(&b.transfer_root).upload_removed);
}

#[test]
fn keep_local_is_offline_durable_and_restores_the_same_http_bookmark_after_restart() {
    use crate::app_routes::{Resource, Shared, local::Observer};
    use std::sync::{Arc, atomic::AtomicBool, mpsc};
    let root = tempfile::tempdir().unwrap();
    let (upstream, requests, server) = server(vec![(200, "recovered-app".into())]);
    let host = reqwest::Url::parse(&upstream).unwrap().port().unwrap();
    let (mut b, record) = owned(
        root.path(),
        "http://127.0.0.1:9",
        "Validating cloud checkpoint",
        false,
    );
    b.cli = None;
    b.session = None;
    let source = Resource::local(&record.plan.runtime, "dev", 42).unwrap();
    let url = b.apps().unwrap().local(&source, 8080, host, 17).unwrap();
    b.hold_move_apps(&record).unwrap();
    let mut profile: Value =
        serde_json::from_slice(&fs::read(root.path().join("running.json")).unwrap()).unwrap();
    profile["pid"] = json!(99);
    profile["network"] = json!(false);
    profile["shared_folders"] = json!([]);
    profile["ports"] = json!(1);
    profile["port_mappings"] = json!([{"host":host,"guest":8080,"protocol":"tcp"}]);
    fs::write(root.path().join("running.json"), profile.to_string()).unwrap();
    let result = finished(b.act(Action::KeepMoveLocal(record.id.clone())).unwrap());
    assert!(result.kept_local);
    assert_eq!(result.stage, "Running locally");
    assert!(result.error.is_none(), "{:?}", result.error);
    assert!(!result.complete);
    assert!(result.can_remove_upload());
    assert!(journal(&b.transfer_root).kept_local);
    assert_eq!(b.apps().unwrap().saved_apps()[0].url, url);
    assert!(!b.apps().unwrap().saved_apps()[0].held);
    // Reopening a stale cloud continuation must not issue even a GET, signed out.
    assert!(
        inspected(b.continue_move(&record.id, &mut |_| {}).unwrap())
            .continuation
            .is_none()
    );
    let addresses = b.transfer_root.with_file_name("app-routes.json");
    drop(b);
    let (tx, rx) = mpsc::channel();
    let shared = Shared::default();
    let observer = Observer::new(
        shared,
        addresses,
        record.plan.runtime,
        Arc::new(AtomicBool::new(false)),
        move |rows, error| {
            tx.send((rows, error)).unwrap();
        },
    );
    let (rows, error) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(error.is_none(), "{error:?}");
    assert_eq!(rows.len(), 1);
    assert!(rows[0].error.is_none(), "{:?}", rows[0].error);
    assert_eq!(rows[0].url, url);
    let parsed = reqwest::Url::parse(&url).unwrap();
    let body = reqwest::blocking::Client::builder()
        .no_proxy()
        .resolve(parsed.host_str().unwrap(), "127.0.0.1:0".parse().unwrap())
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap()
        .get(&url)
        .send()
        .unwrap()
        .text()
        .unwrap();
    assert_eq!(body, "recovered-app");
    drop(observer);
    server.join().unwrap();
    assert_eq!(requests.try_iter().count(), 1);
}

#[test]
fn lost_local_resume_reply_is_observed_without_repeating_resume_or_cloud_restore() {
    let root = tempfile::tempdir().unwrap();
    let (mut b, record) = owned(
        root.path(),
        "http://127.0.0.1:9",
        "Uploading saved execution",
        false,
    );
    fs::write(root.path().join("lose-resume-reply"), b"").unwrap();
    let first = finished(b.keep_move_local(&record.id).unwrap());
    assert!(first.kept_local);
    assert!(first.error.is_some());
    assert!(
        inspected(b.continue_move(&record.id, &mut |_| {}).unwrap())
            .continuation
            .is_none()
    );
    let second = finished(b.keep_move_local(&record.id).unwrap());
    assert!(second.error.is_none());
    assert_eq!(second.stage, "Running locally");
    assert_eq!(
        fs::read_to_string(root.path().join("commands"))
            .unwrap()
            .lines()
            .filter(|l| *l == "resume")
            .count(),
        1
    );
}

#[test]
fn failed_resume_remains_retryable_but_cloud_continuation_stays_abandoned() {
    let root = tempfile::tempdir().unwrap();
    let (mut b, record) = owned(
        root.path(),
        "http://127.0.0.1:9",
        "Validating cloud checkpoint",
        false,
    );
    let source = crate::app_routes::Resource::local(&record.plan.runtime, "dev", 42).unwrap();
    b.apps().unwrap().local(&source, 8080, 18080, 17).unwrap();
    fs::write(root.path().join("fail-resume"), b"").unwrap();
    let first = finished(b.keep_move_local(&record.id).unwrap());
    assert!(first.kept_local && first.error.is_some());
    assert!(b.apps().unwrap().saved_apps()[0].held);
    assert!(
        inspected(b.continue_move(&record.id, &mut |_| {}).unwrap())
            .continuation
            .is_none()
    );
    fs::remove_file(root.path().join("fail-resume")).unwrap();
    assert!(
        finished(b.keep_move_local(&record.id).unwrap())
            .error
            .is_none()
    );
    assert!(!b.apps().unwrap().saved_apps()[0].held);
}

#[test]
fn local_recovery_refuses_ambiguous_restores_and_replacement_or_cold_stopped_sources() {
    for stage in [
        "Restoring in cloud",
        "Starting cloud machine",
        "Checking cloud readiness",
        "Running in cloud",
        "unknown future phase",
    ] {
        let root = tempfile::tempdir().unwrap();
        let (mut b, record) = owned(root.path(), "http://127.0.0.1:9", stage, false);
        let before = fs::read(root.path().join("commands")).unwrap();
        assert!(b.keep_move_local(&record.id).is_err(), "{stage}");
        assert_eq!(fs::read(root.path().join("commands")).unwrap(), before);
        assert!(!journal(&b.transfer_root).kept_local);
    }
    for change in [
        json!({"created_at":43}),
        json!({"state":"stopped"}),
        json!({"paused_checkpoint":"/different/path"}),
        json!({"running":true}),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (mut b, record) = owned(
            root.path(),
            "http://127.0.0.1:9",
            "Uploading saved execution",
            false,
        );
        let path = root.path().join("status.json");
        let mut status: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        status
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        fs::write(path, status.to_string()).unwrap();
        let result = finished(b.keep_move_local(&record.id).unwrap());
        assert!(result.error.is_some(), "{change}");
        assert!(!result.kept_local);
        assert!(
            !fs::read_to_string(root.path().join("commands"))
                .unwrap()
                .contains("resume")
        );
    }
}

#[test]
fn recovery_handles_a_lost_pause_reply_and_rejects_another_transfers_app_hold() {
    let root = tempfile::tempdir().unwrap();
    let (mut b, record) = owned(
        root.path(),
        "http://127.0.0.1:9",
        "Pausing local execution",
        false,
    );
    let (journal, mut record) = Journal::load(b.transfer_root.clone(), &record.id).unwrap();
    record.checkpoint_file = None;
    record.checkpoint_id = None;
    journal.save(&record).unwrap();
    let source = crate::app_routes::Resource::local(&record.plan.runtime, "dev", 42).unwrap();
    b.apps().unwrap().local(&source, 8080, 18080, 17).unwrap();
    b.apps().unwrap().hold(&source, "other-transfer").unwrap();
    let result = finished(b.keep_move_local(&record.id).unwrap());
    assert!(
        result
            .error
            .unwrap()
            .contains("another unfinished transfer")
    );
    assert!(!result.kept_local);
    // Direct release is scoped too, including after an app-registry reload.
    assert!(b.apps().unwrap().release(&source, &record.id).is_err());
    b.apps()
        .unwrap()
        .release(&source, "other-transfer")
        .unwrap();
    let result = finished(b.keep_move_local(&record.id).unwrap());
    assert!(result.error.is_none(), "{:?}", result.error);
    assert_eq!(
        result.checkpoint_file,
        Some(root.path().join("saved.checkpoint"))
    );
    assert!(result.kept_local);
}

#[test]
fn a_rebooted_or_unverifiable_cloud_guest_keeps_the_source_and_held_app_address() {
    for (status, observation) in [
        (
            200,
            execution().replace(BOOT, "8f0f9472-3741-48c6-899b-92817f81bedc"),
        ),
        (200, execution().replace("mach-owned", "another-machine")),
        (
            200,
            execution().replace("\"idleAction\":\"pause\"", "\"idleAction\":\"stop\""),
        ),
        (
            200,
            execution().replace("\"idleAction\":\"pause\"", "\"idleAction\":null"),
        ),
        (403, "{}".into()),
        (404, "{}".into()),
        (409, "{}".into()),
        (502, "{}".into()),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (url, requests, join) = server(vec![
            (200, identity("t-team")),
            (200, receipt(None)),
            (200, machine("started")),
            (200, checkpoint().to_string()),
            (200, machine("started")),
            (status, observation),
        ]);
        let (mut b, record) = owned(root.path(), &url, "Checking cloud readiness", true);
        let record = tracked(&b, &record);
        let resource = crate::app_routes::Resource::local(&record.plan.runtime, "dev", 42).unwrap();
        let bookmark = b.apps().unwrap().local(&resource, 8080, 18080, 17).unwrap();
        let result = finished(b.continue_move(&record.id, &mut |_| {}).unwrap());
        assert!(!result.complete);
        assert!(result.error.is_some());
        if status == 200 && result.error.as_deref().unwrap().contains("guest boot") {
            assert!(result.error.as_deref().unwrap().contains("not preserved"));
        }
        assert_eq!(result.machine_id, record.machine_id);
        assert!(!journal(&b.transfer_root).complete);
        transfer::ensure_paused(&record.plan, record.checkpoint_file.as_deref().unwrap()).unwrap();
        let apps = b.apps().unwrap().saved_apps();
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].url, bookmark);
        assert_eq!(apps[0].resource, resource);
        assert!(apps[0].held);
        assert!(
            !fs::read_to_string(root.path().join("commands"))
                .unwrap()
                .contains("resume")
        );
        join.join().unwrap();
        let rows: Vec<_> = requests.try_iter().collect();
        assert_eq!(rows.len(), 6);
        assert!(rows.iter().all(|r| r.starts_with("GET ")));
        requests_scoped(&rows);
    }
}

#[test]
fn older_journal_without_guest_identity_can_be_inspected_but_not_completed() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (200, receipt(None)),
        (200, machine("started")),
        (200, checkpoint().to_string()),
    ]);
    let (mut b, record) = owned(root.path(), &url, "Starting cloud machine", true);
    let record = tracked(&b, &record);
    let path = b.transfer_root.join(&record.id).join("record.json");
    let mut old: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    old.as_object_mut().unwrap().remove("boot_id");
    fs::write(path, old.to_string()).unwrap();
    let recovery = inspected(b.continue_move(&record.id, &mut |_| {}).unwrap());
    assert!(recovery.continuation.is_none());
    assert!(recovery.detail.contains("no saved guest identity"));
    assert!(!journal(&b.transfer_root).complete);
    join.join().unwrap();
    assert_eq!(requests.try_iter().count(), 4);
}

#[test]
fn recovery_does_not_start_a_machine_with_unknown_or_changed_idle_behavior() {
    for idle in [None, Some("stop"), Some("future-policy")] {
        let root = tempfile::tempdir().unwrap();
        let mut machine: Value = serde_json::from_str(&machine("stopped")).unwrap();
        machine["idleAction"] = json!(idle);
        let (url, requests, join) = server(vec![
            (200, identity("t-team")),
            (200, receipt(Some("ckpt-owned"))),
            (200, machine.to_string()),
            (200, checkpoint().to_string()),
        ]);
        let (mut b, record) = owned(root.path(), &url, "Starting cloud machine", true);
        let record = tracked(&b, &record);
        let recovery = inspected(b.continue_move(&record.id, &mut |_| {}).unwrap());
        assert!(recovery.continuation.is_none());
        assert!(recovery.detail.contains("save its memory"));
        assert!(!journal(&b.transfer_root).complete);
        transfer::ensure_paused(&record.plan, record.checkpoint_file.as_deref().unwrap()).unwrap();
        join.join().unwrap();
        assert!(requests.try_iter().all(|r| r.starts_with("GET ")));
    }
}

#[test]
fn interrupted_restore_records_machine_ownership_before_refusing_ignored_idle_policy() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (200, checkpoint().to_string()),
        (200, "[]".into()),
        (
            201,
            machine("stopped").replace("\"idleAction\":\"pause\"", "\"idleAction\":\"stop\""),
        ),
    ]);
    let (mut b, record) = owned(root.path(), &url, "Validating cloud checkpoint", false);
    let result = finished(b.continue_move(&record.id, &mut |_| {}).unwrap());
    assert!(!result.complete);
    assert!(result.error.unwrap().contains("save its memory"));
    assert_eq!(
        journal(&b.transfer_root).machine_id.as_deref(),
        Some("mach-owned")
    );
    join.join().unwrap();
    let rows: Vec<_> = requests.try_iter().collect();
    assert_eq!(rows.len(), 4);
    assert!(rows[3].contains("\"idleAction\":\"pause\""));
    assert!(!rows.iter().any(|r| r.contains("/start ")));
}

fn paused_receipt() -> String {
    json!({"checkpointId":"ckpt-owned","requestId":"restore-owned","machineId":"mach-owned","pendingCheckpointId":null,"pausedCheckpointId":"new-pause"}).to_string()
}

#[test]
fn interrupted_cloud_pause_resumes_current_execution_then_verifies_it() {
    for state in ["paused", "error"] {
        let root = tempfile::tempdir().unwrap();
        let (url, requests, join) = server(vec![
            (200, identity("t-team")),
            (200, paused_receipt()),
            (200, machine(state)),
            (200, checkpoint().to_string()),
            (200, machine("started")),
            (200, machine("started")),
            (200, execution()),
        ]);
        let (mut b, record) = owned(root.path(), &url, "Checking cloud readiness", true);
        let record = tracked(&b, &record);
        let result = finished(b.continue_move(&record.id, &mut |_| {}).unwrap());
        assert!(result.complete, "{:?}", result.error);
        join.join().unwrap();
        let rows: Vec<_> = requests.try_iter().collect();
        requests_scoped(&rows);
        let mutations: Vec<_> = rows.iter().filter(|r| r.starts_with("POST ")).collect();
        assert_eq!(mutations.len(), 1);
        assert!(
            mutations[0]
                .starts_with("POST /v1/checkpoints/ckpt-owned/restores/restore-owned/resume ")
        );
        let body: Value =
            serde_json::from_str(mutations[0].split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body, json!({"checkpointId":"new-pause"}));
        assert!(
            !fs::read_to_string(root.path().join("commands"))
                .unwrap()
                .contains("resume")
        );
    }
}

#[test]
fn changed_or_unsupported_resume_keeps_both_copies_without_fallback() {
    for status in [404, 409, 503] {
        let root = tempfile::tempdir().unwrap();
        let (url, requests, join) = server(vec![
            (200, identity("t-team")),
            (200, paused_receipt()),
            (200, machine("paused")),
            (200, checkpoint().to_string()),
            (status, "{}".into()),
        ]);
        let (mut b, record) = owned(root.path(), &url, "Resuming cloud machine", true);
        let record = tracked(&b, &record);
        let result = finished(b.continue_move(&record.id, &mut |_| {}).unwrap());
        assert!(!result.complete);
        assert!(result.error.is_some());
        assert_eq!(journal(&b.transfer_root).machine_id, record.machine_id);
        transfer::ensure_paused(&record.plan, record.checkpoint_file.as_ref().unwrap()).unwrap();
        join.join().unwrap();
        let rows: Vec<_> = requests.try_iter().collect();
        assert_eq!(rows.iter().filter(|r| r.starts_with("POST ")).count(), 1);
        assert!(rows[4].contains("/restore-owned/resume "));
    }
}

#[test]
fn paused_machine_without_a_confirmed_saved_checkpoint_cannot_continue() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (200, receipt(None)),
        (200, machine("paused")),
        (200, checkpoint().to_string()),
    ]);
    let (mut b, record) = owned(root.path(), &url, "Checking cloud readiness", true);
    let record = tracked(&b, &record);
    assert!(
        inspected(b.continue_move(&record.id, &mut |_| {}).unwrap())
            .continuation
            .is_none()
    );
    join.join().unwrap();
    assert!(requests.try_iter().all(|r| r.starts_with("GET ")));
}

#[test]
fn readiness_pause_never_uses_exec_or_an_implicit_start_and_can_be_resumed() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (200, receipt(None)),
        (200, machine("started")),
        (200, checkpoint().to_string()),
        (200, machine("paused")),
        (200, identity("t-team")),
        (200, paused_receipt()),
        (200, machine("paused")),
        (200, checkpoint().to_string()),
        (200, machine("started")),
        (200, machine("started")),
        (200, execution()),
    ]);
    let (mut b, record) = owned(root.path(), &url, "Checking cloud readiness", true);
    let record = tracked(&b, &record);
    let interrupted = finished(b.continue_move(&record.id, &mut |_| {}).unwrap());
    assert!(!interrupted.complete);
    assert!(
        interrupted
            .error
            .unwrap()
            .contains("paused before the move finished")
    );
    let resumed = finished(b.continue_move(&record.id, &mut |_| {}).unwrap());
    assert!(resumed.complete, "{:?}", resumed.error);
    join.join().unwrap();
    let rows: Vec<_> = requests.try_iter().collect();
    assert!(rows[..9].iter().all(|r| r.starts_with("GET ")));
    assert!(rows[9].contains("/restore-owned/resume "));
    assert!(rows.iter().all(|r| !r.contains("/exec ")));
}

#[test]
fn resumed_execution_must_match_original_boot_before_releasing_app_address() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (200, paused_receipt()),
        (200, machine("paused")),
        (200, checkpoint().to_string()),
        (200, machine("started")),
        (200, machine("started")),
        (
            200,
            execution().replace(BOOT, "8f0f9472-3741-48c6-899b-92817f81bedc"),
        ),
    ]);
    let (mut b, record) = owned(root.path(), &url, "Resuming cloud machine", true);
    let record = tracked(&b, &record);
    let resource = crate::app_routes::Resource::local(&record.plan.runtime, "dev", 42).unwrap();
    let bookmark = b.apps().unwrap().local(&resource, 8080, 18080, 17).unwrap();
    let result = finished(b.continue_move(&record.id, &mut |_| {}).unwrap());
    assert!(!result.complete);
    assert!(result.error.unwrap().contains("not preserved"));
    let apps = b.apps().unwrap().saved_apps();
    assert_eq!(apps[0].url, bookmark);
    assert!(apps[0].held);
    transfer::ensure_paused(&record.plan, record.checkpoint_file.as_deref().unwrap()).unwrap();
    join.join().unwrap();
    assert_eq!(
        requests
            .try_iter()
            .filter(|r| r.starts_with("POST "))
            .count(),
        1
    );
}

#[test]
fn lost_resume_reply_is_reconciled_without_replaying_resume() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (200, paused_receipt()),
        (200, machine("paused")),
        (200, checkpoint().to_string()),
        (503, "{}".into()),
        (200, identity("t-team")),
        (200, receipt(None)),
        (200, machine("creating")),
        (200, checkpoint().to_string()),
        (200, machine("started")),
        (200, execution()),
    ]);
    let (mut b, record) = owned(root.path(), &url, "Resuming cloud machine", true);
    let record = tracked(&b, &record);
    assert!(!finished(b.continue_move(&record.id, &mut |_| {}).unwrap()).complete);
    let result = finished(b.continue_move(&record.id, &mut |_| {}).unwrap());
    assert!(result.complete, "{:?}", result.error);
    join.join().unwrap();
    let rows: Vec<_> = requests.try_iter().collect();
    assert_eq!(rows.iter().filter(|r| r.starts_with("POST ")).count(), 1);
    assert!(rows[4].contains("/restore-owned/resume "));
    assert!(rows[5..].iter().all(|r| r.starts_with("GET ")));
}

#[test]
fn local_recovery_announces_its_durable_id_before_resuming() {
    let root = tempfile::tempdir().unwrap();
    let (mut b, record) = owned(
        root.path(),
        "http://127.0.0.1:9",
        "Uploading saved execution",
        false,
    );
    let path = root.path().to_path_buf();
    let journal_root = b.transfer_root.clone();
    let expected = record.id.clone();
    let (sent, received) = mpsc::channel();
    b.transfer_started = Some(Box::new(move |record, stage| {
        let transfer::TransferRecord::ToCloud(record) = record else {
            panic!("unexpected direction")
        };
        assert_eq!(stage, "Checking local recovery");
        assert_eq!(record.id, expected);
        let (_, saved) = Journal::load(journal_root.clone(), &record.id).unwrap();
        assert_eq!(saved.id, record.id);
        let commands = fs::read_to_string(path.join("commands")).unwrap();
        assert!(!commands.lines().any(|s| s == "resume"));
        sent.send(record.id).unwrap();
    }));
    let result = finished(b.keep_move_local(&record.id).unwrap());
    assert_eq!(
        received.recv_timeout(Duration::from_secs(2)).unwrap(),
        result.id
    );
    assert!(result.kept_local);
    assert!(result.error.is_none());
    assert_eq!(result.stage, "Running locally");
}
