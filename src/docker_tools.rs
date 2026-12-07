//! Prepare bundled plugins for local workloads without editing credentials.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Deserialize, Serialize)]
struct OwnedTool {
    sha256: String,
    previous_sha256: Option<String>,
}

fn digest(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash).map_err(|e| e.to_string())?;
    Ok(format!("{:x}", hash.finalize()))
}

fn save_marker(path: &Path, value: &OwnedTool) -> Result<(), String> {
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().unwrap()).map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut file, value).map_err(|e| e.to_string())?;
    file.flush().map_err(|e| e.to_string())?;
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn install_owned_tool(source: &Path, directory: &Path) -> Result<(), String> {
    let name = source
        .file_name()
        .ok_or("Missing bundled plugin filename")?;
    let destination = directory.join(name);
    let marker = directory.join(format!(".smol-studio-{}.json", name.to_string_lossy()));
    // A user-managed plugin (including a broken symlink) is never replaced.
    let existing = fs::symlink_metadata(&destination).ok();
    if existing.is_some() && !marker.exists() {
        if !destination.is_file() {
            return Err(format!(
                "{} is unavailable and was not installed by Studio; it has been preserved.",
                destination.display()
            ));
        }
        return Ok(());
    }
    if existing.as_ref().is_some_and(|m| !m.is_file()) || marker.is_symlink() {
        return Err(format!(
            "{} is not a Studio-managed regular file.",
            destination.display()
        ));
    }
    let previous = if marker.exists() {
        let record: OwnedTool =
            serde_json::from_slice(&fs::read(&marker).map_err(|e| e.to_string())?)
                .map_err(|_| "The Studio plugin ownership record is invalid.")?;
        if existing.is_some() {
            let current = digest(&destination)?;
            if current != record.sha256 && record.previous_sha256.as_ref() != Some(&current) {
                return Err(format!(
                    "{} was changed outside Studio; it has been preserved.",
                    destination.display()
                ));
            }
            Some(current)
        } else {
            None
        }
    } else {
        None
    };
    let expected = digest(source)?;
    if previous.as_ref() == Some(&expected) {
        return save_marker(
            &marker,
            &OwnedTool {
                sha256: expected,
                previous_sha256: None,
            },
        );
    }
    let mut staged = tempfile::NamedTempFile::new_in(directory).map_err(|e| e.to_string())?;
    std::io::copy(
        &mut fs::File::open(source).map_err(|e| e.to_string())?,
        &mut staged,
    )
    .map_err(|e| e.to_string())?;
    staged.flush().map_err(|e| e.to_string())?;
    if digest(staged.path())? != expected {
        return Err("The bundled plugin changed while it was being installed.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }
    staged.as_file().sync_all().map_err(|e| e.to_string())?;
    // Journal both accepted hashes before replacement so interrupted upgrades
    // can resume without claiming ownership of unrelated files.
    save_marker(
        &marker,
        &OwnedTool {
            sha256: expected.clone(),
            previous_sha256: previous.clone(),
        },
    )?;
    if let Some(previous) = previous {
        if destination.is_symlink() || digest(&destination)? != previous {
            return Err("The installed plugin changed during setup; it has been preserved.".into());
        }
        staged.persist(&destination).map_err(|e| e.to_string())?;
    } else {
        staged
            .persist_noclobber(&destination)
            .map_err(|e| e.to_string())?;
    }
    save_marker(
        &marker,
        &OwnedTool {
            sha256: expected,
            previous_sha256: None,
        },
    )
}

pub(crate) struct ToolRemoval {
    pub(crate) destination: PathBuf,
    marker: PathBuf,
    hash: Option<String>,
}

pub(crate) fn prepare_tool_removal(
    directory: &Path,
    name: &std::ffi::OsStr,
) -> Result<Option<ToolRemoval>, String> {
    let destination = directory.join(name);
    let marker = directory.join(format!(".smol-studio-{}.json", name.to_string_lossy()));
    if marker.is_symlink() {
        return Err("The tool ownership record is a symlink; it has been preserved.".into());
    }
    if !marker.exists() {
        return Ok(None);
    }
    let record: OwnedTool = serde_json::from_slice(&fs::read(&marker).map_err(|e| e.to_string())?)
        .map_err(|_| "The tool ownership record is invalid.")?;
    let hash = match fs::symlink_metadata(&destination) {
        Ok(metadata) => {
            if !metadata.is_file() {
                return Err(format!(
                    "{} is no longer a Studio-managed file; it has been preserved.",
                    destination.display()
                ));
            }
            let current = digest(&destination)?;
            if current != record.sha256 && record.previous_sha256.as_ref() != Some(&current) {
                return Err(format!(
                    "{} was changed outside Studio; it has been preserved.",
                    destination.display()
                ));
            }
            Some(current)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.to_string()),
    };
    Ok(Some(ToolRemoval {
        destination,
        marker,
        hash,
    }))
}

pub(crate) fn remove_owned_tools(tools: Vec<ToolRemoval>) -> Result<(), String> {
    for tool in tools {
        if let Some(hash) = tool.hash {
            if !fs::symlink_metadata(&tool.destination)
                .map_err(|e| e.to_string())?
                .is_file()
                || digest(&tool.destination)? != hash
            {
                return Err(
                    "A terminal tool changed during removal; it has been preserved.".into(),
                );
            }
            fs::remove_file(&tool.destination).map_err(|e| e.to_string())?;
        }
        fs::remove_file(&tool.marker).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn install_at(bundle: &Path, config: &Path) -> Result<(), String> {
    let directory = config.join("cli-plugins");
    let names: Vec<_> = ["docker-compose", "docker-buildx"]
        .into_iter()
        .map(|tool| {
            if cfg!(windows) {
                format!("{tool}.exe")
            } else {
                tool.into()
            }
        })
        .collect();
    if names.iter().all(|name| {
        directory.join(name).is_file()
            && !directory.join(format!(".smol-studio-{name}.json")).exists()
    }) {
        return Ok(());
    }
    // A redirected plugin directory may belong to another application bundle.
    if directory.is_symlink() {
        return Err("Your Docker plugin directory is a symlink; Studio preserved it. Restore a regular cli-plugins directory before installing bundled tools.".into());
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
    // A child process another thread is spawning can hold a copy of a just-released
    // lock until it execs, so only a lock that stays held means another setup is running.
    let mut attempts = 0;
    while fs2::FileExt::try_lock_exclusive(&lock).is_err() {
        attempts += 1;
        if attempts == 50 {
            return Err("Docker tools setup is already running.".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    for name in names {
        install_owned_tool(&bundle.join("cli-plugins").join(name), &directory)?;
    }
    Ok(())
}

pub(crate) fn config_directory() -> Result<PathBuf, String> {
    std::env::var_os("DOCKER_CONFIG")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| directories::BaseDirs::new().map(|d| d.home_dir().join(".docker")))
        .ok_or_else(|| "Cannot locate your Docker configuration directory.".into())
}

/// Studio uses its bundled CLI without installing shell commands or changing PATH.
pub(crate) fn prepare_plugins() -> Result<(), String> {
    let Some(bundle) = crate::docker_cli::bundled_directory() else {
        return Ok(());
    };
    install_at(&bundle, &config_directory()?)
}

fn needs_install_at(bundle: &Path, config: &Path) -> Result<bool, String> {
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(bundle.join("manifest.json")).map_err(|e| e.to_string())?)
            .map_err(|_| "The bundled Docker tools manifest is invalid.")?;
    let artifacts = manifest["artifacts"]
        .as_array()
        .ok_or("Missing Docker tools manifest entries.")?;
    for tool in ["compose", "buildx"] {
        let item = artifacts
            .iter()
            .find(|item| item["name"] == tool)
            .ok_or("The bundled Docker tools manifest is incomplete.")?;
        let suffix = if cfg!(windows) { ".exe" } else { "" };
        let name = format!("docker-{tool}{suffix}");
        let directory = config.join("cli-plugins");
        if !directory.join(&name).is_file() {
            return Ok(true);
        }
        let marker = directory.join(format!(".smol-studio-{name}.json"));
        if marker.exists() {
            let record: OwnedTool =
                serde_json::from_slice(&fs::read(marker).map_err(|e| e.to_string())?)
                    .map_err(|_| "The Studio plugin ownership record is invalid.")?;
            if item["installed_sha256"].as_str() != Some(&record.sha256)
                || record.previous_sha256.is_some()
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(crate) fn needs_install() -> Result<bool, String> {
    let Some(bundle) = crate::docker_cli::bundled_directory() else {
        return Ok(false);
    };
    needs_install_at(&bundle, &config_directory()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_upgrade_and_interrupted_upgrade_preserve_docker_config() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("docker-compose");
        let config = root.path().join("config");
        fs::create_dir(&config).unwrap();
        let config_bytes =
            br#"{"credsStore":"custom","currentContext":"orbstack","unknown":[1,2]}"#;
        fs::write(config.join("config.json"), config_bytes).unwrap();
        let directory = config.join("cli-plugins");
        fs::create_dir(&directory).unwrap();
        fs::write(&source, b"first version").unwrap();
        install_owned_tool(&source, &directory).unwrap();
        let installed = directory.join("docker-compose");
        let old_hash = digest(&installed).unwrap();
        fs::write(&source, b"second version").unwrap();
        let marker = directory.join(".smol-studio-docker-compose.json");
        save_marker(
            &marker,
            &OwnedTool {
                sha256: digest(&source).unwrap(),
                previous_sha256: Some(old_hash),
            },
        )
        .unwrap();
        install_owned_tool(&source, &directory).unwrap();
        assert_eq!(fs::read(&installed).unwrap(), b"second version");
        install_owned_tool(&source, &directory).unwrap();
        assert_eq!(fs::read(config.join("config.json")).unwrap(), config_bytes);
        fs::write(&installed, b"user modification").unwrap();
        assert!(install_owned_tool(&source, &directory).is_err());
        assert_eq!(fs::read(&installed).unwrap(), b"user modification");
    }

    #[test]
    fn unrelated_existing_plugin_is_never_replaced_or_claimed() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("docker-buildx");
        fs::write(&source, b"bundled").unwrap();
        let directory = root.path().join("plugins");
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("docker-buildx"), b"user plugin").unwrap();
        install_owned_tool(&source, &directory).unwrap();
        assert_eq!(
            fs::read(directory.join("docker-buildx")).unwrap(),
            b"user plugin"
        );
        assert!(!directory.join(".smol-studio-docker-buildx.json").exists());
    }

    #[cfg(unix)]
    #[test]
    fn user_symlink_is_preserved_even_when_its_target_is_missing() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("docker-compose");
        fs::write(&source, b"bundled").unwrap();
        let directory = root.path().join("plugins");
        fs::create_dir(&directory).unwrap();
        std::os::unix::fs::symlink("missing-user-plugin", directory.join("docker-compose"))
            .unwrap();
        assert!(install_owned_tool(&source, &directory).is_err());
        assert_eq!(
            fs::read_link(directory.join("docker-compose")).unwrap(),
            Path::new("missing-user-plugin")
        );
    }

    #[cfg(unix)]
    #[test]
    fn setup_does_not_install_into_another_app_through_a_directory_symlink() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        let other_app = root.path().join("another-app");
        fs::create_dir(&config).unwrap();
        fs::create_dir(&other_app).unwrap();
        std::os::unix::fs::symlink(&other_app, config.join("cli-plugins")).unwrap();
        assert!(install_at(root.path(), &config).is_err());
        assert_eq!(fs::read_dir(&other_app).unwrap().count(), 0);
        for name in ["docker-compose", "docker-buildx"] {
            fs::write(other_app.join(name), b"user plugin").unwrap();
        }
        install_at(root.path(), &config).unwrap();
        assert_eq!(fs::read_dir(&other_app).unwrap().count(), 2);
    }

    #[test]
    fn app_upgrade_is_detected_without_hashing_installed_plugins_on_refresh() {
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("bundle");
        let sources = bundle.join("cli-plugins");
        fs::create_dir_all(&sources).unwrap();
        let config = root.path().join("config");
        let mut artifacts = Vec::new();
        for tool in ["compose", "buildx"] {
            let suffix = if cfg!(windows) { ".exe" } else { "" };
            let source = sources.join(format!("docker-{tool}{suffix}"));
            fs::write(&source, tool).unwrap();
            artifacts.push(
                serde_json::json!({"name": tool, "installed_sha256": digest(&source).unwrap()}),
            );
        }
        let manifest = bundle.join("manifest.json");
        fs::write(
            &manifest,
            serde_json::to_vec(&serde_json::json!({"artifacts": artifacts})).unwrap(),
        )
        .unwrap();
        assert!(needs_install_at(&bundle, &config).unwrap());
        install_at(&bundle, &config).unwrap();
        assert!(!needs_install_at(&bundle, &config).unwrap());
        let suffix = if cfg!(windows) { ".exe" } else { "" };
        let source = sources.join(format!("docker-compose{suffix}"));
        fs::write(&source, b"updated compose").unwrap();
        artifacts[0]["installed_sha256"] = digest(&source).unwrap().into();
        fs::write(
            &manifest,
            serde_json::to_vec(&serde_json::json!({"artifacts": artifacts})).unwrap(),
        )
        .unwrap();
        assert!(needs_install_at(&bundle, &config).unwrap());
        install_at(&bundle, &config).unwrap();
        assert!(!needs_install_at(&bundle, &config).unwrap());
        assert_eq!(
            fs::read(config.join("cli-plugins").join(source.file_name().unwrap())).unwrap(),
            b"updated compose"
        );
    }

    #[test]
    fn recovery_after_plugin_replacement_finishes_the_pending_journal() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("docker-compose");
        fs::write(&source, b"updated compose").unwrap();
        let directory = root.path().join("plugins");
        fs::create_dir(&directory).unwrap();
        fs::copy(&source, directory.join("docker-compose")).unwrap();
        let marker = directory.join(".smol-studio-docker-compose.json");
        save_marker(
            &marker,
            &OwnedTool {
                sha256: digest(&source).unwrap(),
                previous_sha256: Some("previous version".into()),
            },
        )
        .unwrap();
        install_owned_tool(&source, &directory).unwrap();
        let record: OwnedTool = serde_json::from_slice(&fs::read(marker).unwrap()).unwrap();
        assert!(record.previous_sha256.is_none());
    }

    #[test]
    #[ignore = "requires SMOL_STUDIO_DOCKER_TOOLS pointing to a verified native tool bundle; uses a private config only"]
    fn real_bundled_plugins_work_without_an_existing_docker_installation() {
        let bundle = PathBuf::from(
            std::env::var_os("SMOL_STUDIO_DOCKER_TOOLS").expect("verified tool bundle"),
        );
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        fs::create_dir(&config).unwrap();
        let original = br#"{"currentContext":"default","auths":{},"unknownSetting":"preserved"}"#;
        fs::write(config.join("config.json"), original).unwrap();
        assert!(needs_install_at(&bundle, &config).unwrap());
        install_at(&bundle, &config).unwrap();
        assert!(!needs_install_at(&bundle, &config).unwrap());
        let executable = bundle.join("bin").join(if cfg!(windows) {
            "docker.exe"
        } else {
            "docker"
        });
        for tool in ["compose", "buildx"] {
            let output = crate::docker_cli::with_executable(&executable)
                .arg("--config")
                .arg(&config)
                .args([tool, "version"])
                .env_remove("DOCKER_CONFIG")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{tool}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(!output.stdout.is_empty());
        }
        let compose = root.path().join("compose.yaml");
        fs::write(
            &compose,
            "services:\n  web:\n    image: alpine:3.23\n    command: [echo, ready]\n",
        )
        .unwrap();
        let output = crate::docker_cli::with_executable(&executable)
            .arg("--config")
            .arg(&config)
            .args(["compose", "-f"])
            .arg(&compose)
            .args(["config", "--format", "json"])
            .env_remove("DOCKER_CONFIG")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rendered: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(rendered["services"]["web"]["image"], "alpine:3.23");
        assert_eq!(fs::read(config.join("config.json")).unwrap(), original);
    }
}
