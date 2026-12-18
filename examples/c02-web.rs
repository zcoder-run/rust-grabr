use grabr::{Event, FetchWebParams, fetch_web, new_channel};
use simple_fs::ensure_dir;

const WEB_SOURCE: &str = "https://britesnow.com/";
// const WEB_SITE: &str = "https://docs.rs/gpui-component/1.0.0/gpui_component/";
const OUT_DIR: &str = "examples/.out/c02-web/";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
	ensure_dir(OUT_DIR)?;

	let (tx, mut rx) = new_channel()?;
	let events = tokio::spawn(async move {
		while let Ok(event) = rx.recv().await {
			if let Event::Entry { entry, .. } = event {
				println!("Entry:\n From: {}\n   To: {}", entry.source(), entry.dest_path());
			}
		}
	});

	let page = fetch_web(FetchWebParams::new(WEB_SOURCE, OUT_DIR).with_html_to_md(true), Some(tx)).await;
	events.await?;
	let page = page?;

	println!("HTTP changes made: {}", page.has_changes());
	Ok(())
}
