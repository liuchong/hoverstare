//! In-process loopback protocol relay and failover server (spec 21).

pub mod bridge;
pub mod server;
pub mod telemetry;

pub use server::{RelayConfig, RelayHandle};
pub use telemetry::{FailoverEvent, RelayTelemetry, SharedTelemetry};
