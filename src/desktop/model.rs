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
    /// Current workspace, including a compositor's internal scratchpad workspace.
    pub workspace: Option<String>,
    pub focused: bool,
    pub minimized: Option<bool>,
    /// Whether the desktop currently represents this window as floating.
    #[serde(default)]
    pub floating: Option<bool>,
    /// Membership can remain true when the compositor shows the window.
    #[serde(default)]
    pub scratchpad: bool,
    /// A window both owned and currently hidden by aw-limiter.
    #[serde(default)]
    pub managed_hidden: bool,
    /// Adapter-specific ownership marker. On i3/Sway it also identifies the
    /// original workspace, independently of the current workspace.
    #[serde(default)]
    pub backend_tag: Option<String>,
}

impl Window {
    pub(crate) fn is_owned_scratchpad(&self) -> bool {
        self.backend_tag.is_some() || self.managed_hidden
    }

    pub(crate) fn same_application_identity(&self, other: &Self) -> bool {
        let expected = [
            (&self.desktop_app_id, &other.desktop_app_id),
            (&self.app_id, &other.app_id),
            (&self.class, &other.class),
            (&self.instance, &other.instance),
        ];
        let mut identity_present = false;
        for (expected, current) in expected {
            if let Some(expected) = expected.as_deref().filter(|value| !value.trim().is_empty()) {
                identity_present = true;
                if current.as_deref() != Some(expected) {
                    return false;
                }
            }
        }
        if let Some(pid) = self.pid {
            identity_present = true;
            if other.pid != Some(pid) {
                return false;
            }
        }
        identity_present
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn window() -> Window {
        Window {
            id: WindowId::new("session:42"),
            app_id: None,
            class: Some("Firefox".into()),
            instance: None,
            desktop_app_id: None,
            title: Some("unsaved document".into()),
            pid: None,
            workspace: None,
            focused: false,
            minimized: None,
            floating: None,
            scratchpad: false,
            managed_hidden: false,
            backend_tag: None,
        }
    }

    #[test]
    fn close_identity_revalidation_accepts_partial_event_data_but_rejects_changes() {
        let expected = window();
        let mut current = expected.clone();
        current.title = Some("new title".into());
        current.app_id = Some("org.mozilla.firefox".into());
        assert!(expected.same_application_identity(&current));

        current.class = Some("Another application".into());
        assert!(!expected.same_application_identity(&current));

        let mut empty = expected.clone();
        empty.class = None;
        assert!(!empty.same_application_identity(&current));
    }
}
