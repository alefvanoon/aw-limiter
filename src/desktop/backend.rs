use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::{
    desktop::{
        capabilities::Capabilities,
        model::{Window, WindowEvent, WindowId},
    },
    error::Result,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestrictionStrategy {
    Auto,
    Hide,
    Minimize,
}

impl RestrictionStrategy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Hide => "hide",
            Self::Minimize => "minimize",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RestrictionReceipt {
    pub window_id: WindowId,
    pub strategy: RestrictionStrategy,
    #[serde(default)]
    pub backend_data: Value,
}

pub type WindowEventStream = mpsc::Receiver<WindowEvent>;

#[async_trait]
pub trait DesktopBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;

    async fn health_check(&self) -> Result<()>;
    async fn list_windows(&self) -> Result<Vec<Window>>;
    async fn focused_window(&self) -> Result<Option<Window>>;
    async fn subscribe(&self) -> Result<WindowEventStream>;
    /// Release any singleton endpoint owned by this backend before the daemon
    /// creates a replacement instance after a disconnect. Most backends own no
    /// daemon-side endpoint and can keep the default implementation.
    async fn prepare_for_reconnect(&self) -> Result<()> {
        Ok(())
    }
    async fn restrict_window(
        &self,
        id: &WindowId,
        strategy: RestrictionStrategy,
    ) -> Result<RestrictionReceipt>;
    /// Apply a reversible restriction using a window from the current inventory.
    async fn restrict_snapshot_window(
        &self,
        window: &Window,
        strategy: RestrictionStrategy,
    ) -> Result<RestrictionReceipt> {
        self.restrict_window(&window.id, strategy).await
    }
    /// Send the window manager's normal close request. This is intentionally
    /// separate from reversible hide/minimize restrictions.
    async fn request_close_window(&self, id: &WindowId) -> Result<()>;
    /// Revalidate the identity from policy's snapshot when the backend supports it.
    async fn request_close_snapshot_window(&self, window: &Window) -> Result<()> {
        self.request_close_window(&window.id).await
    }
    async fn restore_window(&self, receipt: &RestrictionReceipt) -> Result<()>;

    /// Restore only restrictions that the backend can positively identify as
    /// owned by aw-limiter and left behind by a previous daemon process.
    async fn recover_orphaned_restrictions(&self) -> Result<usize>;
}
