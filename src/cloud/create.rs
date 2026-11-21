use crate::{machine_settings::Protocol, model::NewMachine};
use smol_cloud::types::{CreateMachine, Network, Resources, Source};

pub fn validate(draft: &NewMachine) -> Result<(), String> {
    draft.validate()?;
    if draft.gpu || draft.gpu_vram_mib.is_some() {
        return Err("Studio supports Vulkan configuration on local machines only.".into());
    }
    if draft.image.trim().is_empty() || draft.image.trim().starts_with(['/', '.']) {
        return Err("Use a registry image reference for cloud machines.".into());
    }
    crate::storage::validate_reference(draft.image.trim())?;
    let mut ports = std::collections::BTreeSet::new();
    for port in &draft.ports {
        if port.protocol != Protocol::Tcp {
            return Err("Cloud app ports currently support TCP only.".into());
        }
        if !ports.insert(port.guest) {
            return Err(format!(
                "Guest port {} is listed more than once.",
                port.guest
            ));
        }
    }
    if ports.len() > 32 {
        return Err("Publish at most 32 app ports.".into());
    }
    Ok(())
}

pub fn request(draft: &NewMachine) -> Result<CreateMachine, String> {
    validate(draft)?;
    Ok(CreateMachine {
        name: Some(draft.name.trim().to_owned()),
        source: Some(Source {
            source_type: "image".into(),
            reference: Some(draft.image.trim().into()),
            arch: None,
        }),
        resources: Some(Resources {
            cpus: Some(draft.cpus.into()),
            memory_mb: Some(draft.memory_mib),
            ..Default::default()
        }),
        network: Some(Network {
            mode: Some(if draft.network { "open" } else { "blocked" }.into()),
            cidrs: vec![],
            hosts: vec![],
        }),
        ports: draft
            .ports
            .iter()
            .map(|p| smol_cloud::types::Port {
                port: p.guest,
                host_port: None,
            })
            .collect(),
        ..Default::default()
    })
}
