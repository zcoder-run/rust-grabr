//! Application-owned channel facade over Crossfire.
//!
//! This is the Level 1 messaging layer of the event design. The public endpoints in
//! `crate::event` are Level 3 types that own the endpoints exposed here.
//!
//! Only the bounded MPSC pieces Grabr calls are exposed: channel construction,
//! asynchronous and nonblocking operations, and conversion to blocking endpoints.
//! Operations translate peer disconnections into base errors.
//! The private MPSC facade also retains the Rust10x sample's endpoint operations.

// region:    --- Modules

mod common;
mod event_base_error;
mod event_mpsc;
mod support;

use common::DEFAULT_CAPACITY;
pub(crate) use event_base_error::EventBaseError;
pub(crate) use event_mpsc::{MpscRx, MpscTx, SyncMpscRx, SyncMpscTx, new_mpsc_bounded_default};
#[cfg(test)]
pub(crate) use event_mpsc::new_mpsc_bounded;

// endregion: --- Modules
