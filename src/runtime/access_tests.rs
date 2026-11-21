use super::*;
use crate::{machine_access::Credential, model::NewMachine};

#[test]
fn credential_arguments_contain_only_references_and_an_exact_host() {
    let runtime = Runtime {
        executable: "smol".into(),
        state_dir: None,
    };
    let mut draft = NewMachine {
        name: "access-test".into(),
        credentials: vec![Credential {
            variable: "API_TOKEN".into(),
            host: "api.example.com".into(),
        }],
        ..Default::default()
    };
    let args = runtime.args(&Operation::Create(draft.clone())).unwrap();
    assert!(args.starts_with(&["_engine".into(), "machine".into(), "create".into()]));
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--credential", "API_TOKEN=API_TOKEN@api.example.com"])
    );
    draft.credentials[0].host = "example.com:body".into();
    assert!(runtime.args(&Operation::Create(draft)).is_err());
    let op = Operation::SecretExec {
        name: "access-test".into(),
        command: "true".into(),
        variable: "API_TOKEN".into(),
        file: String::new(),
    };
    let args = runtime.args(&op).unwrap();
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--secret-env", "API_TOKEN=API_TOKEN"])
    );
}

#[cfg(unix)]
#[test]
#[ignore = "needs the bundled runtime, virtualization and SMOL_STUDIO_TEST_CLI"]
fn live_machine_access() {
    use crate::{machine_access::Access, model::SharedFolder};
    if std::env::var("STUDIO_ACCESS_FIXTURE").as_deref() != Ok("rotated-fixture") {
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "runtime::access_tests::live_machine_access",
                "--ignored",
            ])
            .env("STUDIO_ACCESS_FIXTURE", "rotated-fixture")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let runtime = Runtime {
        executable: std::env::var_os("SMOL_STUDIO_TEST_CLI").unwrap().into(),
        state_dir: Some(dir.path().join("state")),
    };
    let stop = AtomicBool::new(false);
    let name = format!("studio-access-{}", std::process::id());
    let token = dir.path().join("token");
    std::fs::write(&token, "studio-secret-fixture").unwrap();
    let source = dir.path().join("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("marker"), "shared").unwrap();
    let run = |op| runtime.execute(&op, &stop);
    run(Operation::Create(NewMachine {
        name: name.clone(),
        cpus: 1,
        memory_mib: 512,
        credentials: vec![Credential {
            variable: "STUDIO_ACCESS_FIXTURE".into(),
            host: "example.com".into(),
        }],
        ..Default::default()
    }))
    .unwrap();
    let check = || -> Result<(), String> {
        run(Operation::Start(name.clone()))?;
        let access = |action| {
            run(Operation::Access {
                name: name.clone(),
                action,
            })
        };
        access(Access::Share(SharedFolder {
            host: source.display().to_string(),
            guest: "/mnt/shared".into(),
            read_only: true,
        }))?;
        let Payload::LiveFolders { folders, .. } = access(Access::Folders)? else {
            return Err("folder list missing".into());
        };
        if !folders
            .iter()
            .any(|f| f.target == "/mnt/shared" && f.read_only)
        {
            return Err("read-only share missing".into());
        }
        let command = r#"test "$(cat /mnt/shared/marker)" = shared &&
            ! touch /mnt/shared/forbidden 2>/dev/null &&
            test -n "$STUDIO_ACCESS_FIXTURE" &&
            test "$STUDIO_ACCESS_FIXTURE" != rotated-fixture"#;
        let Payload::Output { text, .. } = run(Operation::ConsoleExec {
            name: name.clone(),
            command: command.into(),
        })?
        else {
            return Err("guest output missing".into());
        };
        if !text.ends_with("Exit status: 0") {
            return Err(text);
        }
        access(Access::Unshare("/mnt/shared".into()))?;
        let Payload::LiveFolders { folders, .. } = access(Access::Folders)? else {
            return Err("folder list missing".into());
        };
        if !folders.is_empty() {
            return Err("share still mounted".into());
        }
        access(Access::RefreshCredentials)?;
        let Payload::Output { text, .. } = run(Operation::SecretExec {
            name: name.clone(),
            command: "echo \"$ONCE\"; test \"$ONCE\" = studio-secret-fixture".into(),
            variable: "ONCE".into(),
            file: token.display().to_string(),
        })?
        else {
            return Err("missing exit status".into());
        };
        if !text.starts_with("Exit status: 0 ") || text.contains("studio-secret-fixture") {
            return Err("secret command result was not isolated".into());
        }
        Ok(())
    };
    let outcome = check();
    let _ = run(Operation::Stop(name.clone()));
    run(Operation::Delete(name)).unwrap();
    outcome.unwrap();
}
