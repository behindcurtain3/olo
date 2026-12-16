//! Host account programs. A review names a fixed recipe. Clients never send installer text.
use crate::{AgentManifest, CliKind, Effort};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const REVISION: u32 = 1;
pub const ALL: [CliKind; 4] = [CliKind::Claude, CliKind::Codex, CliKind::Antigravity, CliKind::Pi];

pub struct Recipe {
    pub url: &'static str,
    pub interpreter: &'static str,
}

pub fn recipe(cli: CliKind) -> Option<Recipe> {
    let (url, interpreter) = match cli {
        CliKind::Claude => ("https://claude.ai/install.sh", "bash"),
        CliKind::Codex => ("https://chatgpt.com/codex/install.sh", "sh"),
        CliKind::Antigravity => ("https://antigravity.google/cli/install.sh", "bash"),
        CliKind::Pi => ("https://pi.dev/install.sh", "sh"),
        CliKind::Command => return None,
    };
    Some(Recipe { url, interpreter })
}

impl Recipe {
    pub fn preview(&self) -> String {
        let env = if self.url.contains("chatgpt.com") { "CODEX_NON_INTERACTIVE=1 " } else { "" };
        format!("curl -q -fsSL --proto =https --max-time 60 {} > installer.sh\n{env}{} installer.sh", self.url, self.interpreter)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub revision: u64,
    pub executable: Option<PathBuf>,
    pub prefix: Vec<String>,
    pub model: Option<String>,
    pub effort: Option<Effort>,
    pub program_mode: bool,
    pub sandbox: Option<String>,
    pub ask_person: bool,
    pub account_mcp: bool,
    pub disable_quota: bool,
    pub pi_folder: Option<PathBuf>,
    pub trust_project: bool,
    pub extra: Vec<String>,
    pub environment: Vec<(String, String)>,
}

/// These values belong to the new agent. Only the command remains a host preference.
impl Settings {
    pub fn seed(&self, manifest: &mut AgentManifest) {
        let cli = manifest.cli;
        if cli == CliKind::Command {
            return;
        }
        if manifest.model.is_none() {
            manifest.model.clone_from(&self.model);
        }
        if manifest.effort.is_none() {
            manifest.effort = self.effort;
        }
        if manifest.flags.is_empty() && !manifest.policy.explicit_flags {
            manifest.flags.clone_from(&self.extra);
        }
        for (name, value) in &self.environment {
            if !manifest.env_strip.contains(name) {
                manifest.env.entry(name.clone()).or_insert_with(|| value.clone());
            }
        }
        if cli == CliKind::Pi
            && !manifest.env_strip.iter().any(|k| k == "PI_CODING_AGENT_DIR")
            && let Some(path) = &self.pi_folder
        {
            manifest.env.entry("PI_CODING_AGENT_DIR".into()).or_insert_with(|| path.display().to_string());
        }
        let policy = &mut manifest.policy;
        if !policy.full_permissions {
            match cli {
                CliKind::Claude | CliKind::Antigravity => policy.program_mode = self.program_mode,
                CliKind::Pi => policy.trust_project = self.trust_project,
                CliKind::Codex if policy.sandbox.is_none() => {
                    policy.sandbox.clone_from(&self.sandbox);
                    policy.ask_person = self.ask_person;
                    policy.keep_reviewer = self.sandbox.is_some() && !self.ask_person;
                }
                _ => {}
            }
        }
        if cli == CliKind::Claude && self.account_mcp {
            policy.account_mcp = true;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Checking,
    Download,
    Install,
    Verify,
    Skills,
    Done,
    Stopped,
    Failed,
}

impl Step {
    pub fn active(self) -> bool {
        !matches!(self, Self::Done | Self::Stopped | Self::Failed)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Operation {
    pub id: String,
    pub step: Step,
    pub issue: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub host: String,
    pub user: String,
    pub cli: CliKind,
    pub recipe: u32,
    pub revision: u64,
    pub installed: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub target: Target,
    pub detected: Option<PathBuf>,
    pub custom: bool,
    pub checked: bool,
    pub owned: bool,
    pub version: Option<String>,
    pub issue: Option<String>,
    pub operation: Option<Operation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Editor {
    pub status: Status,
    pub settings: Settings,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Read,
    Defaults,
    Validate(Settings),
    Save(Settings),
    Install,
    Reinstall,
    Stop(String),
    Status(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub target: Target,
    pub action: Action,
}

/// Split the editable list without invoking a command interpreter.
pub fn arguments(text: &str) -> Result<Vec<String>, &'static str> {
    let mut out = vec![];
    let mut word = String::new();
    let mut quote = None;
    for c in text.chars() {
        match c {
            '$' | '`' | '|' | '&' | ';' | '<' | '>' | '(' | ')' | '\\' | '*' | '?' | '~' => return Err("Use literal arguments without shell commands or expansions."),
            c if c.is_control() => return Err("Keep the arguments on one line."),
            c if Some(c) == quote => quote = None,
            '"' | '\'' if quote.is_none() => quote = Some(c),
            ' ' if quote.is_none() => {
                if !word.is_empty() {
                    out.push(std::mem::take(&mut word))
                }
            }
            _ => word.push(c),
        }
    }
    if quote.is_some() {
        return Err("Close the quotation marks.");
    }
    if !word.is_empty() {
        out.push(word)
    }
    Ok(out)
}

pub fn quoted(args: &[String]) -> String {
    args.iter().map(|arg| if arg.contains(' ') { format!("\"{arg}\"") } else { arg.clone() }).collect::<Vec<_>>().join(" ")
}

/// Accept complete switches that cannot take a prompt or override a setting Armada controls.
pub fn extra_allowed(cli: CliKind, args: &[String]) -> bool {
    args.len() <= 64
        && args.iter().all(|v| {
            matches!(
                (cli, v.as_str()),
                (CliKind::Claude, "--verbose" | "--no-chrome") | (CliKind::Codex, "--no-alt-screen") | (CliKind::Antigravity, "--verbose") | (CliKind::Pi, "--verbose" | "--no-changelog")
            )
        })
}
