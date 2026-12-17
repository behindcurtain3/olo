//! Preferences for Browser. No setting grants access to a device.
//! The desktop's handler for links belongs to Default Apps.

use super::OmittedFlag;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Search {
    #[default]
    DuckDuckGo,
    Google,
    Bing,
    Brave,
}

impl Search {
    pub const ALL: [Self; 4] = [Self::DuckDuckGo, Self::Google, Self::Bing, Self::Brave];

    pub fn name(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Google => "Google",
            Self::Bing => "Bing",
            Self::Brave => "Brave Search",
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sleep {
    OneMinute,
    #[default]
    FiveMinutes,
    FifteenMinutes,
}

impl Sleep {
    pub const ALL: [Self; 3] = [Self::OneMinute, Self::FiveMinutes, Self::FifteenMinutes];

    pub fn minutes(self) -> u64 {
        match self {
            Self::OneMinute => 1,
            Self::FiveMinutes => 5,
            Self::FifteenMinutes => 15,
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Blocks {
    pub camera: bool,
    pub microphone: bool,
    pub location: bool,
    pub notifications: bool,
    pub clipboard: bool,
    pub display: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserSettings {
    pub search: Search,
    pub local_suggestions: bool,
    pub sleep: Sleep,
    pub release_sleepers: bool,
    pub visits: bool,
    pub accounts: bool,
    pub save_logins: bool,
    pub blocks: Blocks,
    pub show_downloads: bool,
    pub download_notifications: bool,
    #[serde(skip)]
    #[doc(hidden)]
    pub omitted: OmittedFlag,
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self {
            search: Search::default(),
            local_suggestions: true,
            sleep: Sleep::default(),
            release_sleepers: true,
            visits: true,
            accounts: true,
            save_logins: true,
            blocks: Blocks::default(),
            show_downloads: false,
            download_notifications: true,
            omitted: OmittedFlag(false),
        }
    }
}

impl BrowserSettings {
    pub(crate) fn omitted() -> Self {
        Self { omitted: OmittedFlag(true), ..Self::default() }
    }
}
