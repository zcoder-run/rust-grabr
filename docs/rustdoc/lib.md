# grabr

`grabr` is an asynchronous Rust library for retrieving content into local
directories and synchronizing repeated fetches without silently overwriting
local changes.

## Fetch entry points

- [`fetch_local`] copies a local file or directory into a destination.
- [`fetch_web`] retrieves an HTTP(S) resource, follows eligible HTML links, or
  retrieves a supported Git repository, tree, or file.
- [`fetch_s3`] is reserved for future S3 retrieval and panics when awaited;
  it does not currently perform a fetch or emit events.

The fetch configuration types are [`FetchLocalParams`], [`FetchWebParams`],
[`FetchS3Params`], and the shared [`FetchOptions`]. Web retrieval behavior can
be selected with [`WebStrategy`].

## Lifecycle events

Each fetch accepts a [`GrabrTx`] directly or as `Some(tx)` in its second argument.
Pass `None` to opt out or use [`new_channel`] to create a bounded channel. It returns
an [`EventResult`] with the sender and receiver. Pass `tx.clone()` to share one
channel across fetches. Local and web retrieval attempt [`Event::FetchStarted`]
before validation and one terminal event for a returned result: [`Event::FetchCompleted`]
for success, including conflicts, or [`Event::FetchFailed`] for an error. Use
[`Event::invocation_id`] to correlate notifications from the same fetch.

On success, [`Event::Entry`] is attempted for each item in [`FetchResult::files`],
in report order, before completion. Each [`Entry`] contains the fetch source
identity, resolved destination directory, and [`FetchedFile`] outcome. Use
[`Entry::dest_path`] for the full destination path. Failed fetches do not emit
entry reports, even if publication made partial changes.

Events are best effort. A full queue drops the new event; a disconnected receiver
does not change the fetch result. Cancelling a fetch does not guarantee a terminal
event. [`GrabrRx::recv`] reports [`EventError::ChannelClosed`] only after all
senders are dropped and the queue is drained, not when an individual fetch ends.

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
