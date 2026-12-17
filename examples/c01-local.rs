use grabr::{FetchLocalParams, fetch_local};
use simple_fs::ensure_dir;

const OUT_DIR: &str = "examples/.out/c01-local/";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
	ensure_dir(OUT_DIR)?;

	let result = fetch_local(FetchLocalParams::new("./docs", OUT_DIR), None).await?;

	println!("Changes made: {:#?}", result);

	Ok(())
}
