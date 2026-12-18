## HTTP retrieval

`fetch_web` accepts an HTTP(S) URL through [`crate::FetchWebParams`]. HTTP retrieval follows eligible links from HTML up to the configured depth, which defaults to 100. Set the depth to zero to retrieve only the starting resource.

Discovered links must remain on the starting response's effective origin and within its base directory. Fragments are deduplicated, and links with queries are skipped. HTML inspected for links is limited to 8 MiB; exceeding that limit fails the fetch rather than publishing a partial result. Linked resources returning HTTP 404 or 410 are skipped. A missing starting resource or another crawl failure fails the operation.

The first HTTP request is not delayed. Before each subsequent request in the same fetch, including a redirect hop, a cache retry, or a discovered link, HTTP retrieval waits 100 ms by default. Use [`crate::FetchWebParams::with_throttle_ms`] to set a different delay or pass zero to disable throttling. Negative values are invalid for HTTP retrieval. The wait counts toward the operation timeout.

## Git retrieval

[`crate::WebStrategy`] controls whether a supported Git URL is retrieved as Git content or treated as an HTTP resource. Git ignores the HTTP link-depth and throttle settings and requires the `git` executable on `PATH`.

## Options and results

[`crate::FetchOptions`] provides shared selection, resource limits, timeout, concurrency, and synchronization controls. HTML slimming and HTML-to-Markdown conversion can also be configured there. A successful call returns a [`crate::FetchResult`]; operational failures return [`crate::Error`].

## Lifecycle events

Pass `None` to fetch without events, or pass the sender from [`crate::new_channel`] directly as `tx` or wrapped in `Some(tx)` to observe best-effort lifecycle notifications for HTTP or Git. A full queue or disconnected receiver never changes the fetch result.
