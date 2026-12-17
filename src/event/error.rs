//! Errors returned by Grabr lifecycle event endpoints.

use super::base::EventBaseError;
use derive_more::Display;

/// Result returned by a Grabr lifecycle event operation.
pub type EventResult<T> = core::result::Result<T, EventError>;

/// An error from a Grabr lifecycle event channel.
#[non_exhaustive]
#[derive(Debug, Display)]
pub enum EventError {
	/// No receiver remains for a send, or no sender or buffered event remains for a receive.
	#[display("Grabr event channel is closed")]
	ChannelClosed,

	/// The event channel cannot perform the operation for a reason other than closure.
	#[display("Grabr event channel is unavailable")]
	ChannelUnavailable,
}

impl std::error::Error for EventError {}

pub(super) fn map_event_base_error(error: EventBaseError) -> EventError {
	if error.is_disconnected() {
		EventError::ChannelClosed
	} else {
		EventError::ChannelUnavailable
	}
}
