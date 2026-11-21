use smol_studio::runtime::Runtime;

pub const ACTIVITY_MONITOR_TITLE: &str = "Activity Monitor";
pub const VIRTUAL_MACHINES_SECTION: &str = "Virtual Machines";

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Local(Runtime, String),
    Container(Runtime, String),
    Project(Runtime, String),
    App {
        runtime: Runtime,
        container: String,
        started_at: String,
        url: String,
    },
    MachineApp {
        subject: Option<String>,
        request: smol_studio::app_routes::Request,
    },
    Cloud {
        subject: String,
        tenant: Option<String>,
        id: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verb {
    Open,
    Start,
    Stop,
    ForceStop,
    Resume,
    Terminal,
    Files,
    Logs,
    Copy,
    OpenApp,
    CopyApp,
}
impl Verb {
    pub fn opens_studio(self) -> bool {
        !matches!(self, Self::Copy | Self::OpenApp | Self::CopyApp)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub target: Target,
    pub verb: Verb,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub title: String,
    pub enabled: bool,
    pub action: Action,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub title: String,
    pub choices: Vec<Choice>,
    pub children: Vec<Entry>,
}
impl Entry {
    pub fn notice(title: &str) -> Self {
        Self {
            title: title.into(),
            choices: vec![],
            children: vec![],
        }
    }
    pub fn new(name: &str, location: &str, state: &str) -> Self {
        // Names may contain control characters; retain their exact identity only in actions.
        let name: String = name.chars().filter(|c| !c.is_control()).take(72).collect();
        Self {
            title: format!("{name} · {location} · {state}"),
            choices: vec![],
            children: vec![],
        }
    }
    pub fn add(&mut self, title: &str, target: &Target, verb: Verb, enabled: bool) {
        self.choices.push(Choice {
            title: title.into(),
            enabled,
            action: Action {
                target: target.clone(),
                verb,
            },
        });
    }
    fn permits(&self, action: &Action) -> bool {
        self.choices
            .iter()
            .any(|c| c.enabled && &c.action == action)
            || self.children.iter().any(|e| e.permits(action))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub virtual_machines: Vec<Entry>,
    pub containers: Vec<Entry>,
}
impl Snapshot {
    pub fn permits(&self, action: &Action) -> bool {
        self.virtual_machines
            .iter()
            .chain(&self.containers)
            .any(|e| e.permits(action))
    }
}
