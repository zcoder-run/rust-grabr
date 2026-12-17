//! Receiver endpoints for Grabr fetch lifecycle events.

use super::base::{MpscRx, SyncMpscRx};
use super::error::{EventResult, map_event_base_error};
use super::event_type::Event;

/// Receives lifecycle events for Grabr fetch invocations.
///
/// A receiver is single-owner and not clonable, so each event is observed once.
pub struct GrabrRx {
	pub(super) inner: MpscRx<Event>,
}

impl std::fmt::Debug for GrabrRx {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("GrabrRx").finish()
	}
}

impl GrabrRx {
	/// Receives the next lifecycle event.
	///
	/// Returns [`GrabrEventError::ChannelClosed`](super::GrabrEventError::ChannelClosed)
	/// once every sender handle is dropped and buffered events are drained.
	pub async fn recv(&mut self) -> EventResult<Event> {
		self.inner.recv().await.map_err(map_event_base_error)
	}

	/// Attempts to receive without blocking.
	///
	/// Returns `Ok(None)` if the queue is empty and a sender remains, or an error if
	/// the queue is empty and all senders have been dropped.
	pub fn try_recv(&self) -> EventResult<Option<Event>> {
		self.inner.try_recv().map_err(map_event_base_error)
	}

	/// Converts this receiver to blocking mode on the same queue, keeping buffered events.
	pub fn into_sync(self) -> GrabrSyncRx {
		GrabrSyncRx {
			inner: self.inner.into_sync_rx(),
		}
	}
}

/// Receives lifecycle events with blocking calls.
///
/// Blocking receive belongs on a dedicated thread or in a runtime's blocking-task API.
pub struct GrabrSyncRx {
	inner: SyncMpscRx<Event>,
}

impl std::fmt::Debug for GrabrSyncRx {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("GrabrSyncRx").finish()
	}
}

impl GrabrSyncRx {
	/// Blocks until the next lifecycle event arrives.
	///
	/// Returns [`GrabrEventError::ChannelClosed`](super::GrabrEventError::ChannelClosed)
	/// once every sender handle is dropped and buffered events are drained.
	/// This blocks the current thread while the queue is empty, so run it on a dedicated
	/// thread or through the runtime's blocking-task API.
	pub fn recv_sync(&self) -> EventResult<Event> {
		self.inner.recv_sync().map_err(map_event_base_error)
	}
}

// region:    --- Support

// endregion: --- Support
