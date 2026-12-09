use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Capabilities {
    pub list_windows: bool,
    pub focused_window: bool,
    pub window_events: bool,
    pub hide: bool,
    pub minimize: bool,
    pub restore: bool,
    pub close: bool,
}

impl Capabilities {
    pub fn can_restrict(self) -> bool {
        self.hide || self.minimize || self.close
    }
}
