use std::{
    ffi::{CStr, OsString},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const START: &str = "# >>> Smol Studio Docker tools >>>";
const END: &str = "# <<< Smol Studio Docker tools <<<";

fn shell() -> Result<OsString, String> {
    if let Some(shell) = std::env::var_os("SHELL").filter(|s| !s.is_empty()) {
        return Ok(shell);
    }
    let mut buffer = vec![0u8; 65536];
    let mut user = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut result = std::ptr::null_mut();
    // SAFETY: buffers live through the call and passwd strings are copied before return.
    unsafe {
        if libc::getpwuid_r(
            libc::getuid(),
            user.as_mut_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        ) != 0
            || result.is_null()
        {
            return Err("Cannot determine your login shell for Docker tools setup.".into());
        }
        let shell = (*result).pw_shell;
        if shell.is_null() {
            return Err("Your login shell is not configured.".into());
        }
        use std::os::unix::ffi::OsStrExt;
        Ok(std::ffi::OsStr::from_bytes(CStr::from_ptr(shell).to_bytes()).to_owned())
    }
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub(super) fn snippet(bin: &Path, fish: bool) -> Result<String, String> {
    let value = bin
        .to_str()
        .ok_or("Your executable directory is not valid UTF-8.")?;
    if value.contains([':', '\n', '\r', '\0']) || !bin.is_absolute() {
        return Err("Your executable directory cannot be represented in PATH.".into());
    }
    let command = if fish {
        format!(
            "fish_add_path --append --path '{}'",
            value.replace('\\', "\\\\").replace('\'', "\\'")
        )
    } else {
        format!(
            "case \":${{PATH-}}:\" in\n  *{}*) ;;\n  *) export PATH=\"${{PATH:+$PATH:}}\"{} ;;\nesac",
            quote(&format!(":{value}:")),
            quote(value)
        )
    };
    Ok(format!("{START}\n{command}\n{END}\n"))
}

fn plan_for(
    home: &Path,
    bin: &Path,
    shell: &Path,
    zdotdir: Option<PathBuf>,
    config: Option<PathBuf>,
) -> Result<Vec<(PathBuf, String)>, String> {
    let paths = match shell.file_name().and_then(|s| s.to_str()) {
        Some("zsh") => {
            let directory = zdotdir.unwrap_or_else(|| home.into());
            vec![directory.join(".zprofile"), directory.join(".zshrc")]
        }
        Some("bash") => {
            // Creating .bash_profile would suppress an existing .profile.
            let login = [".bash_profile", ".bash_login"].into_iter().map(|p| home.join(p))
                .find(|p| p.exists()).unwrap_or_else(|| home.join(".profile"));
            vec![login, home.join(".bashrc")]
        }
        Some("sh" | "dash" | "ksh") => vec![home.join(".profile")],
        Some("fish") => vec![config.unwrap_or_else(|| home.join(".config")).join("fish/conf.d/smol-studio.fish")],
        _ => return Err("Automatic Docker PATH setup supports bash, zsh, sh, dash, ksh and fish; your shell settings have been preserved.".into()),
    };
    if paths.iter().any(|p| !p.is_absolute()) {
        return Err("Shell configuration directories must be absolute paths.".into());
    }
    let snippet = snippet(bin, shell.file_name().is_some_and(|n| n == "fish"))?;
    Ok(paths.into_iter().map(|p| (p, snippet.clone())).collect())
}

pub(super) fn plan(home: &Path, bin: &Path) -> Result<Vec<(PathBuf, String)>, String> {
    let shell = PathBuf::from(shell()?);
    let mut zdotdir = std::env::var_os("ZDOTDIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    if shell.file_name().is_some_and(|name| name == "zsh") {
        zdotdir = Some(zsh_directory(&shell, zdotdir.as_deref())?);
    }
    plan_for(
        home,
        bin,
        &shell,
        zdotdir,
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
    )
}

fn zsh_directory(shell: &Path, inherited: Option<&Path>) -> Result<PathBuf, String> {
    use std::{os::unix::ffi::OsStringExt, sync::atomic::AtomicBool, time::Duration};
    let mut command = std::process::Command::new(shell);
    command.args([
        "-c",
        "builtin printf '\\0smol-studio-zdotdir\\0%s\\0' \"${ZDOTDIR:-$HOME}\"",
    ]);
    if let Some(directory) = inherited {
        command.env("ZDOTDIR", directory);
    } else {
        command.env_remove("ZDOTDIR");
    }
    // A GUI may not inherit ZDOTDIR defined by .zshenv. Let zsh evaluate its
    // own startup rules, with a bounded probe and a framed result.
    let output = crate::runtime::capture(
        &mut command,
        Duration::from_secs(10),
        64 * 1024,
        &AtomicBool::new(false),
    )
    .map_err(
        |_| "Could not determine zsh’s configuration directory; shell files were preserved.",
    )?;
    let marker = b"\0smol-studio-zdotdir\0";
    let start = output
        .windows(marker.len())
        .rposition(|part| part == marker)
        .ok_or("zsh did not report its configuration directory.")?
        + marker.len();
    let tail = &output[start..];
    let end = tail
        .iter()
        .position(|b| *b == 0)
        .ok_or("zsh returned an incomplete configuration directory.")?;
    let directory = PathBuf::from(OsString::from_vec(tail[..end].to_vec()));
    if !directory.is_absolute() {
        return Err("zsh’s configuration directory must be an absolute path.".into());
    }
    Ok(directory)
}

pub(super) fn register(path: &Path, snippet: &str) -> Result<(), String> {
    fs::create_dir_all(path.parent().ok_or("Missing shell profile directory")?)
        .map_err(|e| e.to_string())?;
    // Append to the existing file handle, preserving profile symlinks, modes and content.
    let mut file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    fs2::FileExt::try_lock_exclusive(&file).map_err(|_| "Shell setup is already running.")?;
    if file.metadata().map_err(|e| e.to_string())?.len() > 1024 * 1024 {
        return Err("The shell profile is too large to update automatically.".into());
    }
    let mut current = String::new();
    file.read_to_string(&mut current)
        .map_err(|e| e.to_string())?;
    if current.contains(snippet) {
        return Ok(());
    }
    if current.contains(START) || current.contains(END) {
        return Err(format!(
            "The Smol setup in {} was customized or is incomplete; it has been preserved.",
            path.display()
        ));
    }
    let addition = format!("\n{snippet}");
    file.write_all(addition.as_bytes())
        .map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bash_preserves_login_selection_and_profile_content() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join(".profile");
        fs::write(&profile, "# original profile without final newline").unwrap();
        let plan = plan_for(
            root.path(),
            &root.path().join("bin"),
            Path::new("bash"),
            None,
            None,
        )
        .unwrap();
        assert_eq!(plan[0].0, profile);
        for (path, snippet) in &plan {
            register(path, snippet).unwrap();
            register(path, snippet).unwrap();
        }
        let contents = fs::read_to_string(&profile).unwrap();
        assert!(contents.starts_with("# original profile without final newline\n"));
        assert_eq!(contents.matches(START).count(), 1);
        assert!(!root.path().join(".bash_profile").exists());
        fs::write(root.path().join(".bash_login"), "# login\n").unwrap();
        assert_eq!(
            plan_for(
                root.path(),
                &root.path().join("bin"),
                Path::new("bash"),
                None,
                None
            )
            .unwrap()[0]
                .0,
            root.path().join(".bash_login")
        );
    }

    #[test]
    fn shell_registration_quotes_paths_and_preserves_existing_precedence() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("a 'quoted' $directory `literal` [glob]");
        let profile = root.path().join("profile");
        register(&profile, &snippet(&bin, false).unwrap()).unwrap();
        for shell in ["/bin/sh", "/bin/bash", "/bin/zsh"] {
            if !Path::new(shell).is_file() {
                continue;
            }
            let output = std::process::Command::new(shell)
                .args([
                    "-f",
                    "-c",
                    ". \"$1\"; . \"$1\"; printf '%s' \"$PATH\"",
                    "studio-fixture",
                ])
                .arg(&profile)
                .env("PATH", "/usr/bin:/bin")
                .env("ZDOTDIR", root.path())
                .env_remove("BASH_ENV")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                String::from_utf8(output.stdout).unwrap(),
                format!("/usr/bin:/bin:{}", bin.display())
            );
        }
    }

    #[test]
    fn profile_symlinks_and_customized_owned_blocks_are_preserved() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("dotfiles-profile");
        fs::write(&target, "# user's profile\n").unwrap();
        let profile = root.path().join(".profile");
        std::os::unix::fs::symlink(&target, &profile).unwrap();
        let block = snippet(&root.path().join("bin"), false).unwrap();
        register(&profile, &block).unwrap();
        assert!(profile.is_symlink());
        assert!(fs::read_to_string(&target).unwrap().contains(&block));
        fs::write(&target, format!("{START}\n# user edit\n{END}\n")).unwrap();
        let before = fs::read(&target).unwrap();
        assert!(register(&profile, &block).is_err());
        assert_eq!(fs::read(&target).unwrap(), before);
    }

    #[test]
    fn zsh_custom_directory_and_fish_config_are_respected() {
        let root = tempfile::tempdir().unwrap();
        let custom = root.path().join("custom");
        let zsh = plan_for(
            root.path(),
            &root.path().join("bin"),
            Path::new("zsh"),
            Some(custom.clone()),
            None,
        )
        .unwrap();
        assert_eq!(
            zsh.iter().map(|p| p.0.clone()).collect::<Vec<_>>(),
            [custom.join(".zprofile"), custom.join(".zshrc")]
        );
        let fish = plan_for(
            root.path(),
            &root.path().join("bin"),
            Path::new("fish"),
            None,
            Some(custom.clone()),
        )
        .unwrap();
        assert_eq!(fish[0].0, custom.join("fish/conf.d/smol-studio.fish"));
        assert!(snippet(Path::new("/a:b/bin"), false).is_err());
    }

    #[test]
    fn zshenv_redirect_is_discovered_without_overriding_home() {
        let zsh = ["/bin/zsh", "/usr/bin/zsh"]
            .into_iter()
            .map(Path::new)
            .find(|p| p.is_file());
        let Some(zsh) = zsh else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let custom = root.path().join("redirected configs");
        fs::write(
            root.path().join(".zshenv"),
            format!(
                "print -r -- 'startup output'\nZDOTDIR={}\n",
                quote(custom.to_str().unwrap())
            ),
        )
        .unwrap();
        let before = std::env::var_os("HOME");
        assert_eq!(zsh_directory(zsh, Some(root.path())).unwrap(), custom);
        assert_eq!(std::env::var_os("HOME"), before);
    }

    #[test]
    fn installed_fish_preserves_path_order_and_literal_characters() {
        let fish = Path::new("/usr/bin/fish");
        if !fish.is_file() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("a 'quote' \\backslash $literal [glob]");
        fs::create_dir(&bin).unwrap();
        let profile = root.path().join("fish-profile");
        register(&profile, &snippet(&bin, true).unwrap()).unwrap();
        let output = std::process::Command::new(fish)
            .args([
                "--no-config",
                "-c",
                "source $argv[1]; source $argv[1]; string join : $PATH",
            ])
            .arg(&profile)
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim_end(),
            format!("/usr/bin:/bin:{}", bin.display())
        );
    }
}
