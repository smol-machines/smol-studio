use crate::model::{Machine, NewMachine, Operation, PublishedPort, SharedFolder};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub enum LocalMachine {
    List,
    Create(NewMachine),
    Selected {
        name: String,
        action: Action,
        command: Option<String>,
        port: Option<u16>,
        /// The job a job action is about; made here for start_job.
        job: Option<String>,
        offset: Option<u64>,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Inspect,
    Start,
    Stop,
    Pause,
    Resume,
    Delete,
    Logs,
    Exec,
    AppUrl,
    StartJob,
    Job,
    StopJob,
}

impl Action {
    /// The action in plain words, as a refusal names it.
    fn words(self) -> &'static str {
        match self {
            Self::Inspect => "inspect",
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Delete => "delete",
            Self::Logs => "read the logs of",
            Self::Exec => "run a command in",
            Self::AppUrl => "get the app URL of",
            Self::StartJob => "start a job in",
            Self::Job => "read a job's output in",
            Self::StopJob => "stop a job in",
        }
    }
    pub(super) fn job_kind(self) -> Option<super::jobs::Kind> {
        use super::jobs::Kind;
        match self {
            Self::StartJob => Some(Kind::Start),
            Self::Job => Some(Kind::Read),
            Self::StopJob => Some(Kind::Stop),
            _ => None,
        }
    }
}

pub(super) fn parse(tool: &str, arguments: Value) -> Result<LocalMachine, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Empty {}
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Selected {
        name: String,
        action: Action,
        command: Option<String>,
        port: Option<u16>,
        job: Option<String>,
        offset: Option<u64>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Folder {
        host: String,
        guest: String,
        #[serde(default)]
        read_only: bool,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Port {
        host: u16,
        guest: u16,
        #[serde(default = "tcp")]
        protocol: crate::machine_settings::Protocol,
    }
    fn tcp() -> crate::machine_settings::Protocol {
        crate::machine_settings::Protocol::Tcp
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Create {
        name: String,
        image: String,
        cpus: Option<u16>,
        memory_mib: Option<u32>,
        network: Option<bool>,
        #[serde(default)]
        gpu: bool,
        #[serde(default)]
        rosetta: bool,
        gpu_vram_mib: Option<u32>,
        #[serde(default)]
        ssh_agent: bool,
        #[serde(default)]
        init_script: String,
        #[serde(default)]
        folders: Vec<Folder>,
        #[serde(default)]
        ports: Vec<Port>,
    }
    fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
        serde_json::from_value(value).map_err(|e| format!("Invalid tool arguments: {e}"))
    }
    match tool {
        "studio_local_machines" => {
            let _: Empty = decode(arguments)?;
            Ok(LocalMachine::List)
        }
        "studio_create_local_machine" => {
            let c: Create = decode(arguments)?;
            let defaults = NewMachine::default();
            let machine = NewMachine {
                name: c.name,
                image: c.image,
                cpus: c.cpus.unwrap_or(defaults.cpus),
                memory_mib: c.memory_mib.unwrap_or(defaults.memory_mib),
                network: c.network.unwrap_or(defaults.network),
                gpu: c.gpu,
                rosetta: c.rosetta,
                gpu_vram_mib: c.gpu_vram_mib,
                credentials: vec![],
                ssh_agent: c.ssh_agent,
                init_script: c.init_script,
                folders: c
                    .folders
                    .into_iter()
                    .map(|f| SharedFolder {
                        host: f.host,
                        guest: f.guest,
                        read_only: f.read_only,
                    })
                    .collect(),
                ports: c
                    .ports
                    .into_iter()
                    .map(|p| PublishedPort {
                        host: p.host,
                        guest: p.guest,
                        protocol: p.protocol,
                    })
                    .collect(),
            };
            machine.validate_local()?;
            Ok(LocalMachine::Create(machine))
        }
        "studio_local_machine" => {
            let c: Selected = decode(arguments)?;
            NewMachine {
                name: c.name.clone(),
                ..Default::default()
            }
            .validate_local()?;
            if matches!(c.action, Action::Exec | Action::StartJob) {
                let command = c.command.as_deref().unwrap_or("");
                if command.trim().is_empty() || command.len() > 16 * 1024 || command.contains('\0')
                {
                    return Err(
                        "Supply a nonempty command of at most 16 KiB without null characters."
                            .into(),
                    );
                }
            } else if c.command.is_some() {
                return Err("Only exec and start_job accept a command.".into());
            }
            let job = match c.action {
                Action::StartJob if c.job.is_none() => Some(super::jobs::new_id()?),
                Action::Job | Action::StopJob => {
                    let job = c.job.ok_or("Supply the job id that start_job returned.")?;
                    super::jobs::validate_id(&job)?;
                    Some(job)
                }
                _ if c.job.is_some() => return Err("Only job and stop_job accept a job id.".into()),
                _ => None,
            };
            if c.offset.is_some() && c.action != Action::Job {
                return Err("Only the job action accepts an offset.".into());
            }
            if c.action == Action::AppUrl {
                if c.port.is_none_or(|p| p == 0) {
                    return Err("Supply the published TCP guest port for app_url.".into());
                }
            } else if c.port.is_some() {
                return Err("Only app_url accepts a port.".into());
            }
            Ok(LocalMachine::Selected {
                name: c.name,
                action: c.action,
                command: c.command,
                port: c.port,
                job,
                offset: c.offset,
            })
        }
        _ => Err("Unknown local machine tool.".into()),
    }
}

impl LocalMachine {
    /// Always resolve against a fresh, filtered desktop inventory. Container,
    /// builder and cluster VMs are deliberately absent from that inventory.
    pub fn prepare(&self, machines: &[Machine]) -> Result<Option<Operation>, String> {
        match self {
            Self::List => Ok(None),
            Self::Create(machine) => {
                if machines.iter().any(|m| m.name == machine.name) {
                    return Err("A local machine with this name already exists.".into());
                }
                Ok(Some(Operation::Create(machine.clone())))
            }
            Self::Selected {
                name,
                action,
                command,
                port,
                job,
                offset,
            } => {
                let m = machines.iter().find(|m| &m.name == name)
                    .ok_or("Machine is not in Studio's local Machines inventory; list local machines again.")?;
                let allowed = match action {
                    Action::Inspect | Action::Logs => true,
                    Action::Start => m.can_start(),
                    Action::Stop => m.can_stop(),
                    Action::Delete => m.can_delete(),
                    Action::Pause
                    | Action::Exec
                    | Action::AppUrl
                    | Action::StartJob
                    | Action::Job
                    | Action::StopJob => m.state == "running",
                    Action::Resume => m.state == "paused",
                };
                if !allowed {
                    return Err(format!(
                        "Cannot {} a machine in state {}.",
                        action.words(),
                        m.state
                    ));
                }
                if *action == Action::AppUrl {
                    let guest = port.ok_or("Missing app port.")?;
                    if m.pid.is_none_or(|pid| pid == 0) {
                        return Err("The machine's running process could not be verified; refresh its inventory.".into());
                    }
                    if !m
                        .port_mappings
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .any(|p| {
                            p.guest == guest
                                && p.host != 0
                                && p.protocol.eq_ignore_ascii_case("tcp")
                        })
                    {
                        return Err(
                            "That TCP guest port is not published by this local machine.".into(),
                        );
                    }
                }
                Ok(Some(match action {
                    Action::Inspect | Action::AppUrl => return Ok(None),
                    Action::Start => Operation::Start(name.clone()),
                    Action::Stop => Operation::Stop(name.clone()),
                    Action::Pause => Operation::Pause(name.clone()),
                    Action::Resume => Operation::Resume(name.clone()),
                    Action::Delete => Operation::Delete(name.clone()),
                    Action::Logs => Operation::Logs(name.clone()),
                    Action::Exec => Operation::ConsoleExec {
                        name: name.clone(),
                        command: command.clone().ok_or("Missing command.")?,
                    },
                    Action::StartJob | Action::Job | Action::StopJob => Operation::ConsoleExec {
                        name: name.clone(),
                        command: super::jobs::script(
                            action.job_kind().ok_or("Not a job action.")?,
                            job.as_deref(),
                            command.as_deref(),
                            offset.unwrap_or(0),
                        )?,
                    },
                }))
            }
        }
    }

    /// App URLs use the same route owner as the desktop's Open app action.
    /// Validate fresh inventory here; the worker rechecks the PID and port.
    pub fn app_request(
        &self,
        runtime: &crate::runtime::Runtime,
        machines: &[Machine],
    ) -> Result<Option<crate::app_routes::Request>, String> {
        let Self::Selected {
            name,
            action: Action::AppUrl,
            port,
            ..
        } = self
        else {
            return Ok(None);
        };
        self.prepare(machines)?;
        let machine = machines
            .iter()
            .find(|m| &m.name == name)
            .ok_or("Local machine is no longer available.")?;
        Ok(Some(crate::app_routes::Request::Local {
            runtime: runtime.clone(),
            name: name.clone(),
            pid: machine.pid,
            guest: port.ok_or("Missing app port.")?,
        }))
    }

    /// The tool result for what an exec printed: the text as it is, or for a
    /// job action, the job's state and output.
    pub fn result(&self, name: &str, text: &str) -> Result<Value, String> {
        if let Self::Selected {
            action,
            job: Some(job),
            offset,
            ..
        } = self
            && let Some(kind) = action.job_kind()
        {
            let (stdout, code) = super::jobs::split_local(text)?;
            let mut value = super::jobs::result(kind, job, offset.unwrap_or(0), stdout, code)?;
            value["name"] = json!(name);
            value["location"] = json!("local");
            return Ok(value);
        }
        Ok(json!({"name":name,"location":"local","text":text}))
    }

    pub fn inventory(&self, machines: &[Machine]) -> Value {
        fn value(m: &Machine) -> Value {
            json!({"name":m.name,"location":"local","state":m.state,"state_reason":m.state_reason,
                "cpus":m.cpus,"memory_mib":m.memory_mib,"image":m.image,
                "network":m.network,"storage_gb":m.storage_gb,"overlay_gb":m.overlay_gb,
                "ports":m.port_mappings})
        }
        match self {
            Self::List => json!({"machines":machines.iter().map(value).collect::<Vec<_>>()}),
            Self::Create(m) => {
                json!({"machine":machines.iter().find(|row| row.name == m.name).map(value)})
            }
            Self::Selected { name, .. } => {
                json!({"machine":machines.iter().find(|m| &m.name == name).map(value)})
            }
        }
    }
}

pub(super) fn tools() -> Vec<Value> {
    let string = json!({"type":"string"});
    [
        ("studio_local_machines", "List local machines", "List fresh local Linux machine state and published ports from Studio's selected runtime; excludes container, builder and Kubernetes infrastructure.", json!({}), json!([]), true),
        ("studio_local_machine", "Control local machine", "Inspect, start, stop, pause, resume, delete, read logs, execute a shell command or obtain a durable private app URL for an existing local machine by its exact inventory name. Delete requires a stopped machine. Exec output includes its exit status and is bounded to 60 seconds; for anything longer (installs, builds, test suites, dev servers) use start_job, which returns a job id at once, then read its output with job (pass offset as the previous next_offset until state is exited and more_output is false) and end it with stop_job. Jobs keep running between calls and stop when the machine stops. Stop and pause preserve storage. Mutations reuse Studio's app-route holds. app_url requires a published TCP guest port, needs no cloud sign-in, and returns an address available while Studio is open without changing the clipboard or browser.", json!({"name":string,"action":{"type":"string","enum":["inspect","start","stop","pause","resume","delete","logs","exec","app_url","start_job","job","stop_job"]},"command":string,"port":{"type":"integer","minimum":1,"maximum":65535},"job":{"type":"string","description":"The id start_job returned. For job and stop_job."},"offset":{"type":"integer","minimum":0,"description":"For job: read output from this byte offset, the previous next_offset. Defaults to 0."}}), json!(["name","action"]), false),
        ("studio_create_local_machine", "Create local machine", "Create a local Linux machine through Studio; then start it with studio_local_machine. Defaults: up to 4 CPUs, 8192 MiB RAM, networking enabled, SSH agent disabled. Returns refreshed inventory after completion.", json!({"name":string,"image":string,"cpus":{"type":"integer","minimum":1,"maximum":NewMachine::local_cpu_limit()},"memory_mib":{"type":"integer","minimum":256,"maximum":262144},"rosetta":{"type":"boolean","description":"Run Intel Linux binaries on Apple Silicon"},"gpu":{"type":"boolean","description":"Enable guest Vulkan on macOS or Linux. Use ubuntu:24.04 for bundled drivers."},"gpu_vram_mib":{"type":"integer","minimum":1,"description":"GPU memory in MiB. Requires gpu."},"network":{"type":"boolean"},"ssh_agent":{"type":"boolean"},"init_script":string,"folders":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["host","guest"],"properties":{"host":string,"guest":string,"read_only":{"type":"boolean"}}}},"ports":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["host","guest"],"properties":{"host":{"type":"integer","minimum":1,"maximum":65535},"guest":{"type":"integer","minimum":1,"maximum":65535},"protocol":{"type":"string","enum":["tcp","udp"],"description":"Defaults to tcp."}}}}}), json!(["name","image"]), false),
    ].into_iter().map(|(name,title,description,properties,required,read_only)| json!({
        "name":name,"title":title,"description":description,
        "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
        "annotations":{"readOnlyHint":read_only,"destructiveHint":!read_only,"openWorldHint":true}
    })).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_ambiguous_targets_and_invalid_commands() {
        for arguments in [
            json!({"name":"--help","action":"start"}),
            json!({"name":"vm","action":"exec"}),
            json!({"name":"vm","action":"stop","command":"echo ignored"}),
            json!({"name":"vm","action":"start","tenant":"other"}),
            json!({"name":"vm","action":"app_url"}),
            json!({"name":"vm","action":"app_url","port":0}),
            json!({"name":"vm","action":"inspect","port":8080}),
        ] {
            assert!(parse("studio_local_machine", arguments).is_err());
        }
        assert!(
            parse(
                "studio_create_local_machine",
                json!({"name":"vm","image":"alpine","cpus":0})
            )
            .is_err()
        );
        assert!(parse("studio_create_local_machine", json!({"name":"vm","image":"alpine","folders":[{"host":"relative","guest":"/shared"}]})).is_err());
    }

    #[test]
    fn local_create_uses_host_limits_and_smolvm_defaults() {
        let limit = NewMachine::local_cpu_limit();
        let tool = "studio_create_local_machine";
        let args = json!({"name":"vm","image":"alpine"});
        let LocalMachine::Create(mut machine) = parse(tool, args.clone()).unwrap() else {
            panic!("expected a local create request");
        };
        assert_eq!((machine.cpus, machine.memory_mib), (limit.min(4), 8192));
        machine.cpus = limit;
        assert!(machine.validate_local().is_ok());
        machine.cpus = limit + 1;
        assert!(machine.validate_local().is_err());
        for cpus in [json!(1.5), json!(limit + 1)] {
            let mut args = args.clone();
            args["cpus"] = cpus;
            assert!(parse(tool, args).is_err());
        }
    }

    #[test]
    fn published_ports_default_to_tcp() {
        let args = json!({"name":"vm","image":"alpine","ports":[
            {"host":8080,"guest":80},
            {"host":5353,"guest":53,"protocol":"udp"}
        ]});
        let LocalMachine::Create(machine) = parse("studio_create_local_machine", args).unwrap()
        else {
            panic!("expected a local create request");
        };
        use crate::machine_settings::Protocol;
        let protocols: Vec<_> = machine.ports.iter().map(|p| p.protocol).collect();
        assert_eq!(protocols, [Protocol::Tcp, Protocol::Udp]);
    }

    #[test]
    fn local_app_requires_a_running_process_and_published_tcp_port() {
        let op = parse(
            "studio_local_machine",
            json!({"name":"vm","action":"app_url","port":8080}),
        )
        .unwrap();
        let runtime = crate::runtime::Runtime {
            executable: std::env::temp_dir().join("smol"),
            state_dir: None,
        };
        let row = json!({"name":"vm","state":"running","pid":42,"cpus":1,"memory_mib":512,"port_mappings":[{"host":12345,"guest":8080,"protocol":"tcp"}]});
        let mut rows: Vec<Machine> = serde_json::from_value(json!([row])).unwrap();
        assert!(matches!(
            op.app_request(&runtime, &rows).unwrap(),
            Some(crate::app_routes::Request::Local {
                pid: Some(42),
                guest: 8080,
                ..
            })
        ));
        rows[0].port_mappings.as_mut().unwrap()[0].protocol = "udp".into();
        assert!(op.app_request(&runtime, &rows).is_err());
        rows[0].port_mappings.as_mut().unwrap()[0].protocol = "tcp".into();
        rows[0].pid = None;
        assert!(op.app_request(&runtime, &rows).is_err());
        rows[0].pid = Some(42);
        rows[0].state = "paused".into();
        assert_eq!(
            op.app_request(&runtime, &rows).unwrap_err(),
            "Cannot get the app URL of a machine in state paused."
        );
        assert!(op.app_request(&runtime, &[]).is_err());
    }
    #[test]
    fn fresh_inventory_rejects_running_delete_and_managed_targets() {
        let raw = json!([
            {"name":"vm","state":"running","cpus":1,"memory_mib":512},
            {"name":"builder","state":"stopped","cpus":1,"memory_mib":512,"labels":{"smolvm.engine.builder":"yes"}}
        ]);
        let rows = crate::model::parse_machines(&serde_json::to_vec(&raw).unwrap()).unwrap();
        for name in ["vm", "builder", "missing"] {
            let op = parse(
                "studio_local_machine",
                json!({"name":name,"action":"delete"}),
            )
            .unwrap();
            assert!(op.prepare(&rows).is_err());
        }
        let op = parse(
            "studio_local_machine",
            json!({"name":"vm","action":"exec","command":"printf ok; exit 7"}),
        )
        .unwrap();
        assert!(
            matches!(op.prepare(&rows).unwrap(),Some(Operation::ConsoleExec{command,..}) if command == "printf ok; exit 7")
        );
    }
}
