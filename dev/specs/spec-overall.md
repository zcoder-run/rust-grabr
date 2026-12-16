# grabr Overall Code Design

## Intent

`grabr` is an asynchronous Rust library that fetches content into a local directory. Repeating the same fetch synchronizes the destination with the current source. There is no separate synchronization API, daemon, or public client object.

| Entry point                                 | Supported input                          | Result kind                          |
| ------------------------------------------- | ---------------------------------------- | ------------------------------------ |
| [`fetch_local`](../../src/fetch/local.rs)   | Regular file or directory                | `LocalFile`, `LocalDir`              |
| [`fetch_web`](../../src/fetch/web/entry.rs) | HTTP(S) resource and eligible links      | `WebPage`, `WebFile`                 |
| [`fetch_web`](../../src/fetch/web/entry.rs) | HTTP(S) Git repository, subtree, or file | `GitRepo`, `GitTree`, `GitFile`      |
| [`fetch_s3`](../../src/fetch/s3.rs)         | Reserved S3 parameters                   | Not implemented; panics when awaited |

Callers use source-specific constructors and consuming builders, optionally sharing a `FetchOptions` value. Paths use `simple_fs::SPath`. Successful calls return a `FetchResult` with ordered destination-relative file outcomes and statistics. A conflict preserves local content and is reported alongside independent changes. Invalid configuration, incomplete retrieval, unsafe paths, invalid state, and publication failures return `Error` instead.

This document describes the code as implemented. The intended behavior and implementation history are tracked separately in `goal.md` and `plan.md` in the workbench.

## Code Design

### System Overview

**Goal:** show what runs during a fetch and which external resources it uses.

```mermaid
flowchart LR
  origin[Remote origin]
  local[Local source]
  storage[(Sync storage)]
  caller -->|async API| grabr
  grabr -->|HTTP| origin
  grabr -->|subprocess| git
  git -->|Git protocol| origin
  local -->|file bytes| grabr
  grabr -->|files and JSON| storage
```

- **caller**: drives the fetch future on Tokio. Web retrieval requires I/O and time enabled; local retrieval with an operation timeout requires time enabled.
- **grabr**: interprets the source, selects and stages content, and synchronizes the destination in the caller's process.
- **Remote origin**: serves HTTP(S) resources or an HTTP(S) Git repository.
- **git**: runs only for Git retrieval. The executable must be on `PATH`; commands use isolated configuration and a disposable bare object database.
- **Local source**: supplies file bytes and filesystem metadata without rewriting the source.
- **Sync storage**: includes published files, private state, and staging inside the destination by default.

### grabr Execution

**Goal:** show how the public entry points converge on one synchronization pipeline.

```mermaid
flowchart TD
  fetch_local -->|adapter callbacks| execute
  fetch_web -->|adapter callbacks| execute
  execute -->|fetch options| Operation
  execute -->|fetch options| Destination
  execute -->|staged batch| publication
```

- **fetch_local**: resolves a local file or directory, validates source overlap, and checks source observations around discovery and reads.
- **fetch_web**: dispatches to HTTP or Git. Both adapters supply the same discovery contract.
- **execute**: runs source preparation and discovery on blocking workers, recovers pending publication before discovery, and assembles the final report.
- **Operation**: compiles filters, tracks the deadline and size budget, and coordinates bounded staging workers.
- **Destination**: resolves paths and sets up state and cache storage before recovery. It does not lock or register the destination.
- **publication**: `src/engine/sync/publication.rs` invokes the read-only planner in `src/engine/sync/decisions.rs`, validates the batch, and applies eligible actions. It also handles recovery before staging.

The discovery contract is a complete list of validated `ContentPath` entries, each with a reader input and optional exact size. `Discovery` also carries retrieval metadata, optional cache work, and any payload bytes already read for an unselected resource. An error is not an empty listing. `Operation` applies selection and charges exact sizes before staging; unknown-size streams share the remaining budget. Publication receives staged sizes, BLAKE3 hashes, and materialized payloads rather than source-specific readers.

### Sync Storage Records

**Goal:** show how durable ownership, pending publication, and disposable HTTP data relate to a destination.

```mermaid
erDiagram
  Destination ||--o| Manifest : owns
  Manifest ||--o{ ManagedFile : records
  Destination ||--o| Intent : journals
  Destination ||--o| CacheRecord : caches
  CacheRecord ||--o| Payload : verifies
```

- **Destination**: scopes records to one destination identity within the chosen state root.
- **Manifest**: `manifest.json` contains the version, destination identity, and one ownership record per source, with separate retrieval metadata and managed files.
- **ManagedFile**: records the relative path, last accepted size, and BLAKE3 hash.
- **Intent**: `publication.json` records one pending path transition, including before and after ownership and, for installation, a temporary name token.
- **CacheRecord**: `http-<requested-url-digest>.json` holds validators, URL digests, and the expected name, classification, size, and hash of the body.
- **Payload**: `http-<requested-url-digest>.body` is reusable only after verification; losing it does not change ownership.

The default storage root is `.grabr` inside the resolved destination. `states/<identity>/` holds the manifest and publication journal; `.cache/<identity>/` holds staging and reusable HTTP data. The default identity is derived from the destination name. `with_state_dir` overrides the storage root, uses an identity derived from the absolute resolved destination path, and does not migrate ownership between configured roots. Old `.grabr-coordination` records are ignored and left in place. Only the manifest records file ownership. `.grabr` is reserved in published paths.

On first use of the new layout, a marked legacy state directory for the same identity moves as a unit into `states/` if the new location does not exist. This preserves the manifest and any pending journal together. Old cache and staging files inside a moved directory are not reused. If the rename cannot be performed, the fetch returns a filesystem error without creating a replacement baseline.

### Publication and Recovery

**Goal:** show what is recorded before a file changes and what a later fetch checks after interruption.

```mermaid
sequenceDiagram
  participant execute
  participant publication
  participant state as Sync state
  participant target as Target files
  execute->>publication: Recover pending publication
  publication->>state: Load manifest and intent
  opt Pending intent
    publication->>target: Inspect target and witness when needed
    publication->>state: Confirm proven change or clear unapplied intent
  end
  execute->>publication: Publish complete staged batch
  loop Each planned ownership transition
    publication->>state: Record intent
    publication->>target: Revalidate and apply if needed
    publication->>state: Confirm ownership
    publication->>state: Clear intent after cleanup
  end
```

- **execute**: runs recovery before discovery and sends a batch to publication only after selection and staging succeed.
- **publication**: validates all action paths and required payloads before starting new publication. It stops with an error if recovery evidence is uncertain.
- **Sync state**: replaces individual JSON records through synchronized temporary files. An unchanged manifest is not rewritten.
- **Target files**: additions use a no-clobber hard link; updates rename a completed temporary sibling into place. A hard-link witness distinguishes an installed file from a different file with identical bytes during recovery.

Recovery does not replay a target replacement or deletion. It can confirm a transition supported by the manifest and filesystem evidence, clean up an unapplied intent, or return `UncertainPublication`. If a later action fails, earlier confirmed files are not rolled back.

### Source Adapter Contracts

| Adapter | Discovery and path mapping                                                                                                                                                                                                                                                    | Retrieval and reuse                                                                                                                                                                                                                                    |
| ------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Local   | A single file uses its filename. Directory paths are relative to the requested root. Explicit symlink sources are rejected; symlink entries encountered while walking are skipped.                                                                                            | Reads regular files and checks observed metadata before opening and at EOF. This does not provide a filesystem snapshot.                                                                                                                               |
| HTTP    | `Auto` uses ordinary HTTP unless Git detection succeeds. `Http` forces HTTP. Safe `Content-Disposition` filenames take precedence over final URL names and fallbacks. Media type or a bounded prefix determines HTML classification.                                          | Streams untransformed response bytes. Redirects are bounded and cannot downgrade HTTPS to HTTP. A conditional hit can reuse a verified cached body; missing or corrupt cache content triggers an unconditional retry.                                  |
| Git     | `Auto` recognizes supported GitHub and GitLab shapes and explicit `.git` URLs. `Git` requires Git retrieval. The resolver uses advertised refs and checks candidate paths, rejecting ambiguity. Output is relative to the selected tree or uses the selected file's basename. | Reads regular blobs from one pinned commit without checkout, hooks, or submodule initialization. Symlinks and submodules are skipped in tree listings; they are not valid single-file selections. The object database is reused only within one fetch. |

HTTP ownership binds to the normalized **requested** URL, not the redirect target. Git ownership binds to the repository, selection kind, and content root, not the branch, tag, or resolved commit. Local ownership binds to the resolved source path and kind. Remote binding digests do not persist raw URLs; the HTTP result source omits credentials, query, and fragment. Different bindings can share one destination and state root, but cannot claim the same path or an equivalent or structurally incompatible name. Recovery uses the journal owner, not the source initiating the fetch.

### HTTP Request Pacing

`FetchWebParams::throttle_ms` is an optional signed millisecond delay. `None` uses 100 ms, `Some(0)` disables throttling, and negative values are invalid for HTTP retrieval. Git ignores the setting.

One request throttle is created per HTTP fetch and checked before every send in the adapter's request loop. The starting request is exempt; redirect hops, unconditional cache retries, and discovered links all wait the full configured delay before sending. Waits count toward the operation deadline and check for cancellation. Independent fetches do not share timing state.

### Key Files

| Responsibility            | Files                                                                                                                                                                                                                                                                                                                         |
| ------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Public surface            | [`src/lib.rs`](../../src/lib.rs) reexports the API. [`src/types/mod.rs`](../../src/types/mod.rs), [`src/types/config.rs`](../../src/types/config.rs), [`src/types/error.rs`](../../src/types/error.rs), and [`src/types/result.rs`](../../src/types/result.rs) define caller-facing types.                                    |
| Entry points              | [`src/fetch/local.rs`](../../src/fetch/local.rs), [`src/fetch/web/entry.rs`](../../src/fetch/web/entry.rs), and [`src/fetch/s3.rs`](../../src/fetch/s3.rs).                                                                                                                                                                   |
| Shared execution          | [`src/engine/execute.rs`](../../src/engine/execute.rs) defines adapter contracts and orchestration. [`src/engine/operation.rs`](../../src/engine/operation.rs) owns budgets, worker scheduling, staging, and accounting.                                                                                                      |
| Path safety and filtering | [`src/engine/selection.rs`](../../src/engine/selection.rs) validates source-relative names, detects collisions, and compiles filters. [`src/engine/destination.rs`](../../src/engine/destination.rs) resolves paths, coordinates destinations, and validates targets.                                                         |
| Ownership and publication | [`src/engine/sync/manifest.rs`](../../src/engine/sync/manifest.rs) persists ownership. [`src/engine/sync/decisions.rs`](../../src/engine/sync/decisions.rs) plans actions. [`src/engine/sync/publication.rs`](../../src/engine/sync/publication.rs) applies and recovers transitions.                                         |
| HTTP support              | [`src/fetch/web/http/retrieve.rs`](../../src/fetch/web/http/retrieve.rs) performs requests and streaming. [`src/fetch/web/http/response.rs`](../../src/fetch/web/http/response.rs) classifies and names responses. [`src/fetch/web/http/cache.rs`](../../src/fetch/web/http/cache.rs) handles validators and reusable bodies. |
| Git support               | [`src/fetch/web/git/source.rs`](../../src/fetch/web/git/source.rs) resolves locators, refs, and paths. [`src/fetch/web/git/command.rs`](../../src/fetch/web/git/command.rs) isolates subprocesses. [`src/fetch/web/git/content.rs`](../../src/fetch/web/git/content.rs) lists and opens pinned blobs.                         |
| Contract coverage         | `tests/tests-cross-source.rs` exercises public synchronization across local, HTTP, and Git. Engine unit tests cover destination storage, path safety, and publication recovery.                                                                                                                                             |

## Design Considerations

- **Ownership is separate from equality.** Unmanaged files are preserved even when identical unless `adopt_existing` is enabled. A managed file that already matches upstream can reconcile its baseline without being rewritten. Differing local edits are conflicts; missing selected files are restored as `Added`.

- **Ownership is source-scoped.** Another source's path is a conflict rather than a reason to fail the entire fetch. Its ownership persists even if the target is missing. The manifest upgrades from version 1 on the next write, preserving its original owner, and older binaries reject version 2.

- **Pruning requires proof of removal.** A previously managed file must still match the current filters and its installed hash, and complete discovery must confirm it is absent upstream. Without `prune`, it is retained. Excluded paths keep their ownership records; a managed upstream removal already missing locally retires without a file result.

- **Selection limits are not transfer quotas.** `*` stays within one path segment, `**` spans directory levels, and exclusions, including `!` in includes, take precedence. File and logical byte limits apply after filtering, including unchanged and conflicting files. `bytes_transferred` counts source payload reads, including local reads and selected Git blobs, not Git packs, protocol overhead, cache reuse, or destination verification.

- **The operation deadline is cooperative.** A caller-supplied timeout covers discovery through publication, but in-flight blocking work may finish later at a safe checkpoint. HTTP uses independent connection and read timeouts. Git commands have bounded execution time and use low-speed checks for transport.

- **Disk and memory costs differ by source.** Staging streams payloads to disk and keeps listing metadata in memory. Git also buffers capped command metadata, can download objects outside the selected subtree, and uses temporary files for blob extraction. Publication validates staged payloads and verifies the final copy; neither the logical byte limit nor reported transfer bytes measure peak disk usage.

- **Filesystem safety has explicit boundaries.** Callers must serialize fetches to the same resolved destination regardless of the state root, avoid overlapping destination trees, and keep custom state roots outside all destination trees. Path and byte rechecks narrow races with external editors and directory renames but do not pin directories or provide an atomic snapshot. Use trusted local directories and a filesystem that supports hard links and rename replacement.

- **Retrieval is not a sandbox or a browser.** Applications that accept untrusted URLs must apply their own outbound network policy. Git accepts HTTP(S) only, rejects embedded credentials and query parameters, does not follow redirects, and does not prompt for credentials. HTTP link walking is scoped to the starting response's effective origin and base directory. The library does not render JavaScript, extract archives, merge conflicts, or synchronize in both directions.
