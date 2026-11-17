use super::*;

#[test]
fn restore_selects_verified_version_and_retains_workloads_and_all_versions() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let one = temp.path().join("one");
    let two = temp.path().join("two");
    package(&one, "first");
    package(&two, "second");
    let executable = install(&one, &data).unwrap();
    let first = versions_in(&data).unwrap().current;
    install(&two, &data).unwrap();
    let second_path = executable.canonicalize().unwrap();
    let inventory = versions_in(&data).unwrap();
    assert_eq!(inventory.versions.len(), 2);
    fs::write(data.join("workload-proof"), b"retained").unwrap();
    restore_in(
        &data,
        &RestoreRequest {
            current: inventory.current,
            target: first.clone(),
        },
    )
    .unwrap();
    assert_eq!(fs::read(&executable).unwrap(), b"first");
    assert_eq!(fs::read(second_path).unwrap(), b"second");
    assert_eq!(fs::read(data.join("workload-proof")).unwrap(), b"retained");
    let restored = versions_in(&data).unwrap();
    assert_eq!(restored.current, first);
    assert_eq!(restored.versions.len(), 2);
}

#[test]
fn restore_rejects_stale_reviews_corruption_permissions_and_foreign_targets() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let one = temp.path().join("one");
    let two = temp.path().join("two");
    package(&one, "first");
    package(&two, "second");
    install(&one, &data).unwrap();
    let first = versions_in(&data).unwrap().current;
    let stale = RestoreRequest {
        current: first.clone(),
        target: first.clone(),
    };
    let executable = install(&two, &data).unwrap();
    let current = versions_in(&data).unwrap().current;
    assert!(
        restore_in(&data, &stale)
            .unwrap_err()
            .to_string()
            .contains("installation changed")
    );
    let mut request = RestoreRequest {
        current: current.clone(),
        target: first.clone(),
    };
    let binary = data
        .join("smol-studio/application/versions")
        .join(first)
        .join("engine/smolvm");
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(restore_in(&data, &request).is_err());
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(binary, "damaged").unwrap();
    assert!(restore_in(&data, &request).is_err());
    request.target = "../outside".into();
    assert!(restore_in(&data, &request).is_err());
    assert_eq!(versions_in(&data).unwrap().current, current);
    assert_eq!(fs::read(executable).unwrap(), b"second");
}

#[test]
fn damaged_version_metadata_is_reported_without_hiding_valid_recovery_choices() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let one = temp.path().join("one");
    let two = temp.path().join("two");
    package(&one, "first");
    package(&two, "second");
    let first = install(&one, &data).unwrap().canonicalize().unwrap();
    install(&two, &data).unwrap();
    fs::write(first.parent().unwrap().join("build.json"), "changed").unwrap();
    let inventory = versions_in(&data).unwrap();
    assert_eq!(inventory.versions.len(), 1);
    assert_eq!(inventory.versions[0].id, inventory.current);
    assert_eq!(inventory.warnings.len(), 1);
}

#[test]
fn changed_manifest_cannot_restore_as_a_different_version() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let source = temp.path().join("source");
    package(&source, "first");
    let executable = install(&source, &data).unwrap().canonicalize().unwrap();
    let inventory = versions_in(&data).unwrap();
    let path = executable.parent().unwrap().join(MANIFEST);
    let mut manifest = fs::read(&path).unwrap();
    manifest.push(b'\n');
    fs::write(&path, manifest).unwrap();
    let request = RestoreRequest {
        current: inventory.current.clone(),
        target: inventory.current.clone(),
    };
    assert!(
        restore_in(&data, &request)
            .unwrap_err()
            .to_string()
            .contains("selected version has changed")
    );
    assert_eq!(versions_in(&data).unwrap().current, inventory.current);
    assert_eq!(
        fs::read_dir(data.join("smol-studio/application/versions"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn metadata_reads_reject_oversize_files_links_and_nonregular_files() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("metadata");
    fs::write(&path, b"too long").unwrap();
    assert!(bounded_read(&path, 4).is_err());
    let link = temp.path().join("link");
    symlink(&path, &link).unwrap();
    assert!(bounded_read(&link, 100).is_err());
    assert!(bounded_read(temp.path(), 100).is_err());
    let fifo = temp.path().join("fifo");
    let name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    assert!(bounded_read(&fifo, 100).is_err());
}

fn package(root: &Path, revision: &str) {
    fs::create_dir_all(root).unwrap();
    for path in ["runtime", "engine", "docker", "docker/bin"] {
        fs::create_dir(root.join(path)).unwrap();
    }
    for path in [
        "smol-studio",
        "runtime/smol",
        "engine/smolvm",
        "docker/bin/docker",
    ] {
        fs::write(root.join(path), revision).unwrap();
        fs::set_permissions(root.join(path), fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(root.join("smol-studio.svg"), "<svg/>").unwrap();
    fs::write(root.join("build.json"), "{}").unwrap();
    symlink("smolvm", root.join("engine/runtime-link")).unwrap();
    let mut entries = BTreeMap::new();
    inventory(root, root, &mut entries).unwrap();
    fs::write(
        root.join(MANIFEST),
        serde_json::to_vec(&Manifest {
            version: 1,
            entries,
        })
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn install_and_upgrade_keep_old_runtime_paths_and_user_data() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let one = temp.path().join("one");
    let two = temp.path().join("two");
    package(&one, "first");
    package(&two, "second");
    let executable = install(&one, &data).unwrap();
    let previous = executable.canonicalize().unwrap();
    let root = data.join("smol-studio/application");
    fs::write(data.join("workload-proof"), "keep me").unwrap();
    let desktop = fs::read(data.join("applications").join(DESKTOP)).unwrap();
    assert_eq!(install(&one, &data).unwrap(), executable);
    assert_eq!(fs::read_dir(root.join("versions")).unwrap().count(), 1);
    assert_eq!(install(&two, &data).unwrap(), executable);
    assert_eq!(fs::read_to_string(&executable).unwrap(), "second");
    assert_eq!(
        fs::read_to_string(previous.parent().unwrap().join("engine/smolvm")).unwrap(),
        "first"
    );
    assert_eq!(
        fs::read_link(executable.parent().unwrap().join("engine/runtime-link")).unwrap(),
        Path::new("smolvm")
    );
    assert_eq!(
        fs::read(data.join("applications").join(DESKTOP)).unwrap(),
        desktop
    );
    assert_eq!(
        fs::read_to_string(data.join("workload-proof")).unwrap(),
        "keep me"
    );
    assert_eq!(fs::read_dir(root.join("versions")).unwrap().count(), 2);
}

#[test]
fn damaged_package_or_existing_version_never_replaces_current() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let one = temp.path().join("one");
    let two = temp.path().join("two");
    package(&one, "first");
    package(&two, "second");
    let executable = install(&one, &data).unwrap();
    let before = fs::read_link(executable.parent().unwrap()).unwrap();
    fs::write(two.join("engine/smolvm"), "corrupted").unwrap();
    assert!(
        install(&two, &data)
            .unwrap_err()
            .to_string()
            .contains("do not match")
    );
    assert_eq!(fs::read_link(executable.parent().unwrap()).unwrap(), before);
    fs::write(
        executable.parent().unwrap().join("engine/smolvm"),
        "local modification",
    )
    .unwrap();
    assert!(install(&one, &data).is_err());
    assert_eq!(fs::read_link(executable.parent().unwrap()).unwrap(), before);
}

#[test]
fn existing_unmanaged_desktop_and_installation_paths_are_preserved() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let source = temp.path().join("package");
    package(&source, "one");
    fs::create_dir_all(data.join("applications")).unwrap();
    let desktop = data.join("applications").join(DESKTOP);
    fs::write(&desktop, "my desktop entry").unwrap();
    assert!(install(&source, &data).is_err());
    assert_eq!(fs::read_to_string(&desktop).unwrap(), "my desktop entry");
    fs::remove_file(desktop).unwrap();
    let current = data.join("smol-studio/application/current");
    symlink(temp.path(), &current).unwrap();
    assert!(install(&source, &data).is_err());
    assert_eq!(fs::read_link(current).unwrap(), temp.path());
}

#[test]
fn parent_symlinks_and_traversal_in_manifest_are_rejected_before_copying() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("package");
    package(&source, "one");
    let original = fs::read(source.join(MANIFEST)).unwrap();
    for path in ["../outside", "/outside", "engine/runtime-link/child"] {
        let mut manifest: Manifest = serde_json::from_slice(&original).unwrap();
        manifest
            .entries
            .insert(path.into(), Entry::Directory { mode: 0o755 });
        fs::write(
            source.join(MANIFEST),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        assert!(install(&source, &temp.path().join("data")).is_err());
        assert!(!temp.path().join("data").exists());
    }
}

#[test]
fn interrupted_stage_is_not_published_and_does_not_block_retry() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("package");
    let data = temp.path().join("data");
    package(&source, "one");
    let staged = data.join("smol-studio/application/versions/.stage-interrupted");
    fs::create_dir_all(&staged).unwrap();
    fs::write(staged.join("partial"), "not ready").unwrap();
    fs::write(staged.join("owner"), STAGE_MARKER).unwrap();
    let executable = install(&source, &data).unwrap();
    assert_eq!(fs::read_to_string(executable).unwrap(), "one");
    assert!(!staged.exists());
}

#[test]
fn staged_readonly_directories_are_cleaned_after_failure() {
    let temp = tempfile::tempdir().unwrap();
    let stage = Stage::new(temp.path()).unwrap();
    let path = stage.path().to_owned();
    fs::create_dir(path.join("readonly")).unwrap();
    fs::write(path.join("readonly/file"), "test").unwrap();
    fs::set_permissions(path.join("readonly"), fs::Permissions::from_mode(0o555)).unwrap();
    drop(stage);
    assert!(!path.exists());
}

#[test]
fn concurrent_installer_and_external_links_are_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("package");
    let data = temp.path().join("data");
    package(&source, "one");
    let executable = install(&source, &data).unwrap();
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .open(data.join("smol-studio/application/install.lock"))
        .unwrap();
    fs2::FileExt::try_lock_exclusive(&lock).unwrap();
    assert!(
        install(&source, &data)
            .unwrap_err()
            .to_string()
            .contains("Another Studio installation")
    );
    drop(lock);
    let mut manifest: Manifest =
        serde_json::from_slice(&fs::read(source.join(MANIFEST)).unwrap()).unwrap();
    for target in [temp.path().to_str().unwrap(), "../../package/engine/smolvm"] {
        fs::remove_file(source.join("engine/runtime-link")).unwrap();
        symlink(target, source.join("engine/runtime-link")).unwrap();
        manifest.entries.insert(
            "engine/runtime-link".into(),
            Entry::Link {
                target: target.into(),
            },
        );
        fs::write(
            source.join(MANIFEST),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        assert!(
            install(&source, &data)
                .unwrap_err()
                .to_string()
                .contains("Host runtime links")
        );
    }
    assert_eq!(fs::read_to_string(executable).unwrap(), "one");
}

#[test]
#[ignore = "requires the native Linux gio and desktop-file-validate tools"]
fn native_desktop_launcher_handles_quoted_paths_without_a_shell() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("package");
    let data = temp.path().join("space é $ ` % quote\" slash\\");
    package(
        &source,
        "#!/bin/sh\nprintf installed > \"$SMOL_INSTALL_LAUNCH_PROOF\"\n",
    );
    install(&source, &data).unwrap();
    let desktop = data.join("applications").join(DESKTOP);
    let validation = std::process::Command::new("desktop-file-validate")
        .arg(&desktop)
        .output()
        .unwrap();
    assert!(
        validation.status.success(),
        "{}",
        String::from_utf8_lossy(&validation.stderr)
    );
    let proof = temp.path().join("launched");
    let launch = std::process::Command::new("gio")
        .arg("launch")
        .arg(&desktop)
        .env("SMOL_INSTALL_LAUNCH_PROOF", &proof)
        .output()
        .unwrap();
    assert!(
        launch.status.success(),
        "{}",
        String::from_utf8_lossy(&launch.stderr)
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !proof.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(fs::read_to_string(proof).unwrap(), "installed");
}

#[test]
fn extracted_permissions_are_restored_but_installed_permissions_remain_strict() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let data = temp.path().join("data");
    package(&source, "one");
    let mut manifest: Manifest =
        serde_json::from_slice(&fs::read(source.join(MANIFEST)).unwrap()).unwrap();
    for name in ["engine", "engine/smolvm"] {
        match manifest.entries.get_mut(name).unwrap() {
            Entry::File { mode, .. } | Entry::Directory { mode } => *mode = 0o555,
            _ => unreachable!(),
        }
    }
    // A source extracted with a restrictive umask, alongside directories an
    // archive manager made writable, must still install the declared modes.
    fs::set_permissions(
        source.join("runtime/smol"),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    fs::write(
        source.join(MANIFEST),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let executable = install(&source, &data).unwrap();
    let installed = executable.parent().unwrap();
    for name in ["engine", "engine/smolvm"] {
        assert_eq!(
            fs::metadata(installed.join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o555
        );
    }
    assert_eq!(
        fs::metadata(installed.join("runtime/smol"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
    assert!(install(&source, &data).is_ok());
    fs::set_permissions(installed.join("engine"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(install(&source, &data).is_err());
    fs::set_permissions(
        source.join("runtime/smol"),
        fs::Permissions::from_mode(0o4700),
    )
    .unwrap();
    assert!(read_manifest(&source).is_err());
    writable_directories(temp.path()).unwrap();
}
