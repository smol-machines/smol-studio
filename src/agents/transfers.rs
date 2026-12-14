use crate::{
    machine_return::Phase,
    machine_transfer::{History, TransferRecord},
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub enum Transfer {
    ToCloud {
        account: String,
        name: String,
        destination: String,
        outbound: bool,
    },
    ToLocal {
        account: String,
        id: String,
        destination: Option<String>,
        ports: Vec<Port>,
    },
    List {
        offset: usize,
    },
    Saved {
        account: String,
        id: String,
        action: Action,
    },
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Port {
    pub guest: u16,
    pub host: u16,
}
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Inspect,
    Continue,
    KeepLocal,
    RecoverLocalBackup,
    RemoveUpload,
    Stop,
}

fn id(value: &str) -> Result<(), String> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        Err("Use an exact account, machine or transfer ID returned by Studio.".into())
    } else {
        Ok(())
    }
}
fn local_name(value: &str) -> Result<(), String> {
    crate::model::NewMachine {
        name: value.into(),
        ..Default::default()
    }
    .validate_local()
}
impl Transfer {
    pub fn account(&self) -> Option<&str> {
        match self {
            Self::List { .. } => None,
            Self::ToCloud { account, .. }
            | Self::ToLocal { account, .. }
            | Self::Saved { account, .. } => Some(account),
        }
    }
}
pub(super) fn parse(tool: &str, value: Value) -> Result<Transfer, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ToCloud {
        account: String,
        name: String,
        destination_name: Option<String>,
        #[serde(default)]
        outbound: bool,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ToLocal {
        account: String,
        id: String,
        destination_name: Option<String>,
        #[serde(default)]
        ports: Vec<Port>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct List {
        #[serde(default)]
        offset: usize,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Saved {
        account: String,
        id: String,
        action: Action,
    }
    fn decode<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, String> {
        serde_json::from_value(v).map_err(|e| format!("Invalid tool arguments: {e}"))
    }
    match tool {
        "studio_move_to_cloud" => {
            let c: ToCloud = decode(value)?;
            id(&c.account)?;
            local_name(&c.name)?;
            let destination = c.destination_name.unwrap_or_else(|| c.name.clone());
            crate::machine_transfer::validate_name(&destination)?;
            Ok(Transfer::ToCloud {
                account: c.account,
                name: c.name,
                destination,
                outbound: c.outbound,
            })
        }
        "studio_move_to_local" => {
            let c: ToLocal = decode(value)?;
            id(&c.account)?;
            id(&c.id)?;
            if let Some(name) = &c.destination_name {
                local_name(name)?;
            }
            let mut guest = std::collections::HashSet::new();
            let mut host = std::collections::HashSet::new();
            if c.ports.len() > 32
                || c.ports.iter().any(|p| {
                    p.guest == 0 || p.host == 0 || !guest.insert(p.guest) || !host.insert(p.host)
                })
            {
                return Err("Use at most 32 distinct nonzero guest and host ports.".into());
            }
            Ok(Transfer::ToLocal {
                account: c.account,
                id: c.id,
                destination: c.destination_name,
                ports: c.ports,
            })
        }
        "studio_transfers" => {
            let c: List = decode(value)?;
            Ok(Transfer::List { offset: c.offset })
        }
        "studio_transfer" => {
            let c: Saved = decode(value)?;
            id(&c.account)?;
            id(&c.id)?;
            if !c.id.starts_with("move-") && !c.id.starts_with("return-") {
                return Err("Use a saved transfer ID from studio_transfers.".into());
            }
            Ok(Transfer::Saved {
                account: c.account,
                id: c.id,
                action: c.action,
            })
        }
        _ => Err("Unknown transfer tool.".into()),
    }
}

pub fn identity(record: &TransferRecord) -> (&str, &str) {
    match record {
        TransferRecord::ToCloud(r) => (&r.id, &r.plan.account),
        TransferRecord::ToLocal(r) => (&r.id, &r.plan.account),
    }
}
pub fn diagnostic(text: &str) -> String {
    let mut end = text.len().min(4096);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    if end < text.len() {
        format!("{}\n[Diagnostic truncated]", &text[..end])
    } else {
        text.to_owned()
    }
}

pub fn value(record: &TransferRecord) -> Value {
    match record {
        TransferRecord::ToCloud(r) => {
            json!({"id":r.id,"account":r.plan.account,"direction":"to_cloud","source":r.plan.source.name,"destination":r.plan.cloud_name,"machine_id":r.machine_id,"stage":r.stage,"completed":r.complete,"stopped":r.stopped,"kept_local":r.kept_local,"local_backup_recovery_started":r.recovered_local_backup,"local_backup_recovered":r.recovered_local_backup && r.stage=="Running locally" && r.error.is_none(),"upload_removed":r.upload_removed,"error":r.error.as_deref().map(diagnostic),"can_keep_local":r.can_keep_local(),"can_remove_upload":r.can_remove_upload()})
        }
        TransferRecord::ToLocal(r) => {
            json!({"id":r.id,"account":r.plan.account,"direction":"to_local","source":r.plan.source.id,"destination":r.plan.local_name,"stage":r.phase.label(),"completed":r.phase==Phase::Complete,"stopped":r.stopped,"error":r.error.as_deref().map(diagnostic)})
        }
    }
}
pub fn history_value(history: &History) -> Value {
    json!({"transfers":history.entries.iter().map(|e|match &e.record {Ok(record)=>value(record),Err(error)=>json!({"id":e.id,"error":diagnostic(error)})}).collect::<Vec<_>>(),"offset":history.offset,"total":history.total,"next_offset":history.next(),"previous_offset":history.previous()})
}
pub(super) fn tools() -> Vec<Value> {
    let string = json!({"type":"string"});
    [
        ("studio_move_to_cloud","Move machine to cloud","Pause a running local machine and move its saved execution to the explicit selected cloud account, which is billed for cloud resources. Requires supported checkpoint transfer and no host mounts; outbound network is blocked unless outbound is true. Returns a durable transfer ID once work starts, not a completion claim; use studio_transfer to monitor, stop, or recover it.",json!({"account":string,"name":string,"destination_name":string,"outbound":{"type":"boolean"}}),json!(["account","name"]),false),
        ("studio_move_to_local","Move machine to this computer","Pause the cloud machine and move its saved execution to this computer; the cloud copy stays paused. Returns a durable transfer ID once work starts; inspect it for completion. Optional port mappings override published guest ports on this computer.",json!({"account":string,"id":string,"destination_name":string,"ports":{"type":"array","maxItems":32,"items":{"type":"object","properties":{"guest":{"type":"integer","minimum":1,"maximum":65535},"host":{"type":"integer","minimum":1,"maximum":65535}},"required":["guest","host"],"additionalProperties":false}}}),json!(["account","id"]),false),
        ("studio_transfers","List saved transfers","List a page of durable transfer records, including interrupted work from earlier Studio sessions; no cloud sign-in is required. While a transfer is running use studio_transfer with its ID.",json!({"offset":{"type":"integer","minimum":0}}),json!([]),true),
        ("studio_transfer","Inspect or recover transfer","Inspect a saved transfer, continue it, keep a supported forward transfer running locally, remove its unused upload, recover its earlier local backup after the cloud destination was deleted, or stop the active transfer. recover_local_backup resumes the checkpoint from before the cloud move and excludes later cloud changes; it verifies destination absence and rejects conflicting later transfers. Exact account and durable ID are required. Stop requests cancellation at a safe step and does not claim the transfer is already stopped; inspect until running is false. Continuation retains the same transfer ID.",json!({"account":string,"id":string,"action":{"type":"string","enum":["inspect","continue","keep_local","recover_local_backup","remove_upload","stop"]}}),json!(["account","id","action"]),false),
    ].into_iter().map(|(name,title,description,properties,required,read_only)|json!({"name":name,"title":title,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},"annotations":{"readOnlyHint":read_only,"destructiveHint":!read_only,"openWorldHint":true}})).collect()
}

#[cfg(test)]
mod tests;
