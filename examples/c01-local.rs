use grabr::{Event, FetchLocalParams, fetch_local, new_channel};
use simple_fs::ensure_dir;

const OUT_DIR: &str = "examples/.out/c01-local/";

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

	let result = fetch_local(FetchLocalParams::new("./docs", OUT_DIR), Some(tx)).await;
	events.await?;

	let result = result?;

	println!("Changes made: {:#?}", result);

	Ok(())
}
