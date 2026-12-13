use super::*;
use crate::{
    app_gateway::{
        AppName,
        discovery::{App, Snapshot},
        session::State,
    },
    container_details::ContainerDetails,
};
use serde_json::json;
use std::sync::Arc;

fn details() -> ContainerDetails {
    ContainerDetails::parse(&serde_json::to_vec(&json!({
        "Id":"a".repeat(64), "Name":"/web", "State":{"Status":"running","StartedAt":"generation-2"},
        "Config":{"Image":"test", "Env":["SECRET=private-value"],"Labels":{"private":"hidden-value"}},
        "NetworkSettings":{"Ports":{"8080/tcp":[{"HostIp":"127.0.0.1","HostPort":"18080"}]}},
    })).unwrap()).unwrap()
}
fn app(name: &str, details: &ContainerDetails) -> App {
    App {
        name: AppName::parse(name).unwrap(),
        container: details.id.clone(),
        started_at: details.started_at.clone(),
        port: 8080,
    }
}
fn state(apps: Vec<App>) -> State {
    State {
        snapshot: Arc::new(Snapshot {
            apps,
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn inspect_returns_current_process_addresses_and_preserves_safe_published_ports() {
    let details = details();
    let current = app("web.smol.localhost", &details);
    let snapshot = state(vec![
        app("web.project.smol.localhost", &details),
        App {
            started_at: "generation-1".into(),
            ..current.clone()
        },
        App {
            container: "b".repeat(64),
            ..current.clone()
        },
        current,
    ]);
    let response =
        crate::agents::container_inspect(&details, Access::from_session(&details, Some(&snapshot)));
    assert_eq!(response["app_access"]["status"], "ready");
    let urls = response["app_access"]["urls"].as_array().unwrap();
    assert_eq!(urls.len(), 2);
    assert_eq!(
        urls[0],
        json!({"url":"https://web.smol.localhost/","container_port":8080,"primary":true})
    );
    assert_eq!(urls[1]["primary"], false);
    assert_eq!(response["ports"][0]["url"], "http://127.0.0.1:18080/");
    assert_eq!(response["started_at"], "generation-2");
    let text = response.to_string();
    for secret in [
        "private-value",
        "hidden-value",
        "generation-1",
        &"b".repeat(64),
    ] {
        assert!(!text.contains(secret));
    }
}

#[test]
fn stopped_paused_restarted_and_unknown_generations_never_advertise_old_routes() {
    let mut details = details();
    let snapshot = state(vec![app("web.smol.localhost", &details)]);
    for (state, status) in [
        ("paused", Status::ContainerPaused),
        ("exited", Status::ContainerStopped),
    ] {
        details.state = state.into();
        let access = Access::from_session(&details, Some(&snapshot));
        assert_eq!(access.status, status);
        assert!(access.urls.is_empty());
        let response = crate::agents::container_inspect(&details, access);
        assert!(response["ports"][0]["url"].is_null());
    }
    details.state = "running".into();
    for generation in ["generation-3", ""] {
        details.started_at = generation.into();
        assert!(
            Access::from_session(&details, Some(&snapshot))
                .urls
                .is_empty()
        );
    }
    let empty = state(vec![app("web.smol.localhost", &details)]);
    assert!(Access::from_session(&details, Some(&empty)).urls.is_empty());
}

#[test]
fn discovery_and_failure_states_do_not_fabricate_an_address() {
    let details = details();
    assert_eq!(
        Access::from_session(&details, None).status,
        Status::Discovering
    );
    let mut snapshot = state(vec![]);
    assert_eq!(
        Access::from_session(&details, Some(&snapshot)).status,
        Status::NoWebApp
    );
    snapshot.refreshing = true;
    let access = Access::from_session(&details, Some(&snapshot));
    assert_eq!(access.status, Status::Discovering);
    assert!(access.refreshing);
    snapshot.snapshot = Arc::new(Snapshot {
        apps: vec![app("web.smol.localhost", &details)],
        ..Default::default()
    });
    assert_eq!(
        Access::from_session(&details, Some(&snapshot)).status,
        Status::Ready
    );
    snapshot.problem = Some("Engine connection lost".into());
    let access = Access::from_session(&details, Some(&snapshot));
    assert_eq!(access.status, Status::Failed);
    assert!(access.urls.is_empty());
    assert_eq!(access.message.as_deref(), Some("Engine connection lost"));
    snapshot.problem = None;
    snapshot.snapshot = Arc::new(Snapshot {
        unavailable: [(details.id.clone(), "Port selection is invalid".into())].into(),
        ..Default::default()
    });
    let access = Access::from_session(&details, Some(&snapshot));
    assert_eq!(access.status, Status::Failed);
    assert_eq!(access.message.as_deref(), Some("Port selection is invalid"));
}

#[test]
fn a_port_the_engine_skipped_carries_its_reason_instead_of_a_url() {
    let mut details = ContainerDetails::parse(&serde_json::to_vec(&json!({
        "Id":"a".repeat(64), "Name":"/web", "State":{"Status":"running","StartedAt":"generation-2"},
        "Config":{"Image":"test"},
        "NetworkSettings":{"Ports":{
            "8080/tcp":[{"HostIp":"127.0.0.1","HostPort":"18080"}],
            "9090/tcp":[{"HostIp":"127.0.0.1","HostPort":"18090"}]}},
    })).unwrap()).unwrap();
    let reason = "host port unavailable: Address already in use (os error 48)";
    details.skipped_ports = vec![(18080, reason.into())];
    // A URL for a port another program holds would send the agent to that program.
    let response = crate::agents::container_inspect(&details, Access::from_session(&details, None));
    assert_eq!(
        response["ports"],
        json!([
            {"container":"8080/tcp","host_ip":"127.0.0.1","host_port":"18080","url":null,"skipped":reason},
            {"container":"9090/tcp","host_ip":"127.0.0.1","host_port":"18090","url":"http://127.0.0.1:18090/"},
        ])
    );
}
