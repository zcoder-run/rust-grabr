use grabr::{FetchWebParams, WebStrategy, fetch_web};
use simple_fs::ensure_dir;

const OUT_DIR: &str = "examples/.out/c03-git/";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
	ensure_dir(OUT_DIR)?;

	let result = fetch_web(
		FetchWebParams::new(
			"https://github.com/rust-lang/book/tree/main/src",
			OUT_DIR,
		)
		.with_strategy(WebStrategy::Git),
	)
	.await?;

	println!("Git changes made: {}", result.has_changes());
	Ok(())
}
