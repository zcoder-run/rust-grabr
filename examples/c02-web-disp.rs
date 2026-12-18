use grabr::{Event, FetchWebParams, fetch_web, new_channel};
use simple_fs::ensure_dir;

// const WEB_SITE: &str = "https://docs.rs/crate/genai/latest/json"; // for .zst
// const WEB_SITE: &str = "https://docs.rs/crate/genai/latest/json.gz";
const WEB_SITE: &str = "https://docs.rs/crate/genai/latest/download"; // html .zip doc
const OUT_DIR: &str = "examples/.out/c02-web-disp/";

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

	let outcome = fetch_web(FetchWebParams::new(WEB_SITE, OUT_DIR).with_html_to_md(true), Some(tx)).await;
	events.await?;
	let outcome = outcome?;

	println!("HTTP changes made: {:#?}", outcome);
	Ok(())
}
