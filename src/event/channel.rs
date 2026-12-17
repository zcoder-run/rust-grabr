//! Construction of the public Grabr event channel.

use super::base::new_mpsc_bounded;
use super::event_type::Event;
use super::grabr_rx::GrabrRx;
use super::grabr_tx::GrabrTx;

/// Creates a bounded lifecycle event channel returning the sender and receiver pair.
///
/// `capacity` is the number of events that can wait for the receiver. When the queue is
/// full, `send` waits for capacity and `try_send` returns the unsent event immediately.
///
/// # Panics
///
/// Panics when `capacity` is zero, since the channel could never accept an event.
pub fn new_channel(capacity: usize) -> (GrabrTx, GrabrRx) {
	if capacity == 0 {
		panic!("event channel capacity must be greater than zero, got {capacity}");
	}

	match new_mpsc_bounded::<Event>("grabr-events", capacity) {
		Ok((tx, rx)) => (GrabrTx { inner: tx }, GrabrRx { inner: rx }),

		// Capacity is validated above, so the base layer cannot reject this channel.
		Err(_error) => panic!("event channel with capacity {capacity} could not be created"),
	}
}

// region:    --- Tests

#[cfg(test)]
#[path = "channel_tests.rs"]
mod tests;

// endregion: --- Tests
