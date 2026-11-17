//! Per-user Docker executables and shell registration, invoked by explicit setup.
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

mod receipt;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

fn bin(home: &Path) -> PathBuf {
    home.join(".smol/bin")
}

fn binaries(bundle: &Path) -> Result<Vec<(PathBuf, String)>, String> {
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(bundle.join("manifest.json")).map_err(|e| e.to_string())?)
            .map_err(|_| "The bundled Docker tools manifest is invalid.")?;
    let entries = manifest["artifacts"]
        .as_array()
        .ok_or("Missing bundled Docker tools.")?;
    ["docker", "credentials"]
        .into_iter()
        .map(|role| {
            let entry = entries
                .iter()
                .find(|e| e["name"] == role)
                .ok_or("Missing bundled Docker executable.")?;
            let name = entry["destination"]
                .as_str()
                .and_then(|s| s.strip_prefix("bin/"))
                .filter(|s| {
                    !s.is_empty()
                        && !s.contains(['/', '\\', ':', '\0', '\n', '\r'])
                        && *s != "."
                        && *s != ".."
                })
                .ok_or("Invalid bundled Docker executable path.")?;
            let hash = entry["installed_sha256"]
                .as_str()
                .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or("Invalid bundled Docker executable checksum.")?;
            Ok((bundle.join("bin").join(name), hash.into()))
        })
        .collect()
}

pub(crate) fn needs_install(bundle: &Path, home: &Path) -> Result<bool, String> {
    let directory = bin(home);
    if removed(home) {
        return Ok(false);
    }
    if fs::read(directory.join(".smol-studio-path"))
        .ok()
        .as_deref()
        != Some(b"1\n")
    {
        return Ok(true);
    }
    for (source, expected) in binaries(bundle)? {
        let name = source.file_name().unwrap();
        if !directory.join(name).is_file() {
            return Ok(true);
        }
        let marker = directory.join(format!(".smol-studio-{}.json", name.to_string_lossy()));
        if marker.exists() {
            let record: serde_json::Value =
                serde_json::from_slice(&fs::read(marker).map_err(|e| e.to_string())?)
                    .map_err(|_| "The Docker tools ownership record is invalid.")?;
            if record["sha256"].as_str() != Some(&expected) || !record["previous_sha256"].is_null()
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(super) struct LockedFile(fs::File);

impl LockedFile {
    pub(super) fn new(file: fs::File, error: &str) -> Result<Self, String> {
        fs2::FileExt::try_lock_exclusive(&file).map_err(|_| error.to_owned())?;
        Ok(Self(file))
    }
}
impl std::ops::Deref for LockedFile {
    type Target = fs::File;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for LockedFile {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl Drop for LockedFile {
    fn drop(&mut self) {
        // Explicit unlock also releases the lock when another thread forked
        // while this descriptor was open, before its child reaches exec.
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

fn directory_lock(home: &Path) -> Result<LockedFile, String> {
    let directory = bin(home);
    if directory.is_symlink() {
        return Err("The Smol executable directory is a symlink; it has been preserved.".into());
    }
    fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let lock_path = directory.join(".smol-studio-tools.lock");
    if lock_path.is_symlink() {
        return Err("The Docker tools setup lock must not be a symlink.".into());
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)
        .map_err(|e| e.to_string())?;
    LockedFile::new(lock, "Docker tools setup is already running.")
}

fn install_binaries(bundle: &Path, home: &Path) -> Result<(), String> {
    let directory = bin(home);
    fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    for (source, expected) in binaries(bundle)? {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        std::io::copy(
            &mut fs::File::open(&source).map_err(|e| e.to_string())?,
            &mut hash,
        )
        .map_err(|e| e.to_string())?;
        if format!("{:x}", hash.finalize()) != expected {
            return Err(
                "A bundled Docker executable failed checksum verification; reinstall Studio."
                    .into(),
            );
        }
        crate::docker_tools::install_owned_tool(&source, &directory)?;
    }
    Ok(())
}

pub(crate) fn install(bundle: &Path, home: &Path) -> Result<(), String> {
    // Validate shell support before installing files or modifying startup files.
    #[cfg(unix)]
    let plan = unix::plan(home, &bin(home))?;
    let _lock = directory_lock(home)?;
    let record_path = receipt::path(home);
    let mut record = receipt::load(&record_path)?;
    receipt::save(&record_path, &record)?;
    install_binaries(bundle, home)?;
    #[cfg(unix)]
    for (path, snippet) in plan {
        unix::register_recorded(&path, &snippet, Some((&mut record, &record_path)))?;
    }
    #[cfg(windows)]
    windows::register(&bin(home), &mut record, &record_path)?;
    write_marker(home, b"1\n")
}

fn write_marker(home: &Path, value: &[u8]) -> Result<(), String> {
    let directory = bin(home);
    if directory.join(".smol-studio-path").is_symlink() {
        return Err("The shell setup marker is a symlink; it has been preserved.".into());
    }
    let mut marker = tempfile::NamedTempFile::new_in(&directory).map_err(|e| e.to_string())?;
    marker.write_all(value).map_err(|e| e.to_string())?;
    marker.as_file().sync_all().map_err(|e| e.to_string())?;
    marker
        .persist(directory.join(".smol-studio-path"))
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn removed(home: &Path) -> bool {
    fs::read(bin(home).join(".smol-studio-path"))
        .ok()
        .as_deref()
        == Some(b"removed\n")
}

pub(crate) fn remove(bundle: &Path, home: &Path) -> Result<String, String> {
    let _lock = directory_lock(home)?;
    let record_path = receipt::path(home);
    let legacy = !record_path.exists();
    let record = receipt::load(&record_path)?;
    let tools = binaries(bundle)?
        .into_iter()
        .filter_map(|(source, _)| {
            crate::docker_tools::prepare_tool_removal(&bin(home), source.file_name().unwrap())
                .transpose()
        })
        .collect::<Result<Vec<_>, _>>()?;
    let preserve_path = fs::read_dir(bin(home))
        .map_err(|e| e.to_string())?
        .map(|entry| entry.map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?
        .iter()
        .any(|entry| {
            !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".smol-studio-")
                && !tools.iter().any(|tool| tool.destination == entry.path())
        });
    // Preflight every owned file before changing profiles or removing executables.
    #[cfg(unix)]
    let profiles = if preserve_path {
        Vec::new()
    } else {
        unix::prepare_removal(&record, &bin(home))?
    };
    #[cfg(windows)]
    let path = if preserve_path {
        None
    } else {
        windows::prepare_removal(&record, &bin(home))?
    };
    #[cfg(unix)]
    unix::remove(profiles)?;
    #[cfg(windows)]
    windows::remove(path)?;
    crate::docker_tools::remove_owned_tools(tools)?;
    let preserved = legacy || !record.preserved_profiles.is_empty();
    let next = if preserve_path {
        record
    } else {
        receipt::Receipt {
            version: 1,
            ..Default::default()
        }
    };
    receipt::save(&record_path, &next)?;
    write_marker(home, b"removed\n")?;
    Ok(if preserve_path {
        "Studio’s terminal copies were removed. PATH entries were kept because other commands use the same directory."
    } else if preserved {
        "Studio’s terminal copies were removed. Pre-existing shell entries were preserved. Restart your terminal."
    } else {
        "Studio’s terminal tools and recorded PATH additions were removed. Restart your terminal."
    }.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_setup_releases_lock_even_with_an_inherited_descriptor() {
        let root = tempfile::tempdir().unwrap();
        let lock = directory_lock(root.path()).unwrap();
        let inherited = lock.try_clone().unwrap();
        assert!(directory_lock(root.path()).is_err());
        drop(lock);
        let next = directory_lock(root.path()).unwrap();
        drop(inherited);
        assert!(directory_lock(root.path()).is_err());
        drop(next);
        assert!(directory_lock(root.path()).is_ok());
    }

    fn fixture(root: &Path) -> PathBuf {
        use sha2::{Digest, Sha256};
        let bundle = root.join("bundle");
        fs::create_dir_all(bundle.join("bin")).unwrap();
        let mut artifacts = Vec::new();
        for (name, file) in [
            ("docker", "docker"),
            ("credentials", "docker-credential-fixture"),
        ] {
            fs::write(bundle.join("bin").join(file), name.as_bytes()).unwrap();
            artifacts.push(serde_json::json!({"name": name, "destination": format!("bin/{file}"), "installed_sha256": format!("{:x}", Sha256::digest(name.as_bytes()))}));
        }
        fs::write(
            bundle.join("manifest.json"),
            serde_json::to_vec(&serde_json::json!({"artifacts": artifacts})).unwrap(),
        )
        .unwrap();
        bundle
    }

    #[cfg(unix)]
    fn recorded_fixture(root: &Path) -> (PathBuf, PathBuf) {
        let bundle = fixture(root);
        let _lock = directory_lock(root).unwrap();
        install_binaries(&bundle, root).unwrap();
        let profile = root.join("custom-shell/profile");
        fs::create_dir_all(profile.parent().unwrap()).unwrap();
        fs::write(&profile, b"# original without newline").unwrap();
        let path = receipt::path(root);
        let mut record = receipt::load(&path).unwrap();
        unix::register_recorded(
            &profile,
            &unix::snippet(&bin(root), false).unwrap(),
            Some((&mut record, &path)),
        )
        .unwrap();
        write_marker(root, b"1\n").unwrap();
        (bundle, profile)
    }

    #[cfg(unix)]
    #[test]
    fn removal_preserves_user_edits_plugins_and_unmanaged_tools() {
        let root = tempfile::tempdir().unwrap();
        let (bundle, profile) = recorded_fixture(root.path());
        let mut file = fs::OpenOptions::new().append(true).open(&profile).unwrap();
        file.write_all(b"# user added after setup\n").unwrap();
        let directory = bin(root.path());
        // A Docker command that was already user-managed must remain.
        fs::remove_file(directory.join(".smol-studio-docker.json")).unwrap();
        fs::write(directory.join("docker"), b"user Docker").unwrap();
        let plugin = root.path().join(".docker/cli-plugins/docker-compose");
        fs::create_dir_all(plugin.parent().unwrap()).unwrap();
        fs::write(&plugin, b"Compose for Studio").unwrap();
        let before = fs::read(&profile).unwrap();
        assert!(
            remove(&bundle, root.path())
                .unwrap()
                .contains("other commands")
        );
        assert_eq!(fs::read(&profile).unwrap(), before);
        assert_eq!(fs::read(directory.join("docker")).unwrap(), b"user Docker");
        assert!(!directory.join("docker-credential-fixture").exists());
        assert_eq!(fs::read(plugin).unwrap(), b"Compose for Studio");
        assert!(removed(root.path()));
        assert!(!needs_install(&bundle, root.path()).unwrap());
        remove(&bundle, root.path()).unwrap();
        // Once the user's command leaves the shared directory, cleanup can
        // finish using its retained receipt without joining unrelated lines.
        fs::remove_file(directory.join("docker")).unwrap();
        remove(&bundle, root.path()).unwrap();
        assert_eq!(
            fs::read(&profile).unwrap(),
            b"# original without newline\n# user added after setup\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn modified_tool_or_shell_block_blocks_removal_before_changes() {
        let root = tempfile::tempdir().unwrap();
        let (bundle, profile) = recorded_fixture(root.path());
        let original = fs::read(&profile).unwrap();
        let cli = bin(root.path()).join("docker");
        fs::write(&cli, b"replacement").unwrap();
        assert!(
            remove(&bundle, root.path())
                .unwrap_err()
                .contains("changed outside")
        );
        assert_eq!(fs::read(&profile).unwrap(), original);
        fs::write(&cli, b"docker").unwrap();
        let edited = String::from_utf8(original)
            .unwrap()
            .replace("export PATH=", "export PATH=changed");
        fs::write(&profile, &edited).unwrap();
        let error = remove(&bundle, root.path()).unwrap_err();
        assert!(error.contains("was edited"), "{error}");
        assert_eq!(fs::read_to_string(&profile).unwrap(), edited);
        assert!(cli.exists());
    }

    #[cfg(unix)]
    #[test]
    fn removal_preserves_profile_symlink_and_mode_and_rejects_retargeting() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let (bundle, profile) = recorded_fixture(root.path());
        let original = root.path().join("original-profile");
        fs::rename(&profile, &original).unwrap();
        symlink(&original, &profile).unwrap();
        assert!(
            remove(&bundle, root.path())
                .unwrap_err()
                .contains("different file")
        );
        let record_path = receipt::path(root.path());
        let mut record = receipt::load(&record_path).unwrap();
        record.profiles[0].target = original.canonicalize().unwrap();
        receipt::save(&record_path, &record).unwrap();
        fs::set_permissions(&original, fs::Permissions::from_mode(0o640)).unwrap();
        remove(&bundle, root.path()).unwrap();
        assert!(profile.is_symlink());
        assert_eq!(fs::read(&profile).unwrap(), b"# original without newline");
        assert_eq!(
            fs::metadata(original).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    #[cfg(unix)]
    #[test]
    fn registration_journal_recovers_interruption_and_does_not_adopt_existing_blocks() {
        let root = tempfile::tempdir().unwrap();
        let (bundle, profile) = recorded_fixture(root.path());
        // Journal reached disk but the append did not; retry must keep ownership.
        fs::write(&profile, b"# original without newline").unwrap();
        let path = receipt::path(root.path());
        let mut record = receipt::load(&path).unwrap();
        let snippet = unix::snippet(&bin(root.path()), false).unwrap();
        unix::register_recorded(&profile, &snippet, Some((&mut record, &path))).unwrap();
        assert_eq!(record.profiles.len(), 1);
        let preexisting = root.path().join("other-profile");
        fs::write(&preexisting, &snippet).unwrap();
        unix::register_recorded(&preexisting, &snippet, Some((&mut record, &path))).unwrap();
        assert_eq!(record.profiles.len(), 1);
        assert!(
            remove(&bundle, root.path())
                .unwrap()
                .contains("Pre-existing")
        );
        assert_eq!(fs::read_to_string(preexisting).unwrap(), snippet);
        assert_eq!(fs::read(profile).unwrap(), b"# original without newline");
    }

    #[test]
    fn corrupted_bundled_cli_is_rejected_before_installation() {
        let root = tempfile::tempdir().unwrap();
        let bundle = fixture(root.path());
        fs::write(bundle.join("bin/docker"), b"changed download").unwrap();
        assert!(
            install_binaries(&bundle, root.path())
                .unwrap_err()
                .contains("checksum")
        );
        assert!(!bin(root.path()).join("docker").exists());
        assert!(needs_install(&bundle, root.path()).unwrap());
    }

    #[test]
    fn user_installed_cli_is_preserved_and_path_setup_is_not_claimed_early() {
        let root = tempfile::tempdir().unwrap();
        let bundle = fixture(root.path());
        let directory = bin(root.path());
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("docker"), b"user managed CLI").unwrap();
        install_binaries(&bundle, root.path()).unwrap();
        assert_eq!(
            fs::read(directory.join("docker")).unwrap(),
            b"user managed CLI"
        );
        assert!(needs_install(&bundle, root.path()).unwrap());
        fs::write(directory.join(".smol-studio-path"), b"1\n").unwrap();
        assert!(!needs_install(&bundle, root.path()).unwrap());
    }
    #[test]
    #[ignore = "requires SMOL_STUDIO_DOCKER_TOOLS; installs into a private directory without changing HOME, profiles or the real user registry"]
    fn real_bundled_cli_is_available_from_a_clean_shell_path() {
        let bundle = PathBuf::from(
            std::env::var_os("SMOL_STUDIO_DOCKER_TOOLS").expect("verified tool bundle"),
        );
        let root = tempfile::tempdir().unwrap();
        install_binaries(&bundle, root.path()).unwrap();
        install_binaries(&bundle, root.path()).unwrap();
        let directory = bin(root.path());
        #[cfg(unix)]
        let output = {
            let profile = root.path().join("owned-profile");
            unix::register(&profile, &unix::snippet(&directory, false).unwrap()).unwrap();
            std::process::Command::new("/bin/sh")
                .args([
                    "-c",
                    ". \"$1\"; command -v docker; docker --version",
                    "studio-fixture",
                ])
                .arg(&profile)
                .env("PATH", "")
                .env_remove("BASH_ENV")
                .output()
                .unwrap()
        };
        #[cfg(windows)]
        let output = std::process::Command::new(
            PathBuf::from(std::env::var_os("SystemRoot").unwrap())
                .join("System32")
                .join("cmd.exe"),
        )
        .args(["/d", "/c", "docker --version"])
        .env("PATH", &directory)
        .output()
        .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("Docker version"));
        for (source, _) in binaries(&bundle).unwrap() {
            if source
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("docker-credential-")
            {
                let helper =
                    std::process::Command::new(directory.join(source.file_name().unwrap()))
                        .arg("version")
                        .output()
                        .unwrap();
                assert!(
                    helper.status.success(),
                    "{}",
                    String::from_utf8_lossy(&helper.stderr)
                );
            }
        }
        assert!(!root.path().join(".smol/bin/.smol-studio-path").exists());
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "requires SMOL_STUDIO_DOCKER_TOOLS; exercises real packaged executables with a private profile and no user settings changes"]
    fn real_bundled_terminal_tools_can_be_removed_and_reinstalled() {
        let bundle = PathBuf::from(
            std::env::var_os("SMOL_STUDIO_DOCKER_TOOLS").expect("verified tool bundle"),
        );
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("owned-profile");
        fs::write(&profile, b"# keep this profile exactly").unwrap();
        for _ in 0..2 {
            {
                let _lock = directory_lock(root.path()).unwrap();
                install_binaries(&bundle, root.path()).unwrap();
                let path = receipt::path(root.path());
                let mut record = receipt::load(&path).unwrap();
                unix::register_recorded(
                    &profile,
                    &unix::snippet(&bin(root.path()), false).unwrap(),
                    Some((&mut record, &path)),
                )
                .unwrap();
                write_marker(root.path(), b"1\n").unwrap();
            }
            let shell = |command: &str| {
                std::process::Command::new("/bin/sh")
                    .args(["-c", command, "studio-terminal-test"])
                    .arg(&profile)
                    .env("PATH", "/studio-no-system-tools")
                    .output()
                    .unwrap()
            };
            let output = shell(". \"$1\"; docker --version");
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(String::from_utf8_lossy(&output.stdout).contains("Docker version"));
            remove(&bundle, root.path()).unwrap();
            assert!(!shell(". \"$1\"; command -v docker").status.success());
            assert_eq!(fs::read(&profile).unwrap(), b"# keep this profile exactly");
            for (source, _) in binaries(&bundle).unwrap() {
                assert!(!bin(root.path()).join(source.file_name().unwrap()).exists());
            }
            assert!(removed(root.path()));
        }
    }
}
