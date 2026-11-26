use super::*;
struct Fixture {
    _root: tempfile::TempDir,
    config: PathBuf,
    source: PathBuf,
    destination: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config.json");
        fs::write(&config, br#"{"credsStore":"desktop","currentContext":"orbstack","credHelpers":{"custom.invalid":"custom"},"auths":{"untouched.invalid":{"auth":"opaque-fixture"}},"future":{"keep":true}}"#).unwrap();
        let name = if cfg!(windows) {
            "helper.exe"
        } else {
            "helper"
        };
        let compiled = root.path().join(name);
        let result = std::process::Command::new("rustc")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/registry_helper.rs"))
            .arg("-o")
            .arg(&compiled)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "fixture compiler failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let mut paths = Vec::new();
        for role in ["source", "destination"] {
            let dir = root.path().join(role);
            fs::create_dir(&dir).unwrap();
            let path = dir.join(name);
            // A parallel fork can inherit a writable file descriptor and make exec fail with ETXTBSY.
            // Link the finished compiler output so the test process never opens the executable for writing.
            fs::hard_link(&compiled, &path).unwrap();
            fs::write(
                dir.join("list.json"),
                if role == "source" {
                    r#"{"registry.invalid":"fixture-user","custom.invalid":"other"}"#
                } else {
                    "{}"
                },
            )
            .unwrap();
            fs::write(
                dir.join("stored-list.json"),
                r#"{"registry.invalid":"fixture-user"}"#,
            )
            .unwrap();
            if role == "source" {
                fs::write(
                    dir.join("credential.json"),
                    r#"{"Username":"fixture-user","Secret":"fixture-secret"}"#,
                )
                .unwrap();
            }
            paths.push(path);
        }
        Self {
            _root: root,
            config,
            source: paths.remove(0),
            destination: paths.remove(0),
        }
    }
    fn plan(&self) -> Plan {
        review_with(
            &self.config,
            &self.source,
            &self.destination,
            "fixture-native",
            &AtomicBool::new(false),
        )
        .unwrap()
    }
    fn apply(&self, plan: &Plan) -> Result<String, String> {
        apply(plan, &AtomicBool::new(false))
    }
    fn target(&self, name: &str) -> PathBuf {
        self.destination.parent().unwrap().join(name)
    }
}
#[test]
fn copies_and_verifies_before_switching_and_preserves_other_settings() {
    let f = Fixture::new();
    let plan = f.plan();
    assert_eq!(
        plan.registries,
        [Registry {
            server: "registry.invalid".into(),
            source_server: "registry.invalid".into(),
            username: "fixture-user".into()
        }]
    );
    assert!(!format!("{plan:?}").contains("fixture-secret"));
    let before = Config::read(&f.config).unwrap().value;
    assert!(f.apply(&plan).unwrap().contains("1 registry"));
    let mut expected = before;
    expected["credsStore"] = "fixture-native".into();
    assert_eq!(Config::read(&f.config).unwrap().value, expected);
    assert!(get(&f.source, "registry.invalid", &AtomicBool::new(false)).is_ok());
    assert!(get(&f.destination, "registry.invalid", &AtomicBool::new(false)).is_ok());
}
#[test]
fn different_destination_credentials_are_preserved() {
    let f = Fixture::new();
    let plan = f.plan();
    let before = fs::read(&f.config).unwrap();
    fs::copy(f.target("stored-list.json"), f.target("list.json")).unwrap();
    fs::write(
        f.target("credential.json"),
        r#"{"Username":"fixture-user","Secret":"another-secret"}"#,
    )
    .unwrap();
    let saved = fs::read(f.target("credential.json")).unwrap();
    assert!(f.apply(&plan).unwrap_err().contains("different sign-in"));
    assert_eq!(fs::read(&f.config).unwrap(), before);
    assert_eq!(fs::read(f.target("credential.json")).unwrap(), saved);
}
#[test]
fn identical_native_credentials_do_not_get_rewritten() {
    let f = Fixture::new();
    let plan = f.plan();
    fs::copy(f.target("stored-list.json"), f.target("list.json")).unwrap();
    fs::copy(
        f.source.parent().unwrap().join("credential.json"),
        f.target("credential.json"),
    )
    .unwrap();
    fs::write(f.target("fail-store"), b"").unwrap();
    f.apply(&plan).unwrap();
}

#[test]
fn native_alias_cannot_hide_a_conflicting_signin() {
    let f = Fixture::new();
    let plan = f.plan();
    let before = fs::read(&f.config).unwrap();
    fs::write(
        f.target("list.json"),
        br#"{"https://registry.invalid":"different-user"}"#,
    )
    .unwrap();
    fs::write(
        f.target("credential.json"),
        br#"{"Username":"different-user","Secret":"different-secret"}"#,
    )
    .unwrap();
    fs::write(f.target("expected-get"), "registry.invalid").unwrap();
    let saved = fs::read(f.target("credential.json")).unwrap();
    assert!(f.apply(&plan).unwrap_err().contains("different sign-in"));
    assert_eq!(fs::read(&f.config).unwrap(), before);
    assert_eq!(fs::read(f.target("credential.json")).unwrap(), saved);
}

#[test]
fn denied_native_lookup_is_never_treated_as_an_empty_store() {
    let f = Fixture::new();
    let plan = f.plan();
    let before = fs::read(&f.config).unwrap();
    fs::write(f.target("fail-get"), b"").unwrap();
    let error = f.apply(&plan).unwrap_err();
    assert!(!error.contains("fixture-secret"));
    assert_eq!(fs::read(&f.config).unwrap(), before);
    assert!(!f.target("credential.json").exists());
}

#[test]
fn source_url_is_read_exactly_and_stored_under_dockers_registry_key() {
    let f = Fixture::new();
    let source = f.source.parent().unwrap();
    fs::write(
        source.join("list.json"),
        br#"{"https://registry.invalid:443/":"fixture-user"}"#,
    )
    .unwrap();
    fs::write(source.join("expected-get"), "https://registry.invalid:443/").unwrap();
    fs::write(f.target("expected-get"), "registry.invalid:443").unwrap();
    let plan = f.plan();
    assert_eq!(plan.registries[0].server, "registry.invalid:443");
    f.apply(&plan).unwrap();
    let stored: serde_json::Value =
        serde_json::from_slice(&fs::read(f.target("credential.json")).unwrap()).unwrap();
    assert_eq!(stored["ServerURL"], "registry.invalid:443");
}

#[test]
fn source_alias_respects_custom_and_empty_helper_overrides() {
    for helper in ["custom", ""] {
        let f = Fixture::new();
        fs::write(
            f.source.parent().unwrap().join("list.json"),
            br#"{"https://registry.invalid":"fixture-user"}"#,
        )
        .unwrap();
        fs::write(&f.config, serde_json::to_vec(&serde_json::json!({"credsStore":"desktop", "credHelpers":{"registry.invalid":helper}})).unwrap()).unwrap();
        let plan = f.plan();
        assert!(plan.registries.is_empty());
        f.apply(&plan).unwrap();
        assert!(!f.target("credential.json").exists());
        assert_eq!(
            Config::read(&f.config).unwrap().value["credHelpers"]["registry.invalid"],
            helper
        );
    }
}

#[test]
fn duplicate_registry_aliases_require_resolution_before_migration() {
    let f = Fixture::new();
    fs::write(
        f.source.parent().unwrap().join("list.json"),
        br#"{"https://registry.invalid":"one","registry.invalid":"two"}"#,
    )
    .unwrap();
    let error = review_with(
        &f.config,
        &f.source,
        &f.destination,
        "fixture-native",
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert!(error.contains("multiple sign-ins"));
    assert!(!f.target("credential.json").exists());
}

#[test]
fn registry_addresses_preserve_ports_and_docker_hub_identity() {
    for server in [
        "docker.io",
        "index.docker.io",
        "https://index.docker.io/v1/",
        "https://docker.io/",
    ] {
        assert_eq!(registry_key(server).unwrap(), "https://index.docker.io/v1/");
    }
    for (source, expected) in [
        ("https://registry.invalid:443/", "registry.invalid:443"),
        ("http://registry.invalid:80", "registry.invalid:80"),
        ("[::1]:5000", "[::1]:5000"),
        ("registry-1.docker.io", "registry-1.docker.io"),
    ] {
        assert_eq!(registry_key(source).unwrap(), expected);
    }
    for server in [
        "https://user:password@registry.invalid",
        "https://registry.invalid/path",
        "https://registry.invalid?token=value",
        "https://registry.invalid#fragment",
        "file:///tmp/registry",
    ] {
        assert!(registry_key(server).is_err());
    }
}

#[cfg(windows)]
#[test]
fn windows_config_keeps_custom_access_rules() {
    fn access(path: &Path, protect: bool) -> String {
        let script = if protect {
            "$ErrorActionPreference='Stop'; $p=$env:STUDIO_TEST_CONFIG; $a=Get-Acl -LiteralPath $p; $a.SetAccessRuleProtection($true,$false); $id=[System.Security.Principal.WindowsIdentity]::GetCurrent().User; $r=New-Object System.Security.AccessControl.FileSystemAccessRule($id,'FullControl','Allow'); $a.SetAccessRule($r); Set-Acl -LiteralPath $p -AclObject $a; (Get-Acl -LiteralPath $p).Sddl"
        } else {
            "$ErrorActionPreference='Stop'; (Get-Acl -LiteralPath $env:STUDIO_TEST_CONFIG).Sddl"
        };
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            // Cargo can be launched by PowerShell 7; Windows PowerShell must
            // rebuild its own module path instead of loading incompatible PS7 modules.
            .env_remove("PSModulePath")
            .env("STUDIO_TEST_CONFIG", path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "owned ACL fixture failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
    let f = Fixture::new();
    let original = access(&f.config, true);
    assert!(
        original.contains("D:P"),
        "fixture DACL must disable inheritance"
    );
    f.apply(&f.plan()).unwrap();
    assert_eq!(access(&f.config, false), original);
    assert_eq!(
        Config::read(&f.config).unwrap().value["credsStore"],
        "fixture-native"
    );
}
#[test]
fn config_and_registry_changes_require_a_new_review() {
    for changed in ["config", "source"] {
        let f = Fixture::new();
        let plan = f.plan();
        if changed == "config" {
            fs::write(&f.config, br#"{"credsStore":"custom"}"#).unwrap();
        } else {
            fs::write(
                f.source.parent().unwrap().join("list.json"),
                br#"{"new.invalid":"new"}"#,
            )
            .unwrap();
        }
        let before = fs::read(&f.config).unwrap();
        assert!(f.apply(&plan).is_err());
        assert_eq!(fs::read(&f.config).unwrap(), before);
        assert!(!f.target("credential.json").exists());
    }
}
#[test]
fn failed_store_and_failed_verification_keep_original_config() {
    for failure in ["fail-store", "fail-verification"] {
        let f = Fixture::new();
        let plan = f.plan();
        let before = fs::read(&f.config).unwrap();
        fs::write(f.target(failure), b"").unwrap();
        let error = f.apply(&plan).unwrap_err();
        assert!(!error.contains("fixture-secret"));
        assert_eq!(fs::read(&f.config).unwrap(), before);
    }
}
#[test]
fn concurrent_config_change_is_not_overwritten() {
    let f = Fixture::new();
    let plan = f.plan();
    fs::write(f.target("concurrent-path"), f.config.to_str().unwrap()).unwrap();
    let changed = br#"{"credsStore":"custom","currentContext":"new-choice"}"#;
    fs::write(f.target("concurrent-content"), changed).unwrap();
    assert!(f.apply(&plan).is_err());
    assert_eq!(fs::read(&f.config).unwrap(), changed);
}
#[test]
fn cancellation_does_not_publish_new_helper_settings() {
    let f = Fixture::new();
    let plan = f.plan();
    let before = fs::read(&f.config).unwrap();
    assert!(apply(&plan, &AtomicBool::new(true)).is_err());
    assert_eq!(fs::read(&f.config).unwrap(), before);
}
#[cfg(unix)]
#[test]
fn config_symlink_target_and_mode_are_preserved() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let f = Fixture::new();
    let target = f._root.path().join("real-config.json");
    fs::rename(&f.config, &target).unwrap();
    symlink(&target, &f.config).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
    f.apply(&f.plan()).unwrap();
    assert!(f.config.is_symlink());
    assert_eq!(
        fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o640
    );
}
#[test]
fn desktop_overrides_migrate_without_changing_custom_default() {
    let f = Fixture::new();
    fs::write(&f.config, br#"{"credsStore":"custom","credHelpers":{"registry.invalid":"desktop","custom.invalid":"custom"}}"#).unwrap();
    f.apply(&f.plan()).unwrap();
    let value = Config::read(&f.config).unwrap().value;
    assert_eq!(value["credsStore"], "custom");
    assert_eq!(value["credHelpers"]["registry.invalid"], "fixture-native");
    assert_eq!(value["credHelpers"]["custom.invalid"], "custom");
}

#[test]
#[ignore = "requires SMOL_STUDIO_DOCKER_TOOLS; real Docker client with owned helper and API fixtures"]
fn real_docker_client_resolves_migrated_credentials_without_desktop() {
    let tools = PathBuf::from(
        std::env::var_os("SMOL_STUDIO_DOCKER_TOOLS").expect("set SMOL_STUDIO_DOCKER_TOOLS"),
    );
    let f = Fixture::new();
    f.apply(&f.plan()).unwrap();
    let bundle = f._root.path().join("docker-tools");
    let bin = bundle.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let docker_name = if cfg!(windows) {
        "docker.exe"
    } else {
        "docker"
    };
    fs::copy(tools.join("bin").join(docker_name), bin.join(docker_name)).unwrap();
    fs::hard_link(&f.destination, bin.join(helper_name("fixture-native"))).unwrap();
    fs::copy(f.target("credential.json"), bin.join("credential.json")).unwrap();
    fs::remove_file(&f.source).unwrap();
    verify_real_docker_uses_migrated_signin(&bundle, &f.config, "registry.invalid");
}

#[test]
#[ignore = "requires bundled native helper and an unlocked OS credential store; uses only a random owned fixture entry"]
fn native_store_retains_signin_after_source_helper_is_removed() {
    let bundle = PathBuf::from(
        std::env::var_os("SMOL_STUDIO_DOCKER_TOOLS").expect("set SMOL_STUDIO_DOCKER_TOOLS"),
    );
    let destination = bundle.join("bin").join(helper_name(native_store()));
    let stop = AtomicBool::new(false);
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).unwrap();
    let server = format!(
        "smol-studio-test-{}.invalid",
        nonce.iter().map(|b| format!("{b:02x}")).collect::<String>()
    );
    assert!(
        get_optional(&destination, &server, &stop)
            .unwrap()
            .is_none()
    );
    struct Cleanup {
        helper: PathBuf,
        server: String,
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let stop = AtomicBool::new(false);
            if let Ok(c) = get(&self.helper, &self.server, &stop)
                && c.username == "fixture-user"
                && matches!(
                    c.secret.as_str(),
                    "fixture-secret" | "fixture-existing-secret"
                )
            {
                let _ = helper::exchange(
                    &self.helper,
                    "erase",
                    Zeroizing::new(self.server.as_bytes().to_vec()),
                    &stop,
                );
            }
        }
    }
    let cleanup = Cleanup {
        helper: destination.clone(),
        server: server.clone(),
    };
    let f = Fixture::new();
    fs::write(
        &f.config,
        br#"{"credsStore":"desktop","currentContext":"fixture-context"}"#,
    )
    .unwrap();
    fs::write(
        f.source.parent().unwrap().join("list.json"),
        serde_json::to_vec(&BTreeMap::from([(server.clone(), "fixture-user")])).unwrap(),
    )
    .unwrap();
    let plan = review_with(&f.config, &f.source, &destination, native_store(), &stop).unwrap();
    // Real native stores must reject conflicting existing credentials too;
    // on macOS, the https list spelling aliases Docker's bare registry lookup.
    let existing = Credential {
        server: if cfg!(target_os = "macos") {
            format!("https://{server}")
        } else {
            server.clone()
        },
        username: "fixture-user".into(),
        secret: "fixture-existing-secret".into(),
    };
    helper::exchange(
        &destination,
        "store",
        Zeroizing::new(serde_json::to_vec(&existing).unwrap()),
        &stop,
    )
    .unwrap();
    let original_config = fs::read(&f.config).unwrap();
    assert!(
        apply(&plan, &stop)
            .unwrap_err()
            .contains("different sign-in")
    );
    assert_eq!(fs::read(&f.config).unwrap(), original_config);
    assert!(get(&destination, &server, &stop).unwrap().secret == "fixture-existing-secret");
    helper::exchange(
        &destination,
        "erase",
        Zeroizing::new(server.as_bytes().to_vec()),
        &stop,
    )
    .unwrap();
    apply(&plan, &stop).unwrap();
    fs::remove_file(&f.source).unwrap();
    let credential = get(&destination, &server, &stop).unwrap();
    assert!(credential.username == "fixture-user" && credential.secret == "fixture-secret");
    verify_real_docker_uses_migrated_signin(&bundle, &f.config, &server);
    let config = Config::read(&f.config).unwrap();
    assert_eq!(config.value["credsStore"], native_store());
    assert_eq!(config.value["currentContext"], "fixture-context");
    drop(cleanup);
    assert!(
        get_optional(&destination, &server, &stop)
            .unwrap()
            .is_none(),
        "owned credential cleanup did not complete"
    );
}

/// Exercise the actual Docker client against an owned API peer. No external
/// registry or user Docker engine is contacted; only fixture credentials exist
/// in the supplied client configuration.
fn verify_real_docker_uses_migrated_signin(bundle: &Path, config: &Path, registry: &str) {
    use base64::{Engine, engine::general_purpose::URL_SAFE};
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{Arc, atomic::Ordering},
        time::{Duration, Instant},
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let complete = Arc::new(AtomicBool::new(false));
    let finished = complete.clone();
    let expected_server = registry.to_string();
    let peer = std::thread::spawn(move || {
        let start = Instant::now();
        let mut authenticated = false;
        while !finished.load(Ordering::Acquire) && start.elapsed() < Duration::from_secs(15) {
            let (mut stream, _) = match listener.accept() {
                Ok(pair) => pair,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(_) => break,
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0u8];
            while !request.ends_with(b"\r\n\r\n") && request.len() < 65536 {
                if stream.read_exact(&mut byte).is_err() {
                    break;
                }
                request.push(byte[0]);
            }
            let request = String::from_utf8(request).unwrap();
            let pull = request
                .lines()
                .next()
                .is_some_and(|line| line.starts_with("POST ") && line.contains("/images/create?"));
            if pull {
                let header = request.lines().find_map(|line| {
                    line.split_once(':')
                        .filter(|(key, _)| key.eq_ignore_ascii_case("x-registry-auth"))
                        .map(|(_, v)| v.trim())
                });
                authenticated = header
                    .and_then(|h| URL_SAFE.decode(h).ok())
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                    .is_some_and(|auth| {
                        auth["username"] == "fixture-user"
                            && auth["password"] == "fixture-secret"
                            && auth["serveraddress"] == expected_server
                    });
            }
            let body = if pull {
                "{\"status\":\"Owned registry authentication fixture\"}\n"
            } else {
                "OK"
            };
            let status = if pull && !authenticated {
                "401 Unauthorized"
            } else {
                "200 OK"
            };
            let body_bytes = if request.starts_with("HEAD ") {
                ""
            } else {
                body
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nAPI-Version: 1.51\r\nDocker-Experimental: false\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_bytes}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
        authenticated
    });
    let docker = bundle.join("bin").join(if cfg!(windows) {
        "docker.exe"
    } else {
        "docker"
    });
    let mut paths = vec![bundle.join("bin")];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let mut command = std::process::Command::new(docker);
    command
        .env("PATH", std::env::join_paths(paths).unwrap())
        .env_remove("DOCKER_CONTEXT")
        .env_remove("DOCKER_HOST")
        .env_remove("DOCKER_TLS_VERIFY")
        .env_remove("DOCKER_CERT_PATH")
        .args(["--host", &format!("tcp://{address}"), "--config"])
        .arg(config.parent().unwrap())
        .args(["pull", &format!("{registry}/fixture:latest")]);
    let result = crate::runtime::capture(
        &mut command,
        Duration::from_secs(10),
        65536,
        &AtomicBool::new(false),
    );
    complete.store(true, Ordering::Release);
    let authenticated = peer.join().unwrap();
    assert!(
        result.is_ok(),
        "real Docker client request did not complete against the owned API peer"
    );
    assert!(
        authenticated,
        "real Docker client did not send the migrated fixture credential"
    );
}

#[cfg(target_os = "linux")]
fn posix_fixture() -> (Fixture, tempfile::TempDir) {
    // Overlay and shared filesystems can reject ACLs even when the kernel
    // supports them; exercise real access rules on tmpfs without moving the
    // executable helper onto its noexec mount.
    let root = tempfile::tempdir_in("/dev/shm").unwrap();
    let mut fixture = Fixture::new();
    let config = root.path().join("config.json");
    fs::copy(&fixture.config, &config).unwrap();
    fixture.config = config;
    (fixture, root)
}

#[cfg(target_os = "linux")]
fn set_posix_rules(path: &Path, attribute: &std::ffi::CStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    let mut acl = 2u32.to_le_bytes().to_vec();
    for (tag, perm, id) in [
        (1u16, 6u16, u32::MAX),
        (2, 0, 1234567),
        (4, 4, u32::MAX),
        (16, 4, u32::MAX),
        (32, 4, u32::MAX),
    ] {
        acl.extend(tag.to_le_bytes());
        acl.extend(perm.to_le_bytes());
        acl.extend(id.to_le_bytes());
    }
    assert_eq!(
        unsafe {
            libc::setxattr(
                path.as_ptr(),
                attribute.as_ptr(),
                acl.as_ptr().cast(),
                acl.len(),
                0,
            )
        },
        0,
        "setting fixture ACL: {}",
        std::io::Error::last_os_error()
    );
    acl
}

#[cfg(target_os = "linux")]
fn posix_rules(path: &Path) -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    let mut acl = vec![0; 4096];
    let size = unsafe {
        libc::getxattr(
            path.as_ptr(),
            c"system.posix_acl_access".as_ptr(),
            acl.as_mut_ptr().cast(),
            acl.len(),
        )
    };
    if size < 0 {
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ENODATA)
        );
        None
    } else {
        acl.truncate(size as usize);
        Some(acl)
    }
}

#[cfg(target_os = "linux")]
#[test]
fn reviewed_config_preserves_custom_posix_access_rules() {
    let (f, _acl_root) = posix_fixture();
    let acl = set_posix_rules(&f.config, c"system.posix_acl_access");
    f.apply(&f.plan()).unwrap();
    assert_eq!(
        posix_rules(&f.config),
        Some(acl),
        "migration changed the custom access ACL"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn directory_default_acl_does_not_change_config_access() {
    let (f, _acl_root) = posix_fixture();
    assert_eq!(posix_rules(&f.config), None);
    set_posix_rules(f.config.parent().unwrap(), c"system.posix_acl_default");
    f.apply(&f.plan()).unwrap();
    assert_eq!(
        posix_rules(&f.config),
        None,
        "staging inherited extra access rules"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn concurrent_acl_edit_is_preserved() {
    let (f, _acl_root) = posix_fixture();
    let config = Config::read(&f.config).unwrap();
    let original = fs::read(&f.config).unwrap();
    let acl = set_posix_rules(&f.config, c"system.posix_acl_access");
    assert!(
        config
            .save("fixture-native")
            .unwrap_err()
            .contains("access rules changed")
    );
    assert_eq!(fs::read(&f.config).unwrap(), original);
    assert_eq!(posix_rules(&f.config), Some(acl));
}

#[cfg(target_os = "macos")]
#[test]
fn reviewed_config_preserves_custom_macos_access_rules() {
    fn rules(path: &Path) -> String {
        let out = std::process::Command::new("/bin/ls")
            .args(["-le"])
            .arg(path)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .skip(1)
            .collect::<Vec<_>>()
            .join("\n")
    }
    let f = Fixture::new();
    let status = std::process::Command::new("/bin/chmod")
        .args(["+a", "everyone deny execute"])
        .arg(&f.config)
        .status()
        .unwrap();
    assert!(status.success());
    let before = rules(&f.config);
    assert!(before.contains("deny execute"));
    f.apply(&f.plan()).unwrap();
    assert_eq!(rules(&f.config), before);
}
