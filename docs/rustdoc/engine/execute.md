# Shared Execution Pipeline

`execute` adapts local, HTTP, and Git sources to one selection, staging, and publication pipeline. Source-specific code supplies preparation, discovery, and content-opening functions.

When given an event sender, `execute` attempts a start notification before option validation and a terminal notification after the pipeline returns. On success, it attempts one entry notification per reported file in result order before the terminal notification. All notifications share an invocation ID. Delivery is nonblocking and never changes the returned result.

## Pipeline

- Preparation resolves the source and destination and returns a `FetchTarget`.
- Publication recovery runs before discovery, so unresolved prior work is handled before a new source listing is used.
- Discovery returns a complete listing, retrieval metadata, and optional staged cache work. An error is not treated as an empty listing.
- The operation applies selection and validates destination targets before reading selected content.
- Staging retrieves selected content with bounded concurrency. Only a complete staged batch proceeds to publication.
- Optional cache work runs before HTML transformation. Publication then applies synchronization decisions and produces the result.

Discovery entries carry a validated relative path and optional exact size. The adapter retains control of how an entry is opened, while shared execution owns filtering, limits, staging, and publication ordering.
