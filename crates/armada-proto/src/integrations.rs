//! Managed servers and skills. A Vault binding names a field.
//! The daemon reads its value only for the server that uses it.
use crate::CliKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Project,
    Host,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub item_id: String,
    pub field: String,
    /// A shared server needs its own item and field in each project.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub by_project: BTreeMap<String, (String, String)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Auth {
    None,
    #[serde(rename = "oauth")]
    OAuth,
    VaultHeader {
        header: String,
        binding: Binding,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Transport {
    Stdio { command: String, args: Vec<String>, env_bindings: BTreeMap<String, Binding> },
    Http { url: String, auth: Auth },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Mcp {
    List,
    Show { name: String },
    Add { name: String, transport: Transport, harnesses: Vec<CliKind> },
    Edit { name: String, transport: Transport, harnesses: Vec<CliKind> },
    Remove { name: String },
    Enable { name: String, harnesses: Vec<CliKind> },
    Disable { name: String, harnesses: Vec<CliKind> },
    Test { name: String },
    SignIn { name: String, harness: CliKind },
    Cancel { name: String },
    Finish { name: String, callback: Callback },
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Callback(pub String);

impl std::fmt::Debug for Callback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[private callback]")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Untested,
    NeedsSignIn,
    SignedIn { harness: CliKind },
    Ready { tools: usize },
    Failed,
    TimedOut,
    Unavailable,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub scope: Scope,
    #[serde(default)]
    pub projects: Vec<String>,
    pub revision: String,
    pub transport: Transport,
    pub harnesses: Vec<CliKind>,
    pub status: Status,
    pub tested_at: Option<i64>,
    /// Shared servers may have different Vault fields in each project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tested_project: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignIn {
    pub url: String,
    pub expires_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Support {
    Managed { browser_sign_in: bool },
    HostReadOnly,
    Unsupported,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Servers {
    pub support: BTreeMap<String, Support>,
    pub managed: Vec<Server>,
    pub antigravity_read_only: Vec<String>,
    pub affected_projects: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Skill {
    List,
    Show { name: String },
    Import { name: String, source: String, harnesses: Vec<CliKind>, preview: bool },
    Update { name: String, preview: bool },
    Assign { name: String, harnesses: Vec<CliKind> },
    Remove { name: String },
    Reload { name: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    BuiltIn,
    #[serde(rename = "local")]
    LegacyLocal,
    Imported {
        source: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CopyAt {
    pub folder: String,
    pub harnesses: Vec<CliKind>,
    pub conflict: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Installed {
    pub id: String,
    pub name: String,
    pub scope: Scope,
    #[serde(default)]
    pub projects: Vec<String>,
    pub origin: Origin,
    pub revision: String,
    pub copies: Vec<CopyAt>,
    pub files: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reload {
    NextStart,
    Conflict,
    Missing,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentSkill {
    pub tree_id: String,
    pub handle: String,
    pub harness: CliKind,
    pub revision: String,
    pub applies: Reload,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Skills {
    pub skills: Vec<Installed>,
    pub agents: Vec<AgentSkill>,
    pub preview: Option<String>,
}

/// The original request selects an entry by name in one project or globally.
/// A distinct method lets old daemons reject a change they cannot represent.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Selection {
    Global,
    Projects(Vec<String>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Server(Mcp),
    Skill(Skill),
}

impl Selection {
    pub fn request(self, request: crate::Request) -> crate::Request {
        use crate::Request;
        match request {
            Request::Mcp { tree_id, scope, change } => Request::Manage { tree_id, scope, selection: self, change: Change::Server(change) },
            Request::Skill { tree_id, scope, change } => Request::Manage { tree_id, scope, selection: self, change: Change::Skill(change) },
            _ => unreachable!("expected an integration request"),
        }
    }
}
