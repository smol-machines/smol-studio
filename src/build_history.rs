//! Read the history retained by the selected Smol engine's BuildKit builders.
use crate::{
    docker_cli, docker_connection,
    runtime::{OutputMode, capture, capture_controlled, capture_process, runtime_error},
};
use serde::Deserialize;
use std::{path::Path, process::Command, sync::atomic::AtomicBool, time::Duration};

const TIMEOUT: Duration = Duration::from_secs(20);
const LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Clone, Deserialize)]
pub struct Build {
    #[serde(rename = "ref")]
    pub reference: String,
    pub name: String,
    pub status: String,
    pub created_at: String,
    #[serde(skip)]
    pub duration: String,
    #[serde(skip)]
    pub age: String,
    #[serde(skip)]
    pub builder: String,
}

#[derive(Default)]
pub struct History {
    pub records: Vec<Build>,
    pub warnings: Vec<String>,
}

fn buildx() -> Command {
    let mut cmd = docker_cli::command();
    cmd.env_remove("BUILDX_BUILDER")
        .env_remove("BUILDKIT_HOST")
        .args(["--context", "smol", "buildx"]);
    cmd
}

fn endpoint(stop: &AtomicBool) -> Result<String, String> {
    let report = docker_connection::check(stop);
    if report.state != docker_connection::State::Ready {
        return Err(format!(
            "{}. {}",
            report.title(),
            report.detail.as_deref().unwrap_or(report.description())
        ));
    }
    report
        .endpoint
        .ok_or_else(|| "The Smol context has no endpoint.".into())
}

// Buildx can have user-defined builders with the same names. Check every node
// and avoid bootstrapping stopped builders when someone opens history.
fn available(builder: &str, engine: &str, stop: &AtomicBool) -> Result<bool, String> {
    let info = capture_process(buildx().args(["inspect", builder]), TIMEOUT, LIMIT, stop)?;
    if !info.success {
        let error = String::from_utf8_lossy(&info.stderr);
        if error.contains("no builder") && error.contains("found") {
            return Ok(false);
        }
        return Err(runtime_error(&info.stderr, info.code));
    }
    let info = String::from_utf8_lossy(&info.stdout);
    let fields = |key: &str| -> Vec<&str> {
        info.lines()
            .filter_map(|line| line.split_once(':'))
            .filter(|(label, _)| label.trim() == key)
            .map(|(_, value)| value.trim())
            .collect()
    };
    let endpoints = fields("Endpoint");
    let local = match (builder, fields("Driver").as_slice()) {
        ("smol", ["docker" | "docker-container"]) => {
            endpoints.iter().all(|e| *e == "smol" || *e == engine)
        }
        ("smol-studio", ["remote"]) => engine.strip_prefix("unix://").is_some_and(|path| {
            let socket = Path::new(path).with_extension("buildkit.sock");
            endpoints == [format!("unix://{}", socket.display())]
        }),
        _ => false,
    };
    if endpoints.is_empty() || !local {
        return Err(format!(
            "The {builder} builder points outside this Smol engine."
        ));
    }
    if fields("Status").as_slice() != vec!["running"; endpoints.len()] {
        return Err(format!("The {builder} builder is offline."));
    }
    Ok(true)
}

pub fn list(stop: &AtomicBool) -> Result<History, String> {
    let engine = endpoint(stop)?;
    let mut history = History::default();
    for builder in ["smol", "smol-studio"] {
        let result = (|| {
            if !available(builder, &engine, stop)? {
                return Ok(());
            }
            let bytes = capture(
                buildx().args([
                    "history",
                    "ls",
                    "--builder",
                    builder,
                    "--no-trunc",
                    "--format",
                    "{{json .}}\t{{.CreatedAt}}\t{{.Duration}}",
                ]),
                TIMEOUT,
                LIMIT,
                stop,
            )?;
            let rows = String::from_utf8(bytes).map_err(|_| "Invalid Buildx history text.")?;
            for line in rows.lines().filter(|line| !line.is_empty()) {
                let (json, duration) = line.rsplit_once('\t').ok_or("Invalid build record.")?;
                let (json, age) = json.rsplit_once('\t').ok_or("Missing build start time.")?;
                let mut build: Build =
                    serde_json::from_str(json).map_err(|e| format!("Invalid build record: {e}"))?;
                build.builder = builder.into();
                build.duration = duration.into();
                build.age = age.into();
                history.records.push(build);
            }
            Ok::<_, String>(())
        })();
        if let Err(error) = result {
            history.warnings.push(format!("{builder}: {error}"));
        }
    }
    history
        .records
        .sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(history)
}

pub struct Failure {
    pub step: String,
    pub message: String,
    pub location: String,
}

pub struct Details {
    pub logs: String,
    pub failure: Option<Failure>,
}

pub fn details(build: &Build, stop: &AtomicBool) -> Result<Details, String> {
    if !available(&build.builder, &endpoint(stop)?, stop)? {
        return Err("This builder is no longer available.".into());
    }
    // JSON history uses builder/node/id. The logs command accepts only the id.
    let id = build
        .reference
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        .ok_or("Invalid build reference.")?;
    let output = capture_controlled(
        buildx().args([
            "history",
            "logs",
            "--builder",
            &build.builder,
            "--progress",
            "plain",
            id,
        ]),
        TIMEOUT,
        LIMIT,
        stop,
        OutputMode::Progress,
    )?;
    if !output.success {
        return Err(runtime_error(&output.stderr, output.code));
    }
    let logs = String::from_utf8_lossy(if output.stderr.is_empty() {
        &output.stdout
    } else {
        &output.stderr
    })
    .into_owned();
    // Frontend failures (such as an invalid Dockerfile) may have no failed
    // vertex in the transcript. Inspect just the recorded error in that case
    // and for the source location of ordinary failed steps.
    let failure = if matches!(build.status.as_str(), "Error" | "Failed") {
        let format = r#"{{with .Error}}{{.Name}}{{printf "\x1f"}}{{.Message}}{{printf "\x1f%s" .Sources}}{{end}}"#;
        capture(
            buildx().args([
                "history",
                "inspect",
                "--builder",
                &build.builder,
                "--format",
                format,
                id,
            ]),
            TIMEOUT,
            LIMIT,
            stop,
        )
        .ok()
        .and_then(|bytes| {
            let text = String::from_utf8_lossy(&bytes);
            let mut parts = text.splitn(3, '\x1f');
            let step = parts.next()?.trim().to_owned();
            let message = parts.next()?.trim().to_owned();
            let location = parts
                .next()?
                .lines()
                .next()
                .unwrap_or_default()
                .trim()
                .to_owned();
            (!message.is_empty()).then_some(Failure {
                step,
                message,
                location,
            })
        })
    } else {
        None
    };
    Ok(Details { logs, failure })
}
