use grabr::{FetchWebParams, fetch_web};
use simple_fs::ensure_dir;

const OUT_DIR: &str = "examples/.out/c02-web/";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
	ensure_dir(OUT_DIR)?;

	let page =
		fetch_web(FetchWebParams::new("https://docs.rs/genai/latest/genai/", OUT_DIR).with_html_to_md(true)).await?;

	println!("HTTP changes made: {}", page.has_changes());
	Ok(())
}
