use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use uuid::Uuid;

use super::WebsiteBlockRule;

pub(crate) const VERSION: u16 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct RuleSnapshot {
    pub version: u16,
    pub revision: u64,
    pub rules: Vec<WebsiteBlockRule>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RuleAcknowledgement {
    pub version: u16,
    pub revision: u64,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct BridgeStatus {
    connected: bool,
    state: BridgeState,
    revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum BridgeState {
    Disconnected,
    Pending,
    Applied,
    Failed,
}

type Clients = Arc<Mutex<BTreeMap<Uuid, Option<RuleAcknowledgement>>>>;

#[derive(Clone)]
pub struct WebsiteBridge {
    rules: watch::Sender<RuleSnapshot>,
    clients: Clients,
}

impl Default for WebsiteBridge {
    fn default() -> Self {
        Self {
            rules: watch::Sender::new(RuleSnapshot {
                version: VERSION,
                revision: 0,
                rules: Vec::new(),
            }),
            clients: Arc::default(),
        }
    }
}

impl WebsiteBridge {
    pub(crate) fn update(&self, rules: Vec<WebsiteBlockRule>) {
        self.rules.send_if_modified(|snapshot| {
            if snapshot.rules == rules {
                return false;
            }
            snapshot.revision += 1;
            snapshot.rules = rules;
            true
        });
    }

    pub(crate) fn subscribe(&self) -> (watch::Receiver<RuleSnapshot>, BridgeClient) {
        let id = Uuid::new_v4();
        self.clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, None);
        (
            self.rules.subscribe(),
            BridgeClient {
                id,
                clients: self.clients.clone(),
            },
        )
    }

    pub(crate) fn status(&self) -> BridgeStatus {
        let revision = self.rules.borrow().revision;
        let clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        let current = clients
            .values()
            .filter_map(|ack| ack.as_ref())
            .filter(|ack| ack.revision == revision);
        let error = current.clone().find_map(|ack| ack.error.clone());
        let state = if clients.is_empty() {
            BridgeState::Disconnected
        } else if error.is_some() {
            BridgeState::Failed
        } else if current.count() == clients.len() {
            BridgeState::Applied
        } else {
            BridgeState::Pending
        };
        BridgeStatus {
            connected: !clients.is_empty(),
            state,
            revision,
            error,
        }
    }

    pub(crate) fn connected(&self) -> bool {
        self.status().connected
    }

    #[cfg(test)]
    pub(crate) fn rules(&self) -> Vec<WebsiteBlockRule> {
        self.rules.borrow().rules.clone()
    }
}

pub(crate) struct BridgeClient {
    id: Uuid,
    clients: Clients,
}

impl BridgeClient {
    pub(crate) fn acknowledge(&self, mut ack: RuleAcknowledgement) {
        // Browser errors can contain arbitrary text. Bound the amount retained for diagnostics.
        ack.error = ack.error.map(|error| error.chars().take(300).collect());
        let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(previous) = clients.get_mut(&self.id) {
            if previous
                .as_ref()
                .is_none_or(|old| old.revision <= ack.revision)
            {
                *previous = Some(ack);
            }
        }
    }
}

impl Drop for BridgeClient {
    fn drop(&mut self) {
        self.clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ack(revision: u64, error: Option<&str>) -> RuleAcknowledgement {
        RuleAcknowledgement {
            version: VERSION,
            revision,
            error: error.map(str::to_owned),
        }
    }

    #[test]
    fn reports_pending_applied_failed_and_disconnected_states_by_revision() {
        let bridge = WebsiteBridge::default();
        assert_eq!(bridge.status().state, BridgeState::Disconnected);

        let (rules, client) = bridge.subscribe();
        assert_eq!(bridge.status().state, BridgeState::Pending);
        client.acknowledge(ack(0, None));
        assert_eq!(bridge.status().state, BridgeState::Applied);

        bridge.update(vec![WebsiteBlockRule {
            host: "example.org".into(),
            reason: "focus".into(),
        }]);
        assert_eq!(rules.borrow().revision, 1);
        assert_eq!(bridge.status().state, BridgeState::Pending);
        client.acknowledge(ack(0, Some("stale failure")));
        assert_eq!(bridge.status().state, BridgeState::Pending);
        client.acknowledge(ack(1, None));
        assert_eq!(bridge.status().state, BridgeState::Applied);
        client.acknowledge(ack(1, Some("DNR unavailable")));
        assert_eq!(bridge.status().state, BridgeState::Failed);
        assert_eq!(bridge.status().error.as_deref(), Some("DNR unavailable"));

        drop(client);
        assert_eq!(bridge.status().state, BridgeState::Disconnected);
    }
}
