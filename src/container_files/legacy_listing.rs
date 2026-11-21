//! Metadata-only directory browsing on running containers for engines before `engine files`.
use crate::files::{Entry, Listing};
use std::{path::Path, sync::atomic::AtomicBool, time::Duration};

// Each batch contains stat records, a NUL, then one NUL-terminated name per record.
// The requested path is a positional argument. Filenames never enter shell source.
const LIST: &str = r#"cd "$1" && LC_ALL=C find . ! -name . -prune -exec sh -c 'stat -c "%f %s" "$@" && printf "\0" && printf "%s\0" "$@"' sh {} +"#;

pub(super) fn unsupported(error: &str) -> bool {
    // A running engine can predate the CLI in a newly installed Studio bundle.
    error.starts_with("error: unrecognized subcommand 'files'")
        || error.lines().any(|line| {
            line.strip_prefix("Error: ").unwrap_or(line)
                == "agent operation failed: list container files: page not found"
        })
}

pub(super) fn list(
    socket: &Path,
    id: &str,
    path: &str,
    shutdown: &AtomicBool,
) -> Result<Listing, String> {
    let mut endpoint = std::ffi::OsString::from("unix://");
    endpoint.push(socket);
    let mut cmd = crate::docker::docker_command();
    cmd.arg("--host")
        .arg(endpoint)
        .args(["exec", id, "/bin/sh", "-c", LIST, "sh", path]);
    let data = crate::runtime::capture(&mut cmd, Duration::from_secs(75), 8 << 20, shutdown)
        .map_err(|e| {
            format!("This engine browses running containers using sh, find and stat. {e}")
        })?;
    parse(path, &data)
}

fn parse(path: &str, bytes: &[u8]) -> Result<Listing, String> {
    let invalid = "Invalid container directory listing.";
    let text = std::str::from_utf8(bytes).map_err(|_| "The folder has a non-UTF-8 filename.")?;
    let mut data = text;
    let mut entries = Vec::new();
    while !data.is_empty() {
        let (metadata, rest) = data.split_once('\0').ok_or(invalid)?;
        data = rest;
        if metadata.is_empty() {
            return Err(invalid.into());
        }
        for line in metadata.lines() {
            let (mode, size) = line.split_once(' ').ok_or(invalid)?;
            let (name, rest) = data.split_once('\0').ok_or(invalid)?;
            data = rest;
            let kind = match u32::from_str_radix(mode, 16).map_err(|_| invalid)? & 0xf000 {
                0x4000 => "dir",
                0x8000 => "file",
                0xa000 => "symlink",
                _ => "other",
            };
            entries.push(Entry {
                name: name.strip_prefix("./").ok_or(invalid)?.into(),
                kind: kind.into(),
                size: size.parse().map_err(|_| invalid)?,
            });
        }
    }
    Listing {
        path: path.into(),
        entries,
    }
    .validated()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a running BuildKit container in the local smol context"]
    fn browse_running_builder_through_studio() {
        use crate::{docker::Output, files::Request};
        let target = std::env::var("SMOL_STUDIO_FILES_CONTAINER").unwrap();
        for (path, child) in [("/", "usr"), ("/usr", "bin")] {
            let request = Request::List {
                target: target.clone(),
                path: path.into(),
            };
            let Output::Files { id, listing } =
                super::super::execute(&request, &AtomicBool::new(false)).unwrap()
            else {
                panic!("expected a container directory");
            };
            assert_eq!(id, target);
            assert_eq!(listing.path, path);
            assert!(
                listing
                    .entries
                    .iter()
                    .any(|entry| entry.name == child && entry.kind == "dir")
            );
        }
    }

    #[test]
    fn fallback_only_for_missing_command_or_route() {
        assert!(unsupported(
            "error: unrecognized subcommand 'files'\n\nUsage: smolvm engine"
        ));
        assert!(unsupported(
            "Error: agent operation failed: list container files: page not found"
        ));
        assert!(!unsupported(
            "Error: agent operation failed: list container files: no such directory"
        ));
    }

    #[test]
    fn preserves_names_types_and_batch_boundaries() {
        let listing = parse(
            "/",
            b"81a4 37\n41ed 16\n\0./.a\nb\0./dir\0a1ff 3\n\0./link\0",
        )
        .unwrap();
        assert_eq!(
            listing
                .entries
                .iter()
                .map(|e| (e.name.as_str(), e.kind.as_str(), e.size))
                .collect::<Vec<_>>(),
            [
                ("dir", "dir", 16),
                (".a\nb", "file", 37),
                ("link", "symlink", 3)
            ]
        );
        assert!(parse("/", b"").unwrap().entries.is_empty());
        assert!(parse("/", b"81a4 2\n\0./file").is_err());
        assert!(parse("/", b"81a4 2\n\0./../other\0").is_err());
    }
}
