use grabr::{Event, FetchWebParams, WebStrategy, fetch_web, new_channel};
use simple_fs::ensure_dir;

const OUT_DIR: &str = "examples/.out/c03-git/";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
	ensure_dir(OUT_DIR)?;

	let (tx, mut rx) = new_channel()?;
	let events = tokio::spawn(async move {
		while let Ok(event) = rx.recv().await {
			if let Event::Entry { entry, .. } = event {
				println!("Entry: {}", entry.dest_path());
			}
		}
	});

	let result = fetch_web(
		FetchWebParams::new("https://github.com/rust-lang/book/tree/main/src", OUT_DIR).with_strategy(WebStrategy::Git),
		Some(tx),
	)
	.await;
	events.await?;
	let result = result?;

	println!("Git changes made: {}", result.has_changes());
	Ok(())
}
