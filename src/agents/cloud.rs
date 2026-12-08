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
            if c.action == Action::Exec {
                let command = c.command.as_deref().unwrap_or("");
                if command.trim().is_empty() || command.len() > 16 * 1024 || command.contains('\0')
                {
                    return Err(
                        "Supply a nonempty command of at most 16 KiB without null characters."
                            .into(),
                    );
                }
            } else if c.command.is_some() {
                return Err("Only exec accepts a command.".into());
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
                ..
            } => {
                let machine =
                    snapshot.machines.iter().find(|m| &m.id == id).ok_or(
                        "Machine is not in the selected account; list cloud machines again.",
                    )?;
                let scope = match action {
                    Action::Inspect | Action::Logs => "machine:read",
                    Action::Exec | Action::AppUrl => "machine:exec",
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
                    Action::Exec => machine.is_started(),
                    Action::AppUrl => machine.is_started() && machine.is_ready(),
                };
                if !allowed {
                    return Err(format!(
                        "Cannot {action:?} a cloud machine in state {} (ready: {}).",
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
                            _ => unreachable!(),
                        },
                    },
                }))
            }
        }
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
        ("studio_cloud_machine","Control cloud machine","Inspect, start, stop, resume, delete, read bounded logs, execute a command (60-second limit, 128 KiB per output stream with truncation flags) or obtain a private app URL for an exact machine ID and account from studio_cloud_machines. Delete requires a stopped or paused machine. app_url requires its published guest port; the URL works on this computer while Studio is open and does not open a browser or copy to the clipboard.",json!({"account":string,"id":string,"action":{"type":"string","enum":["inspect","start","stop","resume","delete","logs","exec","app_url"]},"command":string,"port":{"type":"integer","minimum":1,"maximum":65535}}),json!(["account","id","action"]),false),
    ].into_iter().map(|(name,title,description,properties,required,read_only)|json!({"name":name,"title":title,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},"annotations":{"readOnlyHint":read_only,"destructiveHint":!read_only,"openWorldHint":true}})).collect()
}

#[cfg(test)]
mod tests;
