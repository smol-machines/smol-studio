use super::*;
use crate::app_routes::{Resource, local::Observer};
use std::sync::{Arc, atomic::AtomicBool};

fn completed(root: &Path, endpoint: &str) -> (Backend, Record) {
    let plan = fixture(root, endpoint);
    fs::copy(root.join("paused.json"), root.join("status.json")).unwrap();
    let mut record = Record::new(plan);
    record.complete = true;
    record.stage = "Running in cloud".into();
    record.checkpoint_file = Some(root.join("saved.checkpoint"));
    record.checkpoint_id = Some("ckpt-owned".into());
    record.restore_request_id = Some("restore-owned".into());
    record.machine_id = Some("mach-owned".into());
    record.boot_id = Some(BOOT.into());
    let mut backend = backend(endpoint);
    backend.transfer_root = root.join("journal");
    Journal::create_in(backend.transfer_root.clone(), &mut record).unwrap();
    (backend, record)
}

fn deletion_proof() -> (u16, String) {
    (
        200,
        json!({"machineId":"mach-owned","executionGone":true}).to_string(),
    )
}

fn resume_count(root: &Path) -> usize {
    fs::read_to_string(root.join("commands"))
        .unwrap()
        .lines()
        .filter(|line| *line == "resume")
        .count()
}

#[test]
fn backup_offer_is_rechecked_before_resuming_and_repeated_moves_are_refused() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (404, "{}".into()),
        (404, "{}".into()),
        deletion_proof(),
        (200, identity("t-team")),
        (
            200,
            json!({"id":"mach-owned","name":"cloud-dev","state":"started","ready":true})
                .to_string(),
        ),
        (200, identity("t-team")),
    ]);
    let (mut b, record) = completed(root.path(), &url);
    let Event::MoveInspected(review) = b.inspect_move(&record.id).unwrap() else {
        panic!("review")
    };
    assert!(review.can_recover_local_backup);
    assert!(
        review
            .detail
            .contains("changes made later in cloud will not be included")
    );
    assert!(
        b.act(Action::RecoverLocalBackup(record.id.clone()))
            .err()
            .unwrap()
            .contains("still exists")
    );
    assert!(
        b.prepare_move(
            record.plan.runtime.clone(),
            "dev".into(),
            Some("t-team".into())
        )
        .err()
        .unwrap()
        .contains(&record.id)
    );
    assert!(
        b.move_machine(record.plan.clone(), &mut |_| panic!("no second move"))
            .err()
            .unwrap()
            .contains(&record.id)
    );
    assert_eq!(resume_count(root.path()), 0);
    assert!(!journal(&b.transfer_root).recovered_local_backup);
    join.join().unwrap();
    assert!(
        requests
            .try_iter()
            .all(|request| request.starts_with("GET "))
    );
}

#[test]
fn backup_recovery_does_not_duplicate_work_from_a_later_return_or_move() {
    for returning in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let (mut b, record) = completed(root.path(), "http://127.0.0.1:9");
        let later_id = if returning {
            use crate::machine_return::{
                Journal as ReturnJournal, Phase, Plan as ReturnPlan, Record as Return, Source,
            };
            let mut later = Return::new(ReturnPlan {
                runtime: record.plan.runtime.clone(),
                source: Source {
                    id: "mach-owned".into(),
                    name: "cloud-dev".into(),
                    created_at: "earlier".into(),
                    arch: "amd64".into(),
                    cpus: 1,
                    memory_mib: 512,
                    ports: vec![],
                },
                account: record.plan.account.clone(),
                account_label: "Team".into(),
                endpoint: record.plan.endpoint.clone(),
                local_name: "newer-local-copy".into(),
                ports: vec![],
            });
            later.phase = Phase::Complete;
            ReturnJournal::create(&b.transfer_root, &mut later).unwrap();
            later.id
        } else {
            let mut later = record.clone();
            later.machine_id = Some("mach-later".into());
            Journal::create_in(b.transfer_root.clone(), &mut later).unwrap();
            later.id
        };
        let error = b
            .act(Action::RecoverLocalBackup(record.id.clone()))
            .err()
            .unwrap();
        assert!(error.contains(&later_id), "{error}");
        assert_eq!(resume_count(root.path()), 0);
        assert!(
            !Journal::load(b.transfer_root.clone(), &record.id)
                .unwrap()
                .1
                .recovered_local_backup
        );
    }
}

#[test]
fn deleted_cloud_destination_recovers_the_original_local_backup_and_bookmark() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (404, "{}".into()),
        deletion_proof(),
    ]);
    let (upstream, app_requests, app_server) = server(vec![(200, "recovered-local-backup".into())]);
    let host = reqwest::Url::parse(&upstream).unwrap().port().unwrap();
    let (mut b, mut record) = completed(root.path(), &url);
    for name in ["status.json", "running.json", "paused.json"] {
        let path = root.path().join(name);
        let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        value["port_mappings"] = json!([{"guest":8080,"host":host,"protocol":"tcp"}]);
        value["ports"] = json!(1);
        value["network"] = json!(false);
        value["shared_folders"] = json!([]);
        fs::write(path, value.to_string()).unwrap();
    }
    record.plan.source.port_mappings = vec![crate::model::MachinePort {
        guest: 8080,
        host,
        protocol: "tcp".into(),
    }];
    let journal = Journal::load(b.transfer_root.clone(), &record.id)
        .unwrap()
        .0;
    journal.save(&record).unwrap();
    let local = Resource::local(&record.plan.runtime, "dev", 42).unwrap();
    let cloud = Resource::Cloud {
        endpoint: url.clone(),
        account: "t-team".into(),
        id: "mach-owned".into(),
    };
    let bookmark = b.apps().unwrap().local(&local, 8080, host, 17).unwrap();
    b.apps().unwrap().hold(&local, &record.id).unwrap();
    b.apps()
        .unwrap()
        .hand_off(&local, &cloud, &record.id)
        .unwrap();

    let recovered = finished(
        b.act(Action::RecoverLocalBackup(record.id.clone()))
            .unwrap(),
    );
    assert!(recovered.recovered_local_backup && recovered.kept_local);
    assert_eq!(recovered.stage, "Running locally");
    assert!(recovered.error.is_none(), "{:?}", recovered.error);
    assert!(!recovered.complete);
    assert_eq!(recovered.machine_id, record.machine_id);
    assert_eq!(resume_count(root.path()), 1);
    let saved = b.apps().unwrap().saved_apps();
    assert_eq!(saved[0].resource, local);
    assert_eq!(saved[0].url, bookmark);
    assert!(!saved[0].held);
    let (tx, rx) = mpsc::channel();
    let observer = Observer::new(
        b.apps.clone(),
        b.transfer_root.with_file_name("app-routes.json"),
        record.plan.runtime,
        Arc::new(AtomicBool::new(false)),
        move |rows, error| {
            let _ = tx.send((rows, error));
        },
    );
    let (rows, error) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(error.is_none(), "{error:?}");
    assert!(rows[0].error.is_none(), "{:?}", rows[0].error);
    let address = reqwest::Url::parse(&bookmark).unwrap();
    let browser = reqwest::blocking::Client::builder()
        .no_proxy()
        .resolve(address.host_str().unwrap(), "127.0.0.1:0".parse().unwrap())
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    assert_eq!(
        browser.get(&bookmark).send().unwrap().text().unwrap(),
        "recovered-local-backup"
    );
    drop(observer);
    join.join().unwrap();
    app_server.join().unwrap();
    assert_eq!(app_requests.try_iter().count(), 1);
    let calls: Vec<_> = requests.try_iter().collect();
    assert_eq!(calls.len(), 3);
    assert!(calls.iter().all(|call| call.starts_with("GET ")));
}

// A move whose cloud start failed left its local copy paused with no way to
// resume it, even after the cloud machine was deleted.
#[test]
fn a_move_that_failed_after_restore_recovers_its_local_copy_once_the_cloud_machine_is_gone() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (404, "{}".into()),
        (404, "{}".into()),
        (404, "{}".into()),
        deletion_proof(),
        (200, identity("t-team")),
        (404, "{}".into()),
        deletion_proof(),
    ]);
    let (mut b, mut record) = completed(root.path(), &url);
    record.complete = false;
    record.stage = "Starting cloud machine".into();
    record.error = Some("Cloud request failed (HTTP 502).".into());
    Journal::load(b.transfer_root.clone(), &record.id)
        .unwrap()
        .0
        .save(&record)
        .unwrap();
    let Event::MoveInspected(review) = b.inspect_move(&record.id).unwrap() else {
        panic!("review")
    };
    assert!(review.can_recover_local_backup, "{}", review.detail);
    assert!(review.continuation.is_none());
    let recovered = finished(
        b.act(Action::RecoverLocalBackup(record.id.clone()))
            .unwrap(),
    );
    assert_eq!(recovered.stage, "Running locally");
    assert!(recovered.error.is_none(), "{:?}", recovered.error);
    assert!(recovered.recovered_local_backup && recovered.kept_local && !recovered.complete);
    assert_eq!(resume_count(root.path()), 1);
    join.join().unwrap();
    assert!(
        requests
            .try_iter()
            .all(|request| request.starts_with("GET "))
    );
}

#[test]
fn backup_recovery_rechecks_absence_and_never_treats_access_or_network_failures_as_deletion() {
    for (status, body) in [(200, json!({"id":"mach-owned","name":"cloud-dev","state":"started","ready":true,"idleAction":"pause"}).to_string()), (403,"{}".into()), (503,"{}".into())] {
        let root = tempfile::tempdir().unwrap();
        let (url, requests, join) = server(vec![(200, identity("t-team")), (status,body)]);
        let (mut b, record) = completed(root.path(), &url);
        let before = fs::read(b.transfer_root.join(&record.id).join("record.json")).unwrap();
        assert!(b.act(Action::RecoverLocalBackup(record.id.clone())).is_err());
        assert_eq!(resume_count(root.path()), 0);
        assert_eq!(fs::read(b.transfer_root.join(&record.id).join("record.json")).unwrap(), before);
        join.join().unwrap(); assert!(requests.try_iter().all(|call| call.starts_with("GET ")));
    }
}

#[test]
fn lost_backup_resume_reply_can_be_recovered_offline_without_resuming_twice() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        (404, "{}".into()),
        deletion_proof(),
    ]);
    let (mut b, record) = completed(root.path(), &url);
    fs::write(root.path().join("lose-resume-reply"), b"").unwrap();
    let failed = finished(
        b.act(Action::RecoverLocalBackup(record.id.clone()))
            .unwrap(),
    );
    assert!(failed.error.is_some());
    assert!(failed.recovered_local_backup && failed.kept_local);
    join.join().unwrap();
    assert_eq!(requests.try_iter().count(), 3);
    b.session = None;
    b.cli = None;
    let recovered = finished(b.act(Action::KeepMoveLocal(record.id.clone())).unwrap());
    assert!(recovered.error.is_none(), "{:?}", recovered.error);
    assert_eq!(resume_count(root.path()), 1);
    let Event::MoveInspected(state) = b
        .continue_move(&record.id, &mut |_| panic!("must never continue in cloud"))
        .unwrap()
    else {
        panic!("local inspection")
    };
    assert!(state.continuation.is_none());
    assert_eq!(state.local, "Running locally");
    assert!(
        state
            .detail
            .contains("later cloud changes are not included")
    );
}

#[test]
fn backup_recovery_refuses_replaced_sources_and_changed_guest_identity() {
    for changed_before in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let (url, _, join) = server(vec![
            (200, identity("t-team")),
            (404, "{}".into()),
            deletion_proof(),
        ]);
        let (mut b, record) = completed(root.path(), &url);
        if changed_before {
            let path = root.path().join("status.json");
            let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            value["created_at"] = json!(99);
            fs::write(path, value.to_string()).unwrap();
            assert!(
                b.act(Action::RecoverLocalBackup(record.id.clone()))
                    .is_err()
            );
            assert_eq!(resume_count(root.path()), 0);
        } else {
            fs::write(
                root.path().join("boot-id"),
                "11111111-1111-1111-1111-111111111111",
            )
            .unwrap();
            let recovered = finished(
                b.act(Action::RecoverLocalBackup(record.id.clone()))
                    .unwrap(),
            );
            assert!(
                recovered
                    .error
                    .unwrap()
                    .contains("different guest identity")
            );
            assert_ne!(recovered.stage, "Running locally");
        }
        join.join().unwrap();
    }
}

#[test]
fn backup_recovery_requires_positive_deletion_proof_before_any_local_mutation() {
    for (status, body) in [
        (
            200,
            json!({"machineId":"mach-owned","executionGone":false}).to_string(),
        ),
        (
            200,
            json!({"machineId":"other","executionGone":true}).to_string(),
        ),
        (200, json!({"machineId":"mach-owned"}).to_string()),
        (404, "{}".into()),
        (403, "{}".into()),
        (503, "{}".into()),
    ] {
        for inspect in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let mut replies = vec![(200, identity("t-team")), (404, "{}".into())];
            if inspect {
                replies.push((404, "{}".into()));
            }
            replies.push((status, body.clone()));
            let (url, requests, join) = server(replies);
            let (mut b, record) = completed(root.path(), &url);
            let path = b.transfer_root.join(&record.id).join("record.json");
            let before = fs::read(&path).unwrap();
            if inspect {
                let Event::MoveInspected(review) = b.inspect_move(&record.id).unwrap() else {
                    panic!("inspection")
                };
                assert!(!review.can_recover_local_backup, "{status}: {body}");
            } else {
                assert!(
                    b.act(Action::RecoverLocalBackup(record.id.clone()))
                        .is_err(),
                    "{status}: {body}"
                );
            }
            assert_eq!(resume_count(root.path()), 0);
            assert_eq!(fs::read(path).unwrap(), before);
            join.join().unwrap();
            let calls: Vec<_> = requests.try_iter().collect();
            assert!(
                calls
                    .last()
                    .unwrap()
                    .starts_with("GET /v1/machines/mach-owned/deletion ")
            );
            assert!(calls.iter().all(|call| call.starts_with("GET ")));
        }
    }
}
