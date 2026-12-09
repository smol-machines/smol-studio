use super::*;
use crate::model::{NewMachine, Operation};
use crate::runtime::{Payload, Runtime};
use std::sync::atomic::AtomicBool;

#[test]
#[ignore = "requires SMOL_STUDIO_JOBS_CLI, a hypervisor and Alpine access"]
fn live_a_job_outlives_exec_and_is_read_in_order_then_stopped() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let runtime = Runtime {
        executable: std::env::var_os("SMOL_STUDIO_JOBS_CLI").unwrap().into(),
        state_dir: Some(root.path().join("state")),
    };
    let stop = AtomicBool::new(false);
    let name = "jobs-live".to_string();
    struct Cleanup(Runtime, String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let stop = AtomicBool::new(false);
            let _ = self.0.execute(&Operation::Stop(self.1.clone()), &stop);
            if let Err(error) = self.0.execute(&Operation::Delete(self.1.clone()), &stop) {
                panic!("Owned job fixture cleanup failed: {error}");
            }
        }
    }
    runtime
        .execute(
            &Operation::Create(NewMachine {
                name: name.clone(),
                image: "alpine:3.21".into(),
                cpus: 1,
                memory_mib: 512,
                network: true,
                ..Default::default()
            }),
            &stop,
        )
        .unwrap();
    let _cleanup = Cleanup(runtime.clone(), name.clone());
    runtime
        .execute(&Operation::Start(name.clone()), &stop)
        .unwrap();
    let run = |kind: Kind, id: &str, command: Option<&str>, offset: u64| {
        let script = script(kind, Some(id), command, offset).unwrap();
        let Payload::Output { text, .. } = runtime
            .execute(
                &Operation::ConsoleExec {
                    name: name.clone(),
                    command: script,
                },
                &stop,
            )
            .unwrap()
        else {
            panic!("guest output");
        };
        let (body, code) = split_local(&text).unwrap();
        result(kind, id, offset, body, code).unwrap()
    };

    // Longer than exec's one minute, with an exit status of its own.
    let id = new_id().unwrap();
    let command = "for i in $(seq 1 70); do echo \"line $i\"; sleep 1; done; echo done; exit 5";
    let started = std::time::Instant::now();
    assert_eq!(run(Kind::Start, &id, Some(command), 0)["state"], "running");
    assert!(
        started.elapsed().as_secs() < 30,
        "start_job waited for the job"
    );
    let (mut offset, mut output, mut reads) = (0, String::new(), 0);
    let last = loop {
        let value = run(Kind::Read, &id, None, offset);
        reads += 1;
        output.push_str(value["output"].as_str().unwrap());
        offset = value["next_offset"].as_u64().unwrap();
        if value["state"] == "exited" && value["more_output"] == false {
            break value;
        }
        assert_eq!(value["state"], "running", "{value}");
        assert!(
            started.elapsed().as_secs() < 180,
            "job did not finish: {value}"
        );
        std::thread::sleep(std::time::Duration::from_secs(5));
    };
    assert_eq!(last["exit_status"], 5);
    let expected: String = (1..=70).map(|i| format!("line {i}\n")).collect::<String>() + "done\n";
    assert_eq!(output, expected, "after {reads} reads");
    assert!(
        reads > 2,
        "the job ended before it could be read while running"
    );

    // Stopping ends the job's processes and is reported as stopped.
    let id = new_id().unwrap();
    run(
        Kind::Start,
        &id,
        Some("sleep 300 & sleep 301; echo never"),
        0,
    );
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert_eq!(run(Kind::Read, &id, None, 0)["state"], "running");
    assert_eq!(run(Kind::Stop, &id, None, 0)["state"], "stopped");
    std::thread::sleep(std::time::Duration::from_secs(2));
    let value = run(Kind::Read, &id, None, 0);
    assert_eq!(value["state"], "stopped", "{value}");
    let Payload::Output { text, .. } = runtime
        .execute(
            &Operation::ConsoleExec {
                name: name.clone(),
                command: "ps -o args | grep -c '^sleep 30[01]' || true".into(),
            },
            &stop,
        )
        .unwrap()
    else {
        panic!("guest output");
    };
    assert!(
        text.starts_with("0\n"),
        "processes left after stop_job: {text}"
    );

    // An id no job has is an error, not an empty read.
    let script = read_script(&new_id().unwrap(), 0);
    let Payload::Output { text, .. } = runtime
        .execute(
            &Operation::ConsoleExec {
                name: name.clone(),
                command: script,
            },
            &stop,
        )
        .unwrap()
    else {
        panic!("guest output");
    };
    assert!(output_error(&text));
}

fn output_error(text: &str) -> bool {
    split_local(text)
        .and_then(|(body, code)| result(Kind::Read, "000000000000", 0, body, code))
        .is_err()
}
