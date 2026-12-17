//! Sender endpoint for Grabr fetch lifecycle events.

use super::base::{MpscTx, SyncMpscTx};
use super::error::{EventResult, map_event_base_error};
use super::event_type::Event;

/// Sends lifecycle events for Grabr fetch invocations.
///
/// Cloning is cheap and shares the same bounded queue, so independent fetches and
/// tasks can each hold their own sender handle.
#[derive(Clone)]
pub struct GrabrTx {
	pub(super) inner: MpscTx<Event>,
}

impl std::fmt::Debug for GrabrTx {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("GrabrTx").finish()
	}
}

impl GrabrTx {
	/// Sends a lifecycle event, waiting asynchronously for queue capacity.
	///
	/// Returns [`GrabrEventError::ChannelClosed`](super::GrabrEventError::ChannelClosed)
	/// if the receiver has been dropped. The event is not recovered on error.
	pub async fn send(&self, event: Event) -> EventResult<()> {
		self.inner.send(event).await.map_err(map_event_base_error)
	}

	/// Attempts to send without blocking.
	///
	/// Returns `Ok(None)` if queued or `Ok(Some(event))` if the queue is full.
	/// If the receiver has been dropped, returns an error without recovering the event.
	pub fn try_send(&self, event: Event) -> EventResult<Option<Event>> {
		self.inner.try_send(event).map_err(map_event_base_error)
	}

	/// Converts this sender handle to blocking mode on the same queue.
	pub fn into_sync(self) -> GrabrSyncTx {
		GrabrSyncTx {
			inner: self.inner.into_sync_tx(),
		}
	}
}

/// Sends lifecycle events with blocking calls. Cloning shares the same queue.
#[derive(Clone)]
pub struct GrabrSyncTx {
	inner: SyncMpscTx<Event>,
}

impl std::fmt::Debug for GrabrSyncTx {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("GrabrSyncTx").finish()
	}
}

impl GrabrSyncTx {
	/// Sends a lifecycle event, blocking the current thread while the queue is full.
	///
	/// Run this on a dedicated thread or through the runtime's blocking-task API.
	/// If the receiver has been dropped, returns an error without recovering the event.
	pub fn send_sync(&self, event: Event) -> EventResult<()> {
		self.inner.send_sync(event).map_err(map_event_base_error)
	}
}
