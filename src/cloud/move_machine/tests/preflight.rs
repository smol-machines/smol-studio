use super::*;

#[test]
fn unsupported_cloud_keeps_local_work_and_bookmarks_live_before_review_or_move() {
    for reply in [
        (404, "old cloud".to_owned()),
        (
            405,
            r#"{"code":"method_not_allowed","detail":"Method Not Allowed"}"#.to_owned(),
        ),
        (501, "not implemented".to_owned()),
        (403, "account access denied".to_owned()),
        (
            503,
            json!({"detail":"no compatible worker","code":"unavailable"}).to_string(),
        ),
        (200, r#"{"supported":false}"#.to_owned()),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (upstream, app_requests, app_join) =
            server(vec![(200, "before".into()), (200, "after".into())]);
        let port = reqwest::Url::parse(&upstream).unwrap().port().unwrap();
        let (url, requests, join) = server(vec![
            (200, identity("t-team")),
            reply.clone(),
            (200, identity("t-team")),
            reply.clone(),
        ]);
        let plan = fixture(root.path(), &url);
        let original = fs::read(root.path().join("status.json")).unwrap();
        let mut b = backend(&url);
        b.transfer_root = root.path().join("journal");
        let resource = crate::app_routes::Resource::local(&plan.runtime, "dev", 42).unwrap();
        let bookmark = b.apps().unwrap().local(&resource, 8080, port, 17).unwrap();
        let parsed = reqwest::Url::parse(&bookmark).unwrap();
        let http = reqwest::blocking::Client::builder()
            .no_proxy()
            .resolve(parsed.host_str().unwrap(), "127.0.0.1:0".parse().unwrap())
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        assert_eq!(
            http.get(&bookmark).send().unwrap().text().unwrap(),
            "before"
        );
        let prepared = b
            .prepare_move(plan.runtime.clone(), "dev".into(), Some("t-team".into()))
            .err()
            .unwrap();
        let moved = b
            .move_machine(plan, &mut |_| panic!("must not start transfer"))
            .err()
            .unwrap();
        for message in [prepared, moved] {
            assert!(message.contains("has not been paused"));
            assert_eq!(
                message.contains("cannot accept this move right now.")
                    && message.contains("Cloud said: no compatible worker."),
                reply.0 == 503,
                "{message}"
            );
            assert_eq!(
                message.contains("after the cloud service is updated"),
                matches!(reply.0, 404 | 405 | 501),
                "wrong recovery advice for HTTP {}: {message}",
                reply.0,
            );
            if reply.0 != 200 {
                assert!(message.contains(&status_error(reply.0)));
            }
        }
        assert!(!b.transfer_root.exists());
        assert_eq!(fs::read(root.path().join("status.json")).unwrap(), original);
        let apps = b.apps().unwrap().saved_apps();
        assert_eq!(apps[0].url, bookmark);
        assert!(!apps[0].held);
        assert_eq!(http.get(&bookmark).send().unwrap().text().unwrap(), "after");
        assert!(
            fs::read_to_string(root.path().join("commands"))
                .unwrap()
                .lines()
                .all(|c| matches!(c, "status" | "checkpoint-requirements"))
        );
        join.join().unwrap();
        app_join.join().unwrap();
        let rows: Vec<_> = requests.try_iter().collect();
        requests_scoped(&rows);
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|r| is_read_request(r)));
        assert_eq!(app_requests.try_iter().count(), 2);
    }
}

#[test]
fn compatibility_is_rechecked_after_review_without_pausing_the_source() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        format_supported(),
        (200, identity("t-team")),
        (503, "worker unavailable".into()),
    ]);
    let fixture = fixture(root.path(), &url);
    let mut b = backend(&url);
    b.transfer_root = root.path().join("journal");
    let Event::MovePrepared(plan) = b
        .prepare_move(fixture.runtime, "dev".into(), Some("t-team".into()))
        .unwrap()
    else {
        panic!("review missing")
    };
    assert!(
        b.move_machine(*plan, &mut |_| panic!("must stay local"))
            .is_err()
    );
    assert!(!b.transfer_root.exists());
    assert!(
        !fs::read_to_string(root.path().join("commands"))
            .unwrap()
            .lines()
            .any(|c| c == "pause")
    );
    join.join().unwrap();
    assert_eq!(requests.try_iter().count(), 4);
}

#[test]
fn cancelled_or_changed_execution_during_preflight_never_pauses_or_holds_apps() {
    for cancelling in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let req_path = root.path().join("requirements.json");
        let token = smol_cloud::blocking::StreamCancel::new();
        let cancel = token.clone();
        let (url, requests, join) = server_with(
            vec![(200, identity("t-team")), format_supported()],
            move |request, body| {
                if request.starts_with("POST /v1/checkpoints/check-format ") {
                    if cancelling {
                        cancel.cancel();
                    } else {
                        let mut req: Value =
                            serde_json::from_slice(&fs::read(&req_path).unwrap()).unwrap();
                        req["pid_start_time"] = json!(99999);
                        fs::write(&req_path, req.to_string()).unwrap();
                    }
                }
                body.to_owned()
            },
        );
        let plan = fixture(root.path(), &url);
        let mut b = backend(&url);
        b.transfer_root = root.path().join("journal");
        let resource = crate::app_routes::Resource::local(&plan.runtime, "dev", 42).unwrap();
        b.apps().unwrap().local(&resource, 8080, 18080, 17).unwrap();
        assert!(
            b.move_machine_cancellable(
                plan,
                &mut |_| panic!("no transfer"),
                &mut |_, _| {},
                &token
            )
            .is_err()
        );
        assert!(!b.transfer_root.exists());
        assert!(!b.apps().unwrap().saved_apps()[0].held);
        assert!(
            !fs::read_to_string(root.path().join("commands"))
                .unwrap()
                .lines()
                .any(|c| c == "pause")
        );
        join.join().unwrap();
        assert_eq!(requests.try_iter().count(), 2);
    }
}

#[test]
fn process_change_after_preflight_is_caught_before_app_hold_or_pause() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, join) = server(vec![
        (200, identity("t-team")),
        format_supported(),
        (200, "[]".into()),
    ]);
    let plan = fixture(root.path(), &url);
    let mut b = backend(&url);
    b.transfer_root = root.path().join("journal");
    let path = root.path().join("requirements.json");
    b.transfer_started = Some(Box::new(move |_, _| {
        let mut req: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        req["pid_start_time"] = json!(98765);
        fs::write(&path, req.to_string()).unwrap();
    }));
    let resource = crate::app_routes::Resource::local(&plan.runtime, "dev", 42).unwrap();
    b.apps().unwrap().local(&resource, 8080, 18080, 17).unwrap();
    let record = finished(b.move_machine(plan, &mut |_| {}).unwrap());
    assert!(record.error.unwrap().contains("changed before pausing"));
    assert!(record.checkpoint_file.is_none() && record.machine_id.is_none());
    assert!(!b.apps().unwrap().saved_apps()[0].held);
    assert!(
        !fs::read_to_string(root.path().join("commands"))
            .unwrap()
            .lines()
            .any(|c| c == "pause")
    );
    join.join().unwrap();
    assert_eq!(requests.try_iter().count(), 3);
}

#[test]
fn unknown_process_incarnation_is_refused_before_a_cloud_probe() {
    for start in [Value::Null, json!(0)] {
        let root = tempfile::tempdir().unwrap();
        let (url, requests, join) = server(vec![(200, identity("t-team"))]);
        let plan = fixture(root.path(), &url);
        let path = root.path().join("requirements.json");
        let mut requirements: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        requirements["pid_start_time"] = start;
        fs::write(path, requirements.to_string()).unwrap();
        let mut b = backend(&url);
        b.transfer_root = root.path().join("journal");
        assert!(
            b.prepare_move(plan.runtime, "dev".into(), Some("t-team".into()))
                .err()
                .unwrap()
                .contains("has not been paused")
        );
        assert!(!b.transfer_root.exists());
        assert!(
            !fs::read_to_string(root.path().join("commands"))
                .unwrap()
                .lines()
                .any(|c| c == "pause")
        );
        join.join().unwrap();
        let rows: Vec<_> = requests.try_iter().collect();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].starts_with("GET /v1/me "));
    }
}
