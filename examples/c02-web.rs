use grabr::{fetch_web, FetchWebParams, WebStrategy};

async fn fetch_web_examples() -> Result<(), Box<dyn std::error::Error>> {
    let page = fetch_web(FetchWebParams::new(
        "https://example.com/guide.html",
        "./vendor/guide",
    ))
    .await?;
    let git_tree = fetch_web(
        FetchWebParams::new(
            "https://github.com/rust-lang/book/tree/main/src",
            "./vendor/book-src",
        )
        .with_strategy(WebStrategy::Git),
    )
    .await?;

    println!("HTTP changes made: {}", page.has_changes());
    println!("Git changes made: {}", git_tree.has_changes());
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(fetch_web_examples())
}
