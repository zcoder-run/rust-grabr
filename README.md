# grabr

`grabr` is an asynchronous Rust library for fetching content into local directories and synchronizing repeat fetches without silently overwriting local changes.

## Example

Inside an async function returning `grabr::Result<()>`:

Use `fetch_web` for an HTTP resource or a supported Git URL. The example explicitly selects Git retrieval for a repository tree.

```rust
use grabr::{fetch_local, fetch_web, FetchLocalParams, FetchWebParams, WebStrategy};

async fn mirror_docs() -> grabr::Result<()> {
    let result = fetch_local(FetchLocalParams::new("./docs", "./vendor/docs"), None).await?;
    println!("Changes made: {}", result.has_changes());
    Ok(())
}

async fn fetch_web_examples() -> grabr::Result<()> {
    let page = fetch_web(
        FetchWebParams::new("https://example.com/guide.html", "./vendor/guide"),
        None,
    )
    .await?;
    let git_tree = fetch_web(
        FetchWebParams::new(
            "https://github.com/rust-lang/book/tree/main/src",
            "./vendor/book-src",
        )
        .with_strategy(WebStrategy::Git),
        None,
    )
    .await?;

    println!("HTTP changes made: {}", page.has_changes());
    println!("Git changes made: {}", git_tree.has_changes());
    Ok(())
}
```

## Lifecycle events

Pass `None` as the second argument to fetch without observing events. To observe local, HTTP, or Git fetches, create a bounded channel with `grabr::new_channel()?` and pass `tx` directly or as `Some(tx)`. Clone the sender to share the channel across fetches. The fetch result is authoritative: a full queue drops the new event, and a dropped receiver does not affect retrieval or publication.

```rust
use grabr::{EventError, FetchLocalParams, fetch_local, new_channel};

async fn mirror_with_events() -> Result<(), Box<dyn std::error::Error>> {
    let (tx, mut rx) = new_channel()?;
    let first = fetch_local(FetchLocalParams::new("./docs", "./vendor/docs"), tx.clone()).await;
    let second = fetch_local(FetchLocalParams::new("./assets", "./vendor/assets"), tx).await;

    loop {
        match rx.recv().await {
            Ok(event) => println!("{event:?}"),
            Err(EventError::ChannelClosed) => break,
            Err(error) => return Err(error.into()),
        }
    }

    first?;
    second?;
    Ok(())
}
```

Use `Event::invocation_id()` to correlate notifications. `FetchStarted` precedes validation. `FetchCompleted` means the fetch returned `Ok`, even if the result reports conflicts; `FetchFailed` means it returned `Err`. Cancelling the future does not guarantee a terminal event. A fetch ending does not close the channel: `recv` reports `ChannelClosed` only after all senders are dropped and queued events are drained.

After a successful fetch, `Event::Entry { invocation_id, entry }` is attempted for each reported path before `FetchCompleted`. Inspect `entry.file.status` to distinguish writes from unchanged paths, conflicts, and removals. `entry.dest_path()` gives the full destination path, which might no longer exist for a removal. `entry.source` identifies the fetch source without credentials or sensitive URL parameters; it is not a per-file URL. Use `FetchResult.files` when you need the complete report.

## Sources

- `fetch_local` copies a local file or directory.
- `fetch_web` retrieves an HTTP(S) resource and walks in-scope links from HTML, or retrieves a supported Git repository, tree, or file.
- `fetch_s3` is reserved but unimplemented, and panics when awaited without emitting events.

Run fetches on Tokio. HTTP requires runtime I/O and time; configuring an operation timeout also requires Tokio time. Git retrieval requires the `git` executable on `PATH`.

HTTP walks links up to 100 levels from the starting resource by default. This is a depth limit, not a file count. Use `.with_max_link_depth(0)` for single-resource retrieval or `with_max_files` to limit the selected file count. Discovered links must stay on the starting response's effective origin and in its base directory. Fragment variants are deduplicated, and links with queries are skipped. HTML pages inspected for links are limited to 8 MiB; exceeding that limit fails the fetch rather than publishing a partial result.

The first HTTP request in a fetch has no throttle delay. Each later request, including redirects, cache retries, and discovered links, waits 100 ms by default. Use `.with_throttle_ms(250)` to set a different delay or `.with_throttle_ms(0)` to disable it. The delay counts toward the fetch timeout; Git retrieval is unaffected.

Repeated fetches synchronize selected paths. Local edits are preserved and reported as conflicts. Adoption and pruning are opt-in.

Linked resources that return HTTP 404 or 410 are skipped. A missing starting resource or any other crawl failure still fails the fetch.

With pruning enabled, a previously managed file can be removed if it has no local changes and is no longer discovered, for example because the link depth changed or a linked resource is now missing.

## Synchronization storage

By default, each output directory contains a private `.grabr/` directory. `.grabr/states/` holds ownership records and pending publication journals. `.grabr/.cache/` holds temporary staging data and reusable downloads; it can be removed between fetches without losing ownership. Keep `.grabr/states/` even when clearing the cache.

`with_state_dir` puts both subdirectories under a custom storage root. Keep custom storage outside all destination trees.

`grabr` does not lock or register destinations. Callers must serialize fetches to the same resolved destination, even when they use different state roots, and must not use overlapping directories as separate destinations. Existing `.grabr-coordination/` records are ignored and are not removed automatically.
