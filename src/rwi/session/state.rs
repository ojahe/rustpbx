use crate::rwi::auth::RwiIdentity;
use super::RwiCommandPayload;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct RwiSession {
    pub id: String,
    pub identity: RwiIdentity,
    pub subscribed_contexts: HashSet<String>,
    pub owned_calls: HashMap<String, CallOwnership>,
    pub created_at: std::time::Instant,
}

#[derive(Debug, Clone)]
pub struct CallOwnership {
    pub call_id: String,
    pub mode: OwnershipMode,
    pub created_at: std::time::Instant,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum OwnershipMode {
    Control,
    Listen,
    Whisper,
    Barge,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RwiRequest {
    pub action_id: String,
    #[serde(flatten)]
    pub payload: RwiCommandPayload,
}

impl RwiSession {
    pub fn new(identity: RwiIdentity) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            identity,
            subscribed_contexts: HashSet::new(),
            owned_calls: HashMap::new(),
            created_at: std::time::Instant::now(),
        }
    }

    pub fn subscribe(&mut self, contexts: Vec<String>) {
        for ctx in contexts {
            self.subscribed_contexts.insert(ctx);
        }
    }

    pub fn unsubscribe(&mut self, contexts: &[String]) {
        for ctx in contexts {
            self.subscribed_contexts.remove(ctx);
        }
    }

    pub fn owns_call(&self, call_id: &str) -> bool {
        self.owned_calls.contains_key(call_id)
    }

    pub fn claim_call(&mut self, call_id: String, mode: OwnershipMode) -> bool {
        if self.owned_calls.contains_key(&call_id) {
            return false;
        }
        let owned = CallOwnership {
            call_id: call_id.clone(),
            mode,
            created_at: std::time::Instant::now(),
        };
        self.owned_calls.insert(call_id, owned);
        true
    }

    pub fn release_call(&mut self, call_id: &str) -> bool {
        self.owned_calls.remove(call_id).is_some()
    }
}
