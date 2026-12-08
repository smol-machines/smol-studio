//! References to host resources. Secret values are resolved by the runtime.
use serde::Deserialize;

#[derive(Clone, Debug, Default)]
pub struct Credential {
    pub variable: String,
    pub host: String,
}

pub fn variable_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && bytes.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

impl Credential {
    pub fn validate(&self) -> Result<(), String> {
        if !variable_name(&self.variable) || self.variable.len() > 64 {
            return Err(
                "Enter a credential variable name, such as API_TOKEN (up to 64 characters).".into(),
            );
        }
        if self.host.is_empty()
            || !self.host.split('.').all(|part| {
                !part.is_empty()
                    && !part.starts_with('-')
                    && !part.ends_with('-')
                    && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return Err("Enter the exact HTTPS hostname allowed to use this credential.".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveFolder {
    pub source: String,
    pub target: String,
    pub read_only: bool,
}

#[derive(Clone, Debug)]
pub enum Access {
    Folders,
    Share(crate::model::SharedFolder),
    Unshare(String),
    RefreshCredentials,
}

/// Install the opt-in SSH shortcut in a running local guest using the native engine.
pub fn install_mac_command(runtime: &crate::runtime::Runtime, machine: &str) -> Result<(), String> {
    if machine.is_empty()
        || machine.starts_with('-')
        || machine.contains('/')
        || machine.chars().any(char::is_control)
    {
        return Err("Choose a named local Linux machine.".into());
    }
    let script = r#"set -eu
command -v ssh >/dev/null || { echo 'Install an OpenSSH client in the guest first.' >&2; exit 1; }
dir=/usr/local/bin
mkdir -p "$dir"
tmp=$(mktemp "$dir/.smol-mac.XXXXXX")
trap 'rm -f "$tmp"' EXIT
printf '%s' "$1" > "$tmp"
chmod 755 "$tmp"
if [ -e "$dir/mac" ] || [ -L "$dir/mac" ]; then
    cmp -s "$tmp" "$dir/mac" && [ -x "$dir/mac" ] || { echo '/usr/local/bin/mac is already in use.' >&2; exit 1; }
else
    ln "$tmp" "$dir/mac"
fi"#;
    crate::runtime::capture(
        &mut runtime.engine_command(&[
            "machine",
            "exec",
            "--name",
            machine,
            "--user",
            "0",
            "--",
            "sh",
            "-c",
            script,
            "sh",
            include_str!("../assets/mac"),
        ])?,
        std::time::Duration::from_secs(30),
        64 << 10,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .map(|_| ())
}

#[cfg(all(test, unix))]
#[test]
fn mac_shortcut_preserves_command_arguments() {
    use std::{fs, os::unix::fs::PermissionsExt, process::Command};
    let dir = tempfile::tempdir().unwrap();
    let ssh = dir.path().join("ssh");
    crate::test_support::write_executable(&ssh, r#"#!/bin/sh
test "$1" = -o && test "$2" = StrictHostKeyChecking=yes && test "$3" = smol-mac && test "$#" -eq 4 || exit 1
exec /bin/sh -c "$4"
"#).unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
    let args = ["", "two words", "a'b", "line\n", "$()", "x;y"];
    let output = Command::new("/bin/sh")
        .args(["-c", include_str!("../assets/mac"), "mac", "printf", "<%s>"])
        .args(args)
        .env("PATH", dir.path())
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        args.map(|a| format!("<{a}>")).concat()
    );
}
