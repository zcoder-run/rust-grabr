# grabr

`grabr` is an asynchronous Rust library for retrieving content into local
directories and synchronizing repeated fetches without silently overwriting
local changes.

## Fetch entry points

- [`fetch_local`] copies a local file or directory into a destination.
- [`fetch_web`] retrieves an HTTP(S) resource, follows eligible HTML links, or
  retrieves a supported Git repository, tree, or file.
- [`fetch_s3`] is reserved for future S3 retrieval and panics when awaited;
  it does not currently perform a fetch.

The fetch configuration types are [`FetchLocalParams`], [`FetchWebParams`],
[`FetchS3Params`], and the shared [`FetchOptions`]. Web retrieval behavior can
be selected with [`WebStrategy`].

## Synchronization

Repeated fetches track managed destination files and report their outcomes in
[`FetchResult`]. Locally modified files are preserved as conflicts rather than
silently overwritten. Adoption of matching unmanaged files and pruning of
eligible files removed upstream are opt-in.

By default, synchronization state and temporary cache data are stored in a
private `.grabr/` directory under the destination. A custom state root can be
configured with [`FetchOptions::with_state_dir`]; keep it outside destination
trees. Callers must serialize fetches to the same resolved destination and
avoid using overlapping directories as separate destinations.

## Runtime requirements

Run fetch futures on Tokio. HTTP retrieval requires runtime I/O and time;
configuring an operation timeout also requires Tokio time. Git retrieval
requires the `git` executable on `PATH`.

HTTP retrieval follows in-scope links up to a depth of 100 by default. Use
[`FetchWebParams::with_max_link_depth`] with zero to retrieve only the starting
resource. This depth limit is separate from the selected-file limit in
[`FetchOptions::with_max_files`].
