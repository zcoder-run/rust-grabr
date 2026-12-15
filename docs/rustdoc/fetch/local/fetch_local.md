## Behavior

`fetch_local` accepts a file or directory through [`crate::FetchLocalParams`]. A file is copied under its filename; a directory is traversed and its files are synchronized using destination-relative paths.

An explicitly requested symbolic link is rejected. Symbolic links encountered while traversing a directory are skipped. The source is rechecked during retrieval, but this does not provide a filesystem snapshot.

## Options and results

The shared [`crate::FetchOptions`] controls selection, limits, timeout, concurrency, and synchronization behavior. A successful call returns a [`crate::FetchResult`] containing per-path outcomes and aggregate statistics. Destination conflicts are reported in the result; operational failures return [`crate::Error`].

If a timeout is configured, run the future on Tokio with time enabled.
