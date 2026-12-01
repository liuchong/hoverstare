//! Thread-safe telemetry and call budget tracking for LoopbackRelay (spec 21).

use std::sync::{Arc, Mutex};

use crate::agent::Usage;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailoverEvent {
    pub from_provider: String,
    pub to_provider: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default)]
pub struct RelayTelemetry {
    pub calls: u32,
    pub usage: Usage,
    pub active_provider: String,
    pub failover_events: Vec<FailoverEvent>,
}

#[derive(Debug, Clone)]
pub struct SharedTelemetry {
    inner: Arc<Mutex<RelayTelemetry>>,
}

impl SharedTelemetry {
    pub fn new(initial_provider: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(RelayTelemetry {
                active_provider: initial_provider.into(),
                ..Default::default()
            })),
        }
    }

    /// Increment call count if under `max_calls`. Returns `None` when exhausted.
    pub fn try_reserve_call(&self, max_calls: Option<u32>) -> Option<u32> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(limit) = max_calls
            && guard.calls >= limit
        {
            return None;
        }
        guard.calls += 1;
        Some(guard.calls)
    }

    pub fn record_usage(&self, usage: Usage) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.usage.add(usage);
    }

    pub fn set_active_provider(&self, name: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !name.is_empty() {
            guard.active_provider = name.to_string();
        }
    }

    pub fn record_failover(&self, from: &str, to: &str, reason: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.failover_events.push(FailoverEvent {
            from_provider: from.to_string(),
            to_provider: to.to_string(),
            reason: reason.to_string(),
        });
    }

    pub fn snapshot(&self) -> RelayTelemetry {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}
