use super::*;
use std::{fs, os::unix::fs::PermissionsExt};

mod isolation;

#[test]
fn opening_a_local_app_verifies_the_current_public_cli_identity_and_keeps_its_url() {
    let root = tempfile::tempdir().unwrap();
    let cli = root.path().join("smol");
    let profile = json!({"name":"dev","state":"running","pid":42,"created_at":17,"cpus":1,"memory_mib":512,"network":true,"storage_gb":1,"overlay_gb":1,"mounts":0,"ports":1,"shared_folders":[],"port_mappings":[{"host":12345,"guest":3000,"protocol":"tcp"}]});
    crate::test_support::write_executable(&cli, format!("#!/bin/sh\n[ \"$1 $2 $3 $4 $5 $6\" = \"machine status --local --name dev --json\" ] || exit 91\nprintf '%s\\n' '{profile}'\n")).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o755)).unwrap();
    let mut backend = crate::cloud::tests::backend("https://cloud.example.invalid");
    backend.transfer_root = root.path().join("transfers");
    backend.session = None;
    backend.cli = None;
    let runtime = crate::runtime::Runtime {
        executable: cli,
        state_dir: None,
    };
    let request = AppRequest::Local {
        runtime: runtime.clone(),
        name: "dev".into(),
        pid: Some(42),
        guest: 3000,
    };
    let Event::AppOpened { url, copy, .. } = backend.open_app(request.clone(), true).unwrap()
    else {
        panic!("missing address")
    };
    assert!(copy);
    assert!(url.starts_with("http://smol-"));
    assert!(url.contains(".localhost:"));
    let Event::AppOpened { url: again, .. } = backend.open_app(request, false).unwrap() else {
        panic!("missing address")
    };
    assert_eq!(url, again);
    assert!(
        backend
            .open_app(
                AppRequest::Local {
                    runtime: runtime.clone(),
                    name: "dev".into(),
                    pid: Some(43),
                    guest: 3000
                },
                false
            )
            .is_err()
    );
    assert!(
        backend
            .open_app(
                AppRequest::Local {
                    runtime,
                    name: "dev".into(),
                    pid: Some(42),
                    guest: 3001
                },
                false
            )
            .is_err()
    );
    let stored = fs::read_to_string(root.path().join("app-routes.json")).unwrap();
    assert!(!stored.contains("test-access"));
    assert!(!stored.contains("test-refresh"));
}

#[test]
fn opening_a_cloud_app_requires_the_selected_account_and_exec_permission() {
    let root = tempfile::tempdir().unwrap();
    let (url, requests, worker) = crate::cloud::tests::server(vec![
        (200, json!({"subject":"user","tenantId":"owner","tenantStatus":"active","scopes":["machine:read","machine:exec"]}).to_string()),
        (200, json!({"id":"machine-owned","state":"started","ready":true,"ports":[{"port":3000}]}).to_string()),
        (200, json!({"subject":"user","tenantId":"other","tenantStatus":"active","scopes":["*"]}).to_string()),
        (200, json!({"subject":"user","tenantId":"owner","tenantStatus":"active","scopes":["machine:read"]}).to_string()),
    ]);
    let mut backend = crate::cloud::tests::backend(&url);
    backend.transfer_root = root.path().join("transfers");
    let request = AppRequest::Cloud {
        tenant: Some("owner".into()),
        id: "machine-owned".into(),
        guest: 3000,
    };
    let Event::AppOpened { url, .. } = backend.open_app(request.clone(), true).unwrap() else {
        panic!("missing address")
    };
    assert!(url.contains(".localhost:"));
    assert!(backend.open_app(request.clone(), true).is_err());
    assert!(backend.open_app(request, true).is_err());
    worker.join().unwrap();
    let rows: Vec<_> = requests.try_iter().collect();
    assert_eq!(rows.len(), 4);
    assert!(
        rows.iter()
            .all(|r| r.to_ascii_lowercase().contains("smol-tenant: owner"))
    );
    assert!(rows[1].starts_with("GET /v1/machines/machine-owned "));
    let stored = fs::read_to_string(root.path().join("app-routes.json")).unwrap();
    assert!(!stored.contains("test-access"));
    assert!(!stored.contains("test-refresh"));
}
