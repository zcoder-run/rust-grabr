use crate::engine::Operation;
use crate::{Error, Result};
use std::time::{Duration, Instant};

pub(super) struct RequestThrottle {
	delay: Duration,
	started: bool,
}

const DEFAULT_DELAY_MS: i32 = 100;
const CANCELLATION_CHECK_INTERVAL: Duration = Duration::from_millis(100);

/// Construction
impl RequestThrottle {
	pub(super) fn new(throttle_ms: Option<i32>) -> Result<Self> {
		let millis = u64::try_from(throttle_ms.unwrap_or(DEFAULT_DELAY_MS))
			.map_err(|_| Error::InvalidConfiguration("HTTP throttle_ms must be non-negative".into()))?;
		Ok(Self {
			delay: Duration::from_millis(millis),
			started: false,
		})
	}
}

/// Request pacing
impl RequestThrottle {
	pub(super) async fn before_request(&mut self, operation: &Operation) -> Result<()> {
		operation.check_deadline()?;
		if !self.started {
			self.started = true;
			return Ok(());
		}

		let started = Instant::now();
		loop {
			operation.check_deadline()?;
			let remaining = self.delay.saturating_sub(started.elapsed());
			if remaining.is_zero() {
				return Ok(());
			}

			// Bound each sleep so a dropped fetch can stop before a long throttle delay elapses.
			let mut wait = remaining.min(CANCELLATION_CHECK_INTERVAL);
			if let Some(deadline) = operation.deadline() {
				wait = wait.min(deadline.checked_duration_since(Instant::now()).ok_or(Error::Timeout)?);
			}
			tokio::time::sleep(wait).await;
		}
	}
}

// region:    --- Tests

#[cfg(test)]
mod tests {
	use super::*;
	use crate::FetchOptions;
	use std::future::{Future, poll_fn};
	use std::pin::pin;
	use std::task::Poll;

	type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

	#[tokio::test]
	async fn test_fetch_web_throttle_defaults_after_first_request() -> Result<()> {
		// -- Setup & Fixtures
		let operation = Operation::new(FetchOptions::default())?;
		let mut throttle = RequestThrottle::new(None)?;

		// -- Exec & Check
		let mut first = pin!(throttle.before_request(&operation));
		poll_fn(|cx| match first.as_mut().poll(cx) {
			Poll::Ready(result) => Poll::Ready(result),
			Poll::Pending => panic!("first HTTP request should not wait"),
		})
		.await?;
		Ok(())
	}

	#[tokio::test]
	async fn test_fetch_web_throttle_delays_each_later_request() -> Result<()> {
		// -- Setup & Fixtures
		let operation = Operation::new(FetchOptions::default())?;
		let mut throttle = RequestThrottle::new(None)?;
		throttle.before_request(&operation).await?;

		// -- Exec & Check
		for _ in 0..2 {
			let started = Instant::now();
			throttle.before_request(&operation).await?;
			assert!(started.elapsed() >= Duration::from_millis(100));
		}
		Ok(())
	}

	#[test]
	fn test_fetch_web_throttle_validates_and_accepts_zero() -> Result<()> {
		// -- Setup & Fixtures
		let operation = Operation::new(FetchOptions::default())?;
		let mut throttle = RequestThrottle::new(Some(0))?;

		// -- Exec & Check
		assert!(matches!(
			RequestThrottle::new(Some(-1)),
			Err(Error::InvalidConfiguration(_))
		));
		assert_eq!(RequestThrottle::new(Some(25))?.delay, Duration::from_millis(25));
		for _ in 0..3 {
			let mut wait = pin!(throttle.before_request(&operation));
			let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
			assert!(matches!(wait.as_mut().poll(&mut cx), Poll::Ready(Ok(()))));
		}
		Ok(())
	}

	#[tokio::test]
	async fn test_fetch_web_throttle_observes_operation_timeout() -> Result<()> {
		// -- Setup & Fixtures
		let mut throttle = RequestThrottle::new(Some(10_000))?;
		let operation = Operation::new(FetchOptions::default().with_timeout(Duration::from_millis(100)))?;
		throttle.before_request(&operation).await?;

		// -- Exec
		let result = tokio::time::timeout(Duration::from_secs(2), throttle.before_request(&operation)).await?;

		// -- Check
		assert!(matches!(result, Err(Error::Timeout)));
		Ok(())
	}
}

// endregion: --- Tests
