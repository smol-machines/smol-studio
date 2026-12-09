//! Commands that outlive one tool call. Exec is bounded to a minute, which a
//! build, a test suite or a dev server does not fit in. A job is started in the
//! machine and detached from the exec that started it; its output and exit
//! status are kept in the machine under `/tmp/.studio-jobs/<id>`, so each read
//! is one more short exec and nothing about a job is held by Studio.

use serde_json::{Value, json};

/// Each read returns at most this much output. With the header it stays below
/// the command output buffer (256 KiB and 2,000 lines), so a read is never
/// shortened by it.
const CHUNK_BYTES: u64 = 64 * 1024;
const CHUNK_LINES: u64 = 1500;
const DIRECTORY: &str = "/tmp/.studio-jobs";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Start,
    Read,
    Stop,
}

/// The exec command for a job action.
pub fn script(
    kind: Kind,
    id: Option<&str>,
    command: Option<&str>,
    offset: u64,
) -> Result<String, String> {
    let id = id.ok_or("Missing job id.")?;
    validate_id(id)?;
    Ok(match kind {
        Kind::Start => start_script(id, command.ok_or("Missing command.")?),
        Kind::Read => read_script(id, offset),
        Kind::Stop => stop_script(id),
    })
}

/// The tool result for a job action, from what its exec printed and its exit
/// status.
pub fn result(kind: Kind, id: &str, offset: u64, stdout: &str, exit: i64) -> Result<Value, String> {
    if exit == 4 && stdout.contains("studio-job-missing") {
        return Err(
            "No such job in this machine. Jobs do not survive a restart of the machine.".into(),
        );
    }
    match kind {
        Kind::Start => started(id, stdout),
        Kind::Read => output(id, offset, stdout),
        Kind::Stop => stopped(id, stdout),
    }
}

/// A local exec's text is what the command printed, then the status line
/// Studio adds after it.
pub fn split_local(text: &str) -> Result<(&str, i64), String> {
    let (body, outcome) = text.rsplit_once('\n').unwrap_or(("", text));
    if let Some(error) = outcome.strip_prefix("Command error: ") {
        return Err(error.to_string());
    }
    let code = outcome
        .strip_prefix("Exit status: ")
        .and_then(|c| c.trim().parse().ok())
        .ok_or_else(|| format!("Unexpected command output: {}", outcome.trim()))?;
    Ok((body, code))
}

pub fn new_id() -> Result<String, String> {
    let mut entropy = [0u8; 6];
    getrandom::fill(&mut entropy).map_err(|e| e.to_string())?;
    Ok(entropy.iter().map(|b| format!("{b:02x}")).collect())
}

/// Job ids are the hex strings `new_id` makes; anything else never reaches a
/// shell.
pub fn validate_id(id: &str) -> Result<(), String> {
    if id.len() == 12
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(())
    } else {
        Err("Supply the job id that start_job returned.".into())
    }
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Run `command` detached, in the directory and environment an exec would
/// have, with its output and exit status written beside it.
pub fn start_script(id: &str, command: &str) -> String {
    format!(
        r#"w=$(pwd); d={DIRECTORY}/{id}; mkdir -p "$d" || exit 1
printf '%s' {command} > "$d/cmd" || exit 1
run='cd "$1"; /bin/sh -lc "$(cat "$2/cmd")" > "$2/out" 2>&1 < /dev/null; echo $? > "$2/exit.tmp"; mv "$2/exit.tmp" "$2/exit"'
if command -v setsid > /dev/null 2>&1; then setsid /bin/sh -c "$run" job "$w" "$d" > /dev/null 2>&1 < /dev/null &
else nohup /bin/sh -c "$run" job "$w" "$d" > /dev/null 2>&1 < /dev/null &
fi
echo $! > "$d/pid"; echo "studio-job-started $!""#,
        command = quote(command),
    )
}

/// The job's state, then up to one chunk of its output from `offset`. The
/// state is read first, so output read after an exit is complete.
pub fn read_script(id: &str, offset: u64) -> String {
    format!(
        r#"d={DIRECTORY}/{id}; [ -d "$d" ] || {{ echo studio-job-missing; exit 4; }}
if [ -f "$d/exit" ]; then s="exited $(cat "$d/exit")"
elif kill -0 "$(cat "$d/pid" 2>/dev/null)" 2>/dev/null; then s="running -"
else s="lost -"; fi
t="$d/chunk.$$"; tail -c +{start} "$d/out" 2>/dev/null | head -c {CHUNK_BYTES} | head -n {CHUNK_LINES} > "$t"
echo "studio-job $s $(wc -c < "$t" | tr -d ' ') $(wc -c < "$d/out" 2>/dev/null | tr -d ' ')"
cat "$t"; rm -f "$t""#,
        start = offset + 1,
    )
}

/// Stop the job's whole process group, and record that it was stopped.
pub fn stop_script(id: &str) -> String {
    format!(
        r#"d={DIRECTORY}/{id}; [ -d "$d" ] || {{ echo studio-job-missing; exit 4; }}
if [ ! -f "$d/exit" ]; then p=$(cat "$d/pid"); echo stopped > "$d/exit"
kill -TERM -- "-$p" 2>/dev/null || kill -TERM "$p" 2>/dev/null; fi
echo studio-job-stopped"#
    )
}

fn started(id: &str, body: &str) -> Result<Value, String> {
    if !body.lines().any(|l| l.starts_with("studio-job-started ")) {
        return Err(format!("The job did not start: {}", body.trim()));
    }
    Ok(json!({"job": id, "state": "running", "offset": 0}))
}

fn stopped(id: &str, body: &str) -> Result<Value, String> {
    if !body.lines().any(|l| l == "studio-job-stopped") {
        return Err(format!("The job was not stopped: {}", body.trim()));
    }
    Ok(json!({"job": id, "state": "stopped"}))
}

fn output(id: &str, offset: u64, body: &str) -> Result<Value, String> {
    let (header, rest) = body.split_once('\n').unwrap_or((body, ""));
    let fields: Vec<&str> = header.split(' ').collect();
    let ["studio-job", state, exit, read, total] = fields[..] else {
        return Err(format!("Unexpected job output: {}", header.trim()));
    };
    let read: u64 = read.parse().map_err(|_| "Unexpected job output size.")?;
    let total: u64 = total.parse().unwrap_or(0);
    let next = offset + read;
    let mut value = json!({
        "job": id,
        "state": match (state, exit) {
            ("exited", "stopped") => "stopped",
            (state, _) => state,
        },
        "output": rest,
        "offset": offset,
        "next_offset": next,
        "more_output": next < total,
    });
    if state == "exited" {
        value["exit_status"] = exit.parse::<i64>().map_or(json!(exit), |c| json!(c));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_only_what_new_id_makes() {
        let id = new_id().unwrap();
        assert!(validate_id(&id).is_ok());
        for bad in [
            "",
            "../etc",
            "0123456789AB",
            "0123456789abc",
            "01234567 9ab",
            "x;rm -rf /x",
        ] {
            assert!(validate_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_command_reaches_the_machine_as_written() {
        let script = start_script("0123456789ab", "echo 'it''s' \"$HOME\"; exit 3");
        assert!(script.contains(r#"printf '%s' 'echo '\''it'\'''\''s'\'' "$HOME"; exit 3'"#));
    }

    fn local(kind: Kind, offset: u64, text: &str) -> Result<Value, String> {
        let (body, code) = split_local(text)?;
        result(kind, "0123456789ab", offset, body, code)
    }

    #[test]
    fn reads_report_state_progress_and_exit_status() {
        let text = "studio-job running - 6 10\nline 1\nExit status: 0";
        let v = local(Kind::Read, 4, text).unwrap();
        assert_eq!(v["state"], "running");
        assert_eq!(v["output"], "line 1");
        assert_eq!(v["next_offset"], 10);
        assert_eq!(v["more_output"], false);
        assert!(v.get("exit_status").is_none());

        let v = local(Kind::Read, 0, "studio-job exited 7 3 9\nab\nExit status: 0").unwrap();
        assert_eq!(
            (v["state"].clone(), v["exit_status"].clone()),
            (json!("exited"), json!(7))
        );
        assert_eq!(v["more_output"], true);

        let v = local(
            Kind::Read,
            0,
            "studio-job exited stopped 0 0\n\nExit status: 0",
        )
        .unwrap();
        assert_eq!(v["state"], "stopped");
    }

    #[test]
    fn a_missing_job_or_a_failed_exec_is_an_error() {
        assert!(local(Kind::Read, 0, "studio-job-missing\nExit status: 4").is_err());
        assert!(local(Kind::Read, 0, "Command error: The command timed out").is_err());
        assert!(local(Kind::Start, 0, "sh: setsid: not found\nExit status: 1").is_err());
        assert!(local(Kind::Start, 0, "studio-job-started 42\nExit status: 0").is_ok());
        assert!(local(Kind::Stop, 0, "studio-job-stopped\nExit status: 0").is_ok());
        // Cloud exec reports stdout and the exit code apart.
        assert!(result(Kind::Read, "0123456789ab", 0, "studio-job-missing\n", 4).is_err());
        let v = result(
            Kind::Read,
            "0123456789ab",
            0,
            "studio-job running - 2 2\nhi",
            0,
        )
        .unwrap();
        assert_eq!(v["output"], "hi");
    }
}

#[cfg(all(test, unix))]
#[path = "jobs_live_tests.rs"]
mod live_tests;
