//! Concurrent, shared state bus (the "n8n memory").
//!
//! Three scopes:
//! - `run`: scoped to one workflow run (scratch space)
//! - `workflow`: scoped to the workflow definition, shared across runs
//! - `global`: shared across workflows and the main agent

use dashmap::DashMap;
use serde_json::Value;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StateScope {
    Run,
    Workflow,
    Global,
}

impl StateScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            StateScope::Run => "run",
            StateScope::Workflow => "workflow",
            StateScope::Global => "global",
        }
    }
}

/// Thread-safe concurrent map; readers and writers never block each other
/// across different keys.
#[derive(Clone, Default)]
pub struct StateBus {
    inner: Arc<DashMap<String, Value>>,
}

impl StateBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, key: impl Into<String>, value: Value) {
        self.inner.insert(key.into(), value);
    }

    pub fn get(&self, key: &str) -> Option<Value> {
        self.inner.get(key).map(|entry| entry.value().clone())
    }

    pub fn get_text(&self, key: &str) -> Option<String> {
        match self.get(key) {
            Some(Value::String(text)) => Some(text),
            Some(other) => Some(other.to_string()),
            None => None,
        }
    }

    pub fn remove(&self, key: &str) -> Option<Value> {
        self.inner.remove(key).map(|(_, value)| value)
    }

    pub fn keys(&self) -> Vec<String> {
        self.inner.iter().map(|entry| entry.key().clone()).collect()
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }
}

impl std::fmt::Debug for StateBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StateBus")
            .field("entries", &self.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_get_round_trip() {
        let bus = StateBus::new();
        bus.set("target_ip", Value::String("10.0.0.1".into()));
        assert_eq!(bus.get_text("target_ip").as_deref(), Some("10.0.0.1"));
        assert_eq!(bus.len(), 1);
        bus.remove("target_ip");
        assert!(bus.is_empty());
    }

    #[test]
    fn clones_share_state() {
        let bus = StateBus::new();
        let clone = bus.clone();
        bus.set("k", Value::Bool(true));
        assert_eq!(clone.get("k"), Some(Value::Bool(true)));
    }
}
