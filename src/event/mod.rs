//! Grabr fetch lifecycle events.
//!
//! `new_channel` creates a bounded channel and returns the matching `GrabrTx` and `GrabrRx`.
//! `event::base` stays private to this module, so callers only see the domain endpoints
//! re-exported from the crate root.

// region:    --- Modules

mod base;
mod channel;
mod error;
mod event_type;
mod grabr_rx;
mod grabr_tx;

pub use channel::new_channel;
pub use error::{EventError, EventResult};
pub use event_type::{Entry, Event, InvocationId};
pub use grabr_rx::{GrabrRx, GrabrSyncRx};
pub use grabr_tx::{GrabrSyncTx, GrabrTx};

// endregion: --- Modules
