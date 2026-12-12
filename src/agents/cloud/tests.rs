use super::*;

fn snapshot(state: &str, ready: bool) -> Snapshot {
    Snapshot {
        identity: Some(serde_json::from_value(json!({"subject":"test-user","tenantId":"t-one","tenantStatus":"active","scopes":["machine:read","machine:create","machine:exec","machine:delete"]})).unwrap()),
        machines: vec![serde_json::from_value(json!({"id":"m-one","name":"app","state":state,"ready":ready,"ports":[{"port":8080}],"env":{"SECRET":"must-not-leak"},"labels":{"private":"must-not-leak"}})).unwrap()],
        ..Default::default()
    }
}
fn selected(action: &str) -> Cloud {
    parse(
        "studio_cloud_machine",
        json!({"account":"t-one","id":"m-one","action":action}),
    )
    .unwrap()
}

#[test]
fn protects_account_scope_permissions_and_machine_state() {
    let mut current = snapshot("stopped", false);
    assert!(selected("start").prepare(&current).unwrap().is_some());
    assert!(selected("stop").prepare(&current).is_err());
    let another = parse(
        "studio_cloud_machine",
        json!({"account":"t-other","id":"m-one","action":"delete"}),
    )
    .unwrap();
    assert!(
        another
            .prepare(&current)
            .err()
            .unwrap()
            .contains("account changed")
    );
    current.identity.as_mut().unwrap().scopes = vec!["machine:read".into()];
    assert!(
        selected("delete")
            .prepare(&current)
            .err()
            .unwrap()
            .contains("machine:delete")
    );
    assert!(selected("inspect").prepare(&current).unwrap().is_none());
    current.identity.as_mut().unwrap().tenant_status = Some("suspended".into());
    assert!(Cloud::List.prepare(&current).is_err());
    current = snapshot("running", true);
    assert!(selected("delete").prepare(&current).is_err());
    current = snapshot("starting", false);
    assert!(selected("delete").prepare(&current).is_err());
    current.machines.clear();
    assert!(
        selected("logs")
            .prepare(&current)
            .err()
            .unwrap()
            .contains("not in the selected account")
    );
}

#[test]
fn exact_account_is_carried_even_when_the_desktop_selected_personal() {
    let Some(cloud::Action::Machine {
        tenant,
        id,
        action: cloud::MachineAction::Start,
    }) = selected("start")
        .prepare(&snapshot("stopped", false))
        .unwrap()
    else {
        panic!("expected machine action")
    };
    assert_eq!(tenant.as_deref(), Some("t-one"));
    assert_eq!(id, "m-one");
    let output = Cloud::List.inventory(&snapshot("started", false), None);
    assert_eq!(output["account"], "t-one");
    assert_eq!(output["machines"][0]["ready"], false);
    assert!(!output.to_string().contains("must-not-leak"));
    assert!(output["machines"][0].get("env").is_none());
}

#[test]
fn rejects_unscoped_or_invalid_arguments_and_unpublished_apps() {
    for value in [
        json!({"id":"m-one","action":"delete"}),
        json!({"account":"t-one","id":"../m","action":"delete"}),
        json!({"account":"t-one","id":"m-one","action":"inspect","command":"echo secret"}),
        json!({"account":"t-one","id":"m-one","action":"exec","command":" "}),
        json!({"account":"t-one","id":"m-one","action":"app_url","port":0}),
    ] {
        assert!(parse("studio_cloud_machine", value).is_err());
    }
    let app = parse(
        "studio_cloud_machine",
        json!({"account":"t-one","id":"m-one","action":"app_url","port":8080}),
    )
    .unwrap();
    assert_eq!(
        app.prepare(&snapshot("started", false)).err().as_deref(),
        Some("Cannot get the app URL of a cloud machine in state started (ready: false).")
    );
    assert!(app.prepare(&snapshot("stopped", true)).is_err());
    let mut current = snapshot("started", true);
    assert!(matches!(
        app.prepare(&current).unwrap(),
        Some(cloud::Action::OpenApp { .. })
    ));
    current.machines[0].ports.clear();
    assert!(
        app.prepare(&current)
            .err()
            .unwrap()
            .contains("not published")
    );
}

#[test]
fn creation_uses_the_same_request_and_validation_as_the_desktop() {
    let op = parse(
        "studio_create_cloud_machine",
        json!({"account":"t-one","name":"new-app","image":"alpine:3.22","ports":[80,443]}),
    )
    .unwrap();
    let Some(cloud::Action::Create { tenant, request }) =
        op.prepare(&snapshot("stopped", false)).unwrap()
    else {
        panic!("expected create")
    };
    assert_eq!(tenant.as_deref(), Some("t-one"));
    let request = serde_json::to_value(request).unwrap();
    assert_eq!(request["resources"]["cpus"], 2);
    assert_eq!(request["resources"]["memoryMb"], 2048);
    assert_eq!(request["network"]["mode"], "open");
    assert_eq!(request["ports"], json!([{"port":80},{"port":443}]));
    assert!(
        parse(
            "studio_create_cloud_machine",
            json!({"account":"t-one","name":"new-app","image":"./local.tar"})
        )
        .is_err()
    );
    assert!(
        parse(
            "studio_create_cloud_machine",
            json!({"account":"t-one","name":"new-app","image":"alpine","ports":[80,80]})
        )
        .is_err()
    );
    assert!(
        parse(
            "studio_create_cloud_machine",
            json!({"account":"t-one","name":"app","image":"alpine"})
        )
        .unwrap()
        .prepare(&snapshot("stopped", false))
        .is_err()
    );
}

#[test]
fn a_started_machine_runs_commands_before_its_published_port_answers() {
    let current = snapshot("started", false);
    let run = parse(
        "studio_cloud_machine",
        json!({"account":"t-one","id":"m-one","action":"exec","command":"./serve"}),
    )
    .unwrap();
    assert!(run.prepare(&current).unwrap().is_some());
    let url = parse(
        "studio_cloud_machine",
        json!({"account":"t-one","id":"m-one","action":"app_url","port":8080}),
    )
    .unwrap();
    assert!(
        url.prepare(&current)
            .err()
            .unwrap()
            .contains("ready: false")
    );
    assert!(run.prepare(&snapshot("stopped", false)).is_err());
}
