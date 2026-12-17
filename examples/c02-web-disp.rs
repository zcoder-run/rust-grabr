use grabr::{FetchWebParams, fetch_web};
use simple_fs::ensure_dir;

// const WEB_SITE: &str = "https://docs.rs/crate/genai/latest/json"; // for .zst
// const WEB_SITE: &str = "https://docs.rs/crate/genai/latest/json.gz";
const WEB_SITE: &str = "https://docs.rs/crate/genai/latest/download"; // html .zip doc
const OUT_DIR: &str = "examples/.out/c02-web-disp/";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
	ensure_dir(OUT_DIR)?;

	let page = fetch_web(FetchWebParams::new(WEB_SITE, OUT_DIR).with_html_to_md(true), None).await?;

	println!("HTTP changes made: {}", page.has_changes());
	Ok(())
}
