//! Construction of the public Grabr event channel.

#[cfg(test)]
use super::base::new_mpsc_bounded;
use super::base::new_mpsc_bounded_default;
use super::error::{EventResult, map_event_base_error};
use super::event_type::Event;
use super::grabr_rx::GrabrRx;
use super::grabr_tx::GrabrTx;

/// Creates a bounded lifecycle event channel returning the sender and receiver pair.
///
/// When the queue is full, `send` waits for space and `try_send` returns the unsent
/// event immediately.
///
/// # Errors
///
/// Returns [`super::error::EventError::ChannelUnavailable`] if the channel cannot be created.
pub fn new_channel() -> EventResult<(GrabrTx, GrabrRx)> {
	let (tx, rx) = new_mpsc_bounded_default::<Event>("grabr-events").map_err(map_event_base_error)?;
	Ok((GrabrTx { inner: tx }, GrabrRx { inner: rx }))
}

/// Creates a bounded lifecycle event channel returning the sender and receiver pair.
///
/// `capacity` is the number of events that can wait for the receiver. When the queue is
/// full, `send` waits for capacity and `try_send` returns the unsent event immediately.
///
/// <!-- Previous infallible constructor contract:
/// # Panics
///
/// Panics when `capacity` is zero, since the channel could never accept an event.
/// -->
/// Zero capacity returns [`super::error::EventError::ChannelUnavailable`].
#[cfg(test)]
fn new_channel_with_capacity(capacity: usize) -> EventResult<(GrabrTx, GrabrRx)> {
	match new_mpsc_bounded::<Event>("grabr-events", capacity) {
		Ok((tx, rx)) => Ok((GrabrTx { inner: tx }, GrabrRx { inner: rx })),

		// Previous infallible constructor assumption, superseded by base-layer validation:
		// Capacity is validated above, so the base layer cannot reject this channel.
		Err(error) => Err(map_event_base_error(error)),
	}
}

// region:    --- Tests

#[cfg(test)]
#[path = "channel_tests.rs"]
mod tests;

// endregion: --- Tests
