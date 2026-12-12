use crate::{
    cloud::{self, Snapshot},
    machine_settings::Protocol,
    model::{NewMachine, PublishedPort},
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub enum Cloud {
    List,
    Create {
        account: String,
        draft: NewMachine,
    },
    Machine {
        account: String,
        id: String,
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

fn resource_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 256
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(
            "Use the exact account and machine IDs returned by studio_cloud_machines.".into(),
        );
    }
    Ok(())
}

pub(super) fn parse(tool: &str, arguments: Value) -> Result<Cloud, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Empty {}
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Machine {
        account: String,
        id: String,
        action: Action,
        command: Option<String>,
        port: Option<u16>,
        job: Option<String>,
        offset: Option<u64>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Create {
        account: String,
        name: String,
        image: String,
        cpus: Option<u16>,
        memory_mib: Option<u32>,
        network: Option<bool>,
        #[serde(default)]
        ports: Vec<u16>,
    }
    fn decode<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, String> {
        serde_json::from_value(v).map_err(|e| format!("Invalid tool arguments: {e}"))
    }
    match tool {
        "studio_cloud_machines" => {
            let _: Empty = decode(arguments)?;
            Ok(Cloud::List)
        }
        "studio_create_cloud_machine" => {
            let c: Create = decode(arguments)?;
            resource_id(&c.account)?;
            let draft = NewMachine {
                name: c.name,
                image: c.image,
                cpus: c.cpus.unwrap_or(2),
                memory_mib: c.memory_mib.unwrap_or(2048),
                network: c.network.unwrap_or(true),
                ports: c
                    .ports
                    .into_iter()
                    .map(|p| PublishedPort {
                        host: p,
                        guest: p,
                        protocol: Protocol::Tcp,
                    })
                    .collect(),
                ..Default::default()
            };
            cloud::create::validate(&draft)?;
            Ok(Cloud::Create {
                account: c.account,
                draft,
            })
        }
        "studio_cloud_machine" => {
            let c: Machine = decode(arguments)?;
            resource_id(&c.account)?;
            resource_id(&c.id)?;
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
            Ok(Cloud::Machine {
                account: c.account,
                id: c.id,
                action: c.action,
                command: c.command,
                port: c.port,
                job,
                offset: c.offset,
            })
        }
        _ => Err("Unknown cloud tool.".into()),
    }
}

impl Cloud {
    pub fn account(&self) -> Option<&str> {
        match self {
            Self::List => None,
            Self::Create { account, .. } | Self::Machine { account, .. } => Some(account),
        }
    }

    /// Resolve on a fresh snapshot of the desktop's selected account, then pin
    /// every action to the resolved account ID (including personal accounts).
    pub fn prepare(&self, snapshot: &Snapshot) -> Result<Option<cloud::Action>, String> {
        let identity = snapshot
            .identity
            .as_ref()
            .ok_or("Sign in using Studio's account menu first.")?;
        let account = identity
            .tenant_id
            .as_deref()
            .ok_or("The cloud did not return an account ID.")?;
        resource_id(account)?;
        if self.account().is_some_and(|a| a != account) {
            return Err(
                "Studio's selected account changed; list cloud machines again before acting."
                    .into(),
            );
        }
        if !identity.allows("machine:read") {
            return Err("This account does not permit reading cloud machines.".into());
        }
        let tenant = Some(account.to_owned());
        match self {
            Self::List => Ok(None),
            Self::Create { draft, .. } => {
                if !identity.allows("machine:create") {
                    return Err("This account does not permit creating machines.".into());
                }
                if snapshot
                    .machines
                    .iter()
                    .any(|m| m.name.as_deref() == Some(draft.name.trim()))
                {
                    return Err(
                        "A cloud machine with this name already exists in this account.".into(),
                    );
                }
                Ok(Some(cloud::Action::Create {
                    tenant,
                    request: Box::new(cloud::create::request(draft)?),
                }))
            }
            Self::Machine {
                id,
                action,
                command,
                port,
                job,
                offset,
                ..
            } => {
                let machine =
                    snapshot.machines.iter().find(|m| &m.id == id).ok_or(
                        "Machine is not in the selected account; list cloud machines again.",
                    )?;
                let scope = match action {
                    Action::Inspect | Action::Logs => "machine:read",
                    Action::Exec
                    | Action::AppUrl
                    | Action::StartJob
                    | Action::Job
                    | Action::StopJob => "machine:exec",
                    Action::Delete => "machine:delete",
                    _ => "machine:create",
                };
                if !identity.allows(scope) {
                    return Err(format!("This account does not permit {scope}."));
                }
                let allowed = match action {
                    Action::Inspect | Action::Logs => true,
                    Action::Start => {
                        matches!(machine.state.as_str(), "created" | "stopped" | "error")
                    }
                    Action::Stop => machine.is_started(),
                    Action::Resume => machine.state == "paused",
                    Action::Delete => matches!(
                        machine.state.as_str(),
                        "created" | "stopped" | "error" | "paused"
                    ),
                    // The cloud reports a machine with published ports ready once they answer,
                    // and a command is how the app behind them gets started.
                    Action::Exec | Action::StartJob | Action::Job | Action::StopJob => {
                        machine.is_started()
                    }
                    Action::AppUrl => machine.is_started() && machine.is_ready(),
                };
                if !allowed {
                    return Err(format!(
                        "Cannot {} a cloud machine in state {} (ready: {}).",
                        action.words(),
                        machine.state,
                        machine.is_ready()
                    ));
                }
                Ok(Some(match action {
                    Action::Inspect => return Ok(None),
                    Action::AppUrl => {
                        let guest = port.ok_or("Missing app port.")?;
                        if !machine.ports.iter().any(|p| p.port == guest) {
                            return Err("That TCP port is not published by this machine.".into());
                        }
                        cloud::Action::OpenApp {
                            request: crate::app_routes::Request::Cloud {
                                tenant,
                                id: id.clone(),
                                guest,
                            },
                            copy: true,
                        }
                    }
                    _ => cloud::Action::Machine {
                        tenant,
                        id: id.clone(),
                        action: match action {
                            Action::Start => cloud::MachineAction::Start,
                            Action::Stop => cloud::MachineAction::Stop,
                            Action::Resume => cloud::MachineAction::Resume,
                            Action::Delete => cloud::MachineAction::Delete,
                            Action::Logs => cloud::MachineAction::Logs,
                            Action::Exec => cloud::MachineAction::Exec(
                                command.clone().ok_or("Missing command.")?,
                            ),
                            Action::StartJob | Action::Job | Action::StopJob => {
                                cloud::MachineAction::Exec(super::jobs::script(
                                    action.job_kind().ok_or("Not a job action.")?,
                                    job.as_deref(),
                                    command.as_deref(),
                                    offset.unwrap_or(0),
                                )?)
                            }
                            _ => unreachable!(),
                        },
                    },
                }))
            }
        }
    }

    /// For a job action, the tool result from its exec's stdout and exit code;
    /// `None` for any other action.
    pub fn job_result(&self, stdout: &str, exit_code: i64) -> Option<Result<Value, String>> {
        let Self::Machine {
            action,
            job: Some(job),
            offset,
            ..
        } = self
        else {
            return None;
        };
        let kind = action.job_kind()?;
        Some(super::jobs::result(
            kind,
            job,
            offset.unwrap_or(0),
            stdout,
            exit_code,
        ))
    }

    pub fn inventory(&self, snapshot: &Snapshot, created: Option<&str>) -> Value {
        let machine_value = |m: &smol_cloud::types::Machine| json!({"id":m.id,"name":m.name,"state":m.state,"ready":m.is_ready(),"resources":m.resources,"ports":m.ports});
        let mut value = json!({"location":"cloud","account":snapshot.identity.as_ref().and_then(|i|i.tenant_id.as_deref()),"warnings":snapshot.warnings});
        match self {
            Self::List => {
                value["machines"] = json!(
                    snapshot
                        .machines
                        .iter()
                        .map(machine_value)
                        .collect::<Vec<_>>()
                )
            }
            _ => {
                let id = created.or(match self {
                    Self::Machine { id, .. } => Some(id.as_str()),
                    _ => None,
                });
                value["machine"] = snapshot
                    .machines
                    .iter()
                    .find(|m| Some(m.id.as_str()) == id)
                    .map(machine_value)
                    .unwrap_or(Value::Null);
            }
        }
        value
    }
}

pub(super) fn tools() -> Vec<Value> {
    let string = json!({"type":"string"});
    [
        ("studio_cloud_machines","List cloud machines","List machines in Studio's selected signed-in account and return its account ID; does not switch accounts or sign in.",json!({}),json!([]),true),
        ("studio_create_cloud_machine","Create cloud machine","Create a stopped cloud machine in the explicit account; cloud resources are billed to that account. Uses the same settings as Studio's create dialog.",json!({"account":string,"name":string,"image":string,"cpus":{"type":"integer","minimum":1,"maximum":64},"memory_mib":{"type":"integer","minimum":256,"maximum":262144},"network":{"type":"boolean"},"ports":{"type":"array","items":{"type":"integer","minimum":1,"maximum":65535},"maxItems":32,"uniqueItems":true}}),json!(["account","name","image"]),false),
        ("studio_cloud_machine","Control cloud machine","Inspect, start, stop, resume, delete, read bounded logs, execute a command (60-second limit, 128 KiB per output stream with truncation flags), run a longer command as a job (start_job returns a job id at once; read its output with job, passing offset as the previous next_offset until state is exited and more_output is false; end it with stop_job; jobs keep running between calls and stop when the machine stops) or obtain a private app URL for an exact machine ID and account from studio_cloud_machines. Delete requires a stopped or paused machine. app_url requires its published guest port; the URL works on this computer while Studio is open and does not open a browser or copy to the clipboard.",json!({"account":string,"id":string,"action":{"type":"string","enum":["inspect","start","stop","resume","delete","logs","exec","app_url","start_job","job","stop_job"]},"command":string,"port":{"type":"integer","minimum":1,"maximum":65535},"job":{"type":"string","description":"The id start_job returned. For job and stop_job."},"offset":{"type":"integer","minimum":0,"description":"For job: read output from this byte offset, the previous next_offset. Defaults to 0."}}),json!(["account","id","action"]),false),
    ].into_iter().map(|(name,title,description,properties,required,read_only)|json!({"name":name,"title":title,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},"annotations":{"readOnlyHint":read_only,"destructiveHint":!read_only,"openWorldHint":true}})).collect()
}

#[cfg(test)]
mod tests;
