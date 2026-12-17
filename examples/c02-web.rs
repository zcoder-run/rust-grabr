use grabr::{FetchWebParams, fetch_web};
use simple_fs::ensure_dir;

const WEB_SOURCE: &str = "https://britesnow.com/";
// const WEB_SITE: &str = "https://docs.rs/gpui-component/1.0.0/gpui_component/";
const OUT_DIR: &str = "examples/.out/c02-web/";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
	ensure_dir(OUT_DIR)?;

	let page = fetch_web(FetchWebParams::new(WEB_SOURCE, OUT_DIR).with_html_to_md(true), None).await?;

	println!("HTTP changes made: {}", page.has_changes());
	Ok(())
}
