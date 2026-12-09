use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WindowId(String);

impl WindowId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for WindowId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub id: WindowId,
    pub app_id: Option<String>,
    pub class: Option<String>,
    pub instance: Option<String>,
    pub desktop_app_id: Option<String>,
    pub title: Option<String>,
    pub pid: Option<u32>,
    pub workspace: Option<String>,
    pub focused: bool,
    pub minimized: Option<bool>,
    #[serde(default)]
    pub scratchpad: bool,
    #[serde(default)]
    pub managed_hidden: bool,
    #[serde(default)]
    pub backend_tag: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", content = "window", rename_all = "snake_case")]
pub enum WindowEvent {
    Opened(Window),
    Closed(WindowId),
    FocusChanged(Option<Window>),
    Updated(Window),
    BackendDisconnected,
    BackendReconnected,
}
