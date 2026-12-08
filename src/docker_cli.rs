//! Docker and its configured credential helpers share a child-local search path.
use std::{
    env,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::Command,
};

fn name() -> &'static str {
    if cfg!(windows) {
        "docker.exe"
    } else {
        "docker"
    }
}

fn fallback_directories() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(base) = directories::BaseDirs::new() {
        for relative in [".docker/bin", ".local/bin", ".smol/bin", ".orbstack/bin"] {
            paths.push(base.home_dir().join(relative));
        }
        #[cfg(target_os = "macos")]
        for applications in [base.home_dir().join("Applications"), "/Applications".into()] {
            paths.push(applications.join("Docker.app/Contents/Resources/bin"));
            paths.push(applications.join("OrbStack.app/Contents/MacOS/xbin"));
        }
    }
    #[cfg(unix)]
    for directory in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
        paths.push(directory.into());
    }
    #[cfg(windows)]
    if let Some(program_files) = env::var_os("ProgramFiles") {
        paths.push(PathBuf::from(program_files).join("Docker/Docker/resources/bin"));
    }
    paths
}

pub(crate) fn executable() -> PathBuf {
    if let Some(directory) = bundled_directory() {
        let cli = directory.join("bin").join(name());
        if cli.is_file() {
            return cli;
        }
    }
    let found = crate::runtime::find_tool(name());
    if found.is_file() {
        return found;
    }
    fallback_directories()
        .into_iter()
        .map(|directory| directory.join(name()))
        .find(|path| path.is_file())
        .unwrap_or(found)
}

fn bundle_beside(studio: &Path) -> Option<PathBuf> {
    let binaries = studio.parent()?;
    let resources = if cfg!(target_os = "macos") && binaries.file_name()? == "MacOS" {
        binaries.parent()?.join("Resources")
    } else {
        binaries.to_path_buf()
    };
    Some(resources.join("docker"))
}

pub(crate) fn bundled_directory() -> Option<PathBuf> {
    bundle_beside(&env::current_exe().ok()?).filter(|path| path.is_dir())
}

fn path_for(cli: &Path, inherited: Option<&OsStr>, fallbacks: Vec<PathBuf>) -> Option<OsString> {
    let mut paths: Vec<_> = inherited
        .map(env::split_paths)
        .into_iter()
        .flatten()
        .collect();
    // Keep explicitly configured PATH precedence. A symlinked CLI can have
    // helpers beside either the symlink or the real application executable.
    let canonical = cli.canonicalize().ok();
    let siblings = [cli.parent(), canonical.as_deref().and_then(Path::parent)];
    for directory in siblings
        .into_iter()
        .flatten()
        .map(Path::to_path_buf)
        .chain(fallbacks)
    {
        // Never introduce a current-directory lookup or an unrepresentable
        // entry (e.g. a ':' in a Unix installation directory).
        if directory.is_absolute()
            && directory.is_dir()
            && env::join_paths([&directory]).is_ok()
            && !paths.contains(&directory)
        {
            paths.push(directory);
        }
    }
    if paths.is_empty() {
        return None;
    }
    env::join_paths(paths)
        .ok()
        .or_else(|| inherited.map(OsStr::to_os_string))
}

pub(crate) fn helper_path(cli: &Path) -> Option<OsString> {
    path_for(cli, env::var_os("PATH").as_deref(), fallback_directories())
}

pub(crate) fn with_executable(cli: &Path) -> Command {
    let mut command = Command::new(cli);
    if let Some(path) = helper_path(cli) {
        command.env("PATH", path);
    }
    command
        .env_remove("DOCKER_HOST")
        .env_remove("DOCKER_CONTEXT")
        .env("NO_COLOR", "1")
        .env("RUST_LOG", "error");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command
}

pub(crate) fn command() -> Command {
    with_executable(&executable())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_tools_follow_the_native_package_layout() {
        let root = tempfile::tempdir().unwrap();
        let flat = root.path().join("smol-studio");
        assert_eq!(bundle_beside(&flat), Some(root.path().join("docker")));
        #[cfg(target_os = "macos")]
        assert_eq!(
            bundle_beside(
                &root
                    .path()
                    .join("Smol Studio.app/Contents/MacOS/smol-studio")
            ),
            Some(
                root.path()
                    .join("Smol Studio.app/Contents/Resources/docker")
            )
        );
    }

    #[test]
    fn inherited_precedence_is_preserved_and_fallbacks_are_unique() {
        let root = tempfile::tempdir().unwrap();
        let preferred = root.path().join("preferred helpers");
        let sibling = root.path().join("CLI and helpers");
        std::fs::create_dir(&preferred).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        let inherited = env::join_paths([&preferred, &sibling]).unwrap();
        let path = path_for(
            &sibling.join(name()),
            Some(&inherited),
            vec![preferred.clone(), sibling.clone()],
        )
        .unwrap();
        assert_eq!(
            env::split_paths(&path).collect::<Vec<_>>(),
            [preferred, sibling]
        );
    }

    #[test]
    fn missing_or_relative_fallbacks_do_not_add_search_locations() {
        let root = tempfile::tempdir().unwrap();
        assert!(
            path_for(
                Path::new(name()),
                None,
                vec!["relative-helper-dir".into(), root.path().join("missing")]
            )
            .is_none()
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_cli_finds_helpers_next_to_the_actual_binary() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        let app = root.path().join("Application Resources");
        std::fs::create_dir(&bin).unwrap();
        std::fs::create_dir(&app).unwrap();
        std::fs::write(app.join("docker"), "fixture").unwrap();
        symlink(app.join("docker"), bin.join("docker")).unwrap();
        let path = path_for(&bin.join("docker"), None, Vec::new()).unwrap();
        assert_eq!(
            env::split_paths(&path).collect::<Vec<_>>(),
            [bin, app.canonicalize().unwrap()]
        );
    }

    #[cfg(unix)]
    #[test]
    fn desktop_command_can_execute_a_sibling_helper_without_changing_parent_path() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let cli = root.path().join("docker");
        let helper = root.path().join("docker-credential-studio-fixture");
        crate::test_support::write_executable(
            &cli,
            "#!/bin/sh\nexec docker-credential-studio-fixture get\n",
        )
        .unwrap();
        crate::test_support::write_executable(&helper, "#!/bin/sh\nprintf 'helper:%s' \"$1\"\n")
            .unwrap();
        for path in [&cli, &helper] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let inherited = env::var_os("PATH");
        assert!(!Command::new(&cli).output().unwrap().status.success());
        let output = with_executable(&cli).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"helper:get");
        assert_eq!(env::var_os("PATH"), inherited);
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "requires SMOL_STUDIO_DOCKER_HELPER_CLI pointing to an installed Docker CLI; uses only an owned helper/config"]
    fn installed_docker_resolves_an_owned_credential_helper() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let actual = env::var_os("SMOL_STUDIO_DOCKER_HELPER_CLI").expect("owned Docker CLI path");
        let root = tempfile::tempdir().unwrap();
        let cli = root.path().join("docker");
        symlink(actual, &cli).unwrap();
        let helper = root.path().join("docker-credential-studio-fixture");
        crate::test_support::write_executable(&helper, "#!/bin/sh\nprintf '%s\\n' \"$1\" > \"$STUDIO_HELPER_MARKER\"\ncat >> \"$STUDIO_HELPER_MARKER\"\n").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = root.path().join("config");
        std::fs::create_dir(&config).unwrap();
        std::fs::write(
            config.join("config.json"),
            r#"{"credsStore":"studio-fixture"}"#,
        )
        .unwrap();
        let marker = root.path().join("called");
        let run = |command: &mut Command| {
            command
                .args(["--config"])
                .arg(&config)
                .args(["logout", "registry.studio-owned.invalid"])
                .env("STUDIO_HELPER_MARKER", &marker)
                .env_remove("DOCKER_CONFIG")
                .output()
                .unwrap()
        };
        // Docker logout may report success even when its helper cannot run;
        // observing the owned helper is the regression check, not exit alone.
        run(&mut Command::new(&cli));
        assert!(!marker.exists());
        let output = run(&mut with_executable(&cli));
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(marker).unwrap(),
            "erase\nhttps://registry.studio-owned.invalid"
        );
    }
}
