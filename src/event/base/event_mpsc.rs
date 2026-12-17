//! Asynchronous multi-producer channel endpoint wrappers.

use super::event_base_error::{EventBaseError, EventBaseResult};
use super::support;
use crossfire::{AsyncRx, MAsyncTx, MTx, Rx, mpsc};

// region:    --- Factories

/// Creates a bounded asynchronous MPSC channel.
///
/// `capacity` is the number of queued messages and must be greater than zero.
/// A zero capacity returns [`EventBaseError::InvalidCapacity`].
pub(crate) fn new_mpsc_bounded<T>(
	name: &'static str,
	capacity: usize,
) -> EventBaseResult<(MpscTx<T>, MpscRx<T>)>
where
	T: Send + 'static,
{
	if capacity == 0 {
		return Err(EventBaseError::InvalidCapacity { name, capacity });
	}
	let (tx, rx) = mpsc::bounded_async::<T>(capacity);
	Ok((MpscTx { inner: tx, name }, MpscRx { inner: rx, name }))
}

// endregion: --- Factories

// region:    --- MpscTx Implementations

/// Multi-producer sender. Clonable, allowing multiple senders.
pub(crate) struct MpscTx<T: Send + 'static> {
	inner: MAsyncTx<mpsc::Array<T>>,
	name: &'static str,
}

// Implemented manually because deriving Clone can unnecessarily require T: Clone,
// while cloning a channel handle does not clone its queued messages.
impl<T: Send + 'static> Clone for MpscTx<T> {
	fn clone(&self) -> Self {
		Self {
			inner: self.inner.clone(),
			name: self.name,
		}
	}
}

impl<T> MpscTx<T>
where
	T: Send + 'static,
{
	/// Sends asynchronously, waiting while the bounded queue is full.
	pub(crate) async fn send(&self, message: T) -> EventBaseResult<()>
	where
		T: Unpin,
	{
		support::handle_send_result(self.inner.send(message).await, self.name)
	}

	/// Attempts to send without blocking, returning the message when the channel is full.
	///
	/// Returns [`EventBaseError::TxDisconnected`] when every receiver has
	/// disconnected. The message is not recovered in that case.
	pub(crate) fn try_send(&self, message: T) -> EventBaseResult<Option<T>> {
		support::handle_try_send_result(self.inner.try_send(message), self.name)
	}

	/// Converts this sender handle to blocking mode without changing the channel.
	pub(crate) fn into_sync_tx(self) -> SyncMpscTx<T> {
		SyncMpscTx {
			inner: self.inner.into_blocking(),
			name: self.name,
		}
	}
}

// endregion: --- MpscTx Implementations

// region:    --- MpscRx Implementations

/// Single-consumer receiver. Not clonable.
pub(crate) struct MpscRx<T: Send + 'static> {
	inner: AsyncRx<mpsc::Array<T>>,
	name: &'static str,
}

impl<T: Send + 'static> std::fmt::Debug for MpscRx<T> {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("MpscRx").field("name", &self.name).finish()
	}
}

impl<T> MpscRx<T>
where
	T: Send + 'static,
{
	/// Mutable access keeps the receive future `Send` without requiring this single-consumer receiver to be `Sync`.
	///
	/// Returns [`EventBaseError::RxDisconnected`] after every sender has
	/// disconnected and no queued message remains.
	pub(crate) async fn recv(&mut self) -> EventBaseResult<T> {
		support::handle_recv_result(self.inner.recv().await, self.name)
	}

	/// Attempts to receive without blocking, returning `None` while the queue is empty and connected.
	pub(crate) fn try_recv(&self) -> EventBaseResult<Option<T>> {
		support::handle_try_recv_result(self.inner.try_recv(), self.name)
	}

	/// Converts the sole receiver to blocking mode without changing the channel.
	pub(crate) fn into_sync_rx(self) -> SyncMpscRx<T> {
		SyncMpscRx {
			inner: self.inner.into_blocking(),
			name: self.name,
		}
	}
}

// endregion: --- MpscRx Implementations

// region:    --- Synchronous MPSC Sender

pub(crate) struct SyncMpscTx<T: Send + 'static> {
	inner: MTx<mpsc::Array<T>>,
	name: &'static str,
}

impl<T: Send + 'static> Clone for SyncMpscTx<T> {
	fn clone(&self) -> Self {
		Self {
			inner: self.inner.clone(),
			name: self.name,
		}
	}
}

impl<T: Send + 'static> SyncMpscTx<T> {
	/// Sends a message, blocking the current thread while the queue is full.
	pub(crate) fn send_sync(&self, message: T) -> EventBaseResult<()> {
		support::handle_send_result(self.inner.send(message), self.name)
	}
}

// endregion: --- Synchronous MPSC Sender

// region:    --- Synchronous MPSC Receiver

pub(crate) struct SyncMpscRx<T: Send + 'static> {
	inner: Rx<mpsc::Array<T>>,
	name: &'static str,
}

/// Blocking receive operations.
impl<T: Send + 'static> SyncMpscRx<T> {
	/// Receives a message, blocking the current thread while the queue is empty and connected.
	pub(crate) fn recv_sync(&self) -> EventBaseResult<T> {
		support::handle_recv_result(self.inner.recv(), self.name)
	}
}

// endregion: --- Synchronous MPSC Receiver

// region:    --- Tests

#[cfg(test)]
mod tests {
	type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

	use super::*;

	#[tokio::test]
	async fn test_event_base_mpsc_try_send_and_recv() -> Result<()> {
		// -- Setup & Fixtures
		let (tx, mut rx) = new_mpsc_bounded::<u32>("mpsc-test", 1)?;

		// -- Exec
		let unsent = tx.try_send(42)?;
		let value = rx.recv().await?;

		// -- Check
		assert!(unsent.is_none());
		assert_eq!(value, 42);
		Ok(())
	}

	#[tokio::test]
	async fn test_event_base_mpsc_sender_disconnection() -> Result<()> {
		// -- Setup & Fixtures
		let (tx, rx) = new_mpsc_bounded::<u32>("mpsc-tx-disconnect-test", 1)?;
		drop(rx);

		// -- Exec
		let error = tx.try_send(7).err().ok_or("Should report a send disconnection")?;

		// -- Check
		assert!(error.is_disconnected());
		assert_eq!(
			error.to_string(),
			"channel `mpsc-tx-disconnect-test` receiver disconnected"
		);
		Ok(())
	}

	#[tokio::test]
	async fn test_event_base_mpsc_receiver_disconnection() -> Result<()> {
		// -- Setup & Fixtures
		let (tx, mut rx) = new_mpsc_bounded::<u32>("mpsc-rx-disconnect-test", 1)?;
		drop(tx);

		// -- Exec
		let error = rx.recv().await.err().ok_or("Should report a receive disconnection")?;

		// -- Check
		assert!(error.is_disconnected());
		assert_eq!(
			error.to_string(),
			"channel `mpsc-rx-disconnect-test` sender disconnected"
		);
		Ok(())
	}

	#[test]
	fn test_event_base_mpsc_invalid_capacity() -> Result<()> {
		// -- Setup & Fixtures
		let result = new_mpsc_bounded::<u32>("mpsc-capacity-test", 0);

		// -- Exec
		let error = result.err().ok_or("Should reject zero capacity")?;

		// -- Check
		assert!(matches!(
			error,
			EventBaseError::InvalidCapacity {
				name: "mpsc-capacity-test",
				capacity: 0
			}
		));
		Ok(())
	}
}

// endregion: --- Tests
