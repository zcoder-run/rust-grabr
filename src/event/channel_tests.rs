use crate::{Event, EventError, InvocationId, new_channel};

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn test_event_channel_new_channel_zero_capacity_panics() -> Result<()> {
	// -- Setup & Fixtures
	let result = std::panic::catch_unwind(|| new_channel(0));

	// -- Exec
	let payload = result.err().ok_or("Should panic when capacity is zero")?;

	// -- Check
	let message = payload
		.downcast_ref::<String>()
		.map(String::as_str)
		.or_else(|| payload.downcast_ref::<&str>().copied())
		.ok_or("Should panic with a text message")?;
	assert!(message.contains("got 0"), "message: {message}");
	Ok(())
}

#[tokio::test]
async fn test_event_channel_sender_clone_shares_receiver_stream() -> Result<()> {
	// -- Setup & Fixtures
	let (tx, mut rx) = new_channel(4);
	let tx_clone = tx.clone();
	let first_id = InvocationId::new();
	let second_id = InvocationId::new();

	// -- Exec
	tx.send(Event::FetchStarted {
		invocation_id: first_id,
	})
	.await?;
	tx_clone
		.send(Event::FetchStarted {
			invocation_id: second_id,
		})
		.await?;
	drop((tx, tx_clone));

	let first = rx.recv().await?;
	let second = rx.recv().await?;

	// -- Check
	assert_eq!(first.invocation_id(), first_id);
	assert_eq!(second.invocation_id(), second_id);
	assert!(matches!(first, Event::FetchStarted { .. }));
	assert!(matches!(second, Event::FetchStarted { .. }));
	Ok(())
}

#[test]
fn test_event_channel_sync_conversion_preserves_buffered_events() -> Result<()> {
	// -- Setup & Fixtures
	let (tx, rx) = new_channel(4);
	let invocation_id = InvocationId::new();
	assert!(tx.try_send(Event::FetchStarted { invocation_id })?.is_none());
	drop(tx);

	// -- Exec
	let rx = rx.into_sync();
	let event = rx.recv_sync()?;

	// -- Check
	assert_eq!(event.invocation_id(), invocation_id);
	assert!(matches!(event, Event::FetchStarted { .. }));
	assert!(matches!(rx.recv_sync(), Err(EventError::ChannelClosed)));
	Ok(())
}

#[test]
fn test_event_channel_sender_continues_after_sync_conversion() -> Result<()> {
	// -- Setup & Fixtures
	let (tx, rx) = new_channel(4);
	let rx = rx.into_sync();
	let invocation_id = InvocationId::new();

	// -- Exec
	assert!(tx.try_send(Event::FetchCompleted { invocation_id })?.is_none());
	drop(tx);
	let event = rx.recv_sync()?;

	// -- Check
	assert_eq!(event.invocation_id(), invocation_id);
	assert!(matches!(event, Event::FetchCompleted { .. }));
	Ok(())
}

#[tokio::test]
async fn test_event_channel_drains_buffered_events_before_closure() -> Result<()> {
	// -- Setup & Fixtures
	let (tx, mut rx) = new_channel(4);
	let invocation_id = InvocationId::new();
	tx.send(Event::FetchStarted { invocation_id }).await?;
	tx.send(Event::FetchCompleted { invocation_id }).await?;
	drop(tx);

	// -- Exec
	let started = rx.recv().await?;
	let completed = rx.recv().await?;
	let end = rx.recv().await;

	// -- Check
	assert!(matches!(started, Event::FetchStarted { .. }));
	assert!(matches!(completed, Event::FetchCompleted { .. }));
	assert!(matches!(end, Err(EventError::ChannelClosed)));
	Ok(())
}

#[test]
fn test_event_channel_try_send_full_queue_returns_unsent_event() -> Result<()> {
	// -- Setup & Fixtures
	let (tx, rx) = new_channel(1);
	let buffered_id = InvocationId::new();
	let unsent_id = InvocationId::new();
	assert!(rx.try_recv()?.is_none());

	// -- Exec
	assert!(
		tx.try_send(Event::FetchStarted {
			invocation_id: buffered_id
		})?
		.is_none()
	);
	let unsent = tx
		.try_send(Event::FetchFailed {
			invocation_id: unsent_id,
		})?
		.ok_or("Should recover the unsent event")?;
	let event = rx.try_recv()?.ok_or("Should receive the buffered event")?;

	// -- Check
	assert_eq!(event.invocation_id(), buffered_id);
	assert!(matches!(event, Event::FetchStarted { .. }));
	assert_eq!(unsent.invocation_id(), unsent_id);
	assert!(matches!(unsent, Event::FetchFailed { .. }));
	assert!(rx.try_recv()?.is_none());
	drop(tx);
	assert!(matches!(rx.try_recv(), Err(EventError::ChannelClosed)));
	Ok(())
}

#[tokio::test]
async fn test_event_channel_send_reports_disconnected_receiver() -> Result<()> {
	// -- Setup & Fixtures
	let (tx, rx) = new_channel(2);
	let sync_tx = tx.clone().into_sync();
	let event = Event::FetchStarted {
		invocation_id: InvocationId::new(),
	};
	drop(rx);

	// -- Exec & Check
	assert!(matches!(tx.try_send(event.clone()), Err(EventError::ChannelClosed)));
	assert!(matches!(tx.send(event.clone()).await, Err(EventError::ChannelClosed)));
	assert!(matches!(sync_tx.send_sync(event), Err(EventError::ChannelClosed)));
	Ok(())
}

#[tokio::test]
async fn test_event_channel_sender_conversion_shares_queue_with_async_sender() -> Result<()> {
	// -- Setup & Fixtures
	let (tx, mut rx) = new_channel(2);
	let sync_tx = tx.clone().into_sync().clone();
	let invocation_id = InvocationId::new();

	// -- Exec
	tokio::task::spawn_blocking(move || sync_tx.send_sync(Event::FetchStarted { invocation_id })).await??;
	tx.send(Event::FetchCompleted { invocation_id }).await?;
	drop(tx);

	// -- Check
	let started = rx.recv().await?;
	let completed = rx.recv().await?;
	assert!(matches!(started, Event::FetchStarted { .. }));
	assert!(matches!(completed, Event::FetchCompleted { .. }));
	assert_eq!(started.invocation_id(), invocation_id);
	assert_eq!(completed.invocation_id(), invocation_id);
	assert!(matches!(rx.recv().await, Err(EventError::ChannelClosed)));
	Ok(())
}
