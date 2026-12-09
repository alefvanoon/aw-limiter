use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::desktop::{backend::RestrictionReceipt, model::WindowId};

#[derive(Clone, Debug)]
pub(crate) struct RestrictedWindow {
    pub app_keys: BTreeSet<String>,
    pub receipt: RestrictionReceipt,
}

#[derive(Default)]
pub(crate) struct ControllerState {
    pub block_reasons: BTreeMap<String, BTreeSet<BlockReason>>,
    pub restricted_windows: HashMap<WindowId, RestrictedWindow>,
    pub close_requested: HashMap<WindowId, BTreeSet<String>>,
    pub in_flight: HashSet<WindowId>,
    pub connected: bool,
    pub focus_enabled: bool,
    pub budget_monitor_enabled: bool,
    pub budget_monitor_healthy: bool,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum BlockReason {
    Manual,
    Focus,
    Budget,
}
