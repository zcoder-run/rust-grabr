use crate::{FetchResult, FetchS3Params, Result};

/// Reserved entry point for S3 retrieval.
///
/// # Panics
///
/// Panics when awaited. S3 retrieval is not implemented.
pub async fn fetch_s3(_params: FetchS3Params) -> Result<FetchResult> {
	todo!("S3 retrieval is not implemented")
}
