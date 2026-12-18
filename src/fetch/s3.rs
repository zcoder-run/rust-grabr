use crate::{FetchOutcome, FetchS3Params, GrabrTx, Result};

/// Reserved entry point for S3 retrieval.
///
/// The optional event sender is unused. This function emits no events.
///
/// # Panics
///
/// Panics when awaited. S3 retrieval is not implemented.
pub async fn fetch_s3(_params: FetchS3Params, _tx: impl Into<Option<GrabrTx>>) -> Result<FetchOutcome> {
	todo!("S3 retrieval is not implemented")
}
