//! Exchange connectivity: normalized market-data WebSocket feeds for 16 venues
//! and signed REST execution clients for the majors.

pub mod common;
pub mod credentials;
pub mod exec;
pub mod md;
pub mod registry;
pub mod ws;

pub use credentials::Credentials;
pub use exec::{ExecutionClient, PlaceAck, VenueOrder};
pub use registry::{ensure_crypto_provider, execution_client, market_data_protocols, supports_execution, supports_kind};
pub use ws::{run_feed, FeedHandle, ReconnectRequested, WsProtocol};
