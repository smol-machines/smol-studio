//! References to host resources. Secret values are resolved by the runtime.
use serde::Deserialize;

#[derive(Clone, Debug, Default)]
pub struct Credential {
    pub variable: String,
    pub host: String,
    pub file: String,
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
        if !self.file.is_empty() && !std::path::Path::new(&self.file).is_absolute() {
            return Err("Enter an absolute path to the credential file.".into());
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
