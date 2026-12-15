# Operation and Staging

`Operation` carries the fetch options, compiled selection, deadline, and cancellation state for one fetch. It coordinates retrieval so adapters share the same limits and staging behavior.

## Selection and accounting

Selection is applied to the complete discovered listing before selected content is staged. When HTML-to-Markdown conversion is enabled, filters match the resulting Markdown paths. Known source sizes are charged before retrieval; unknown sizes are charged as streams are read. File-count and byte limits apply to selected content.

The staged batch records logical sizes, BLAKE3 hashes, transfer accounting, and payload paths. Payloads are written to a temporary workspace under destination cache storage. Bounded workers assemble results in selection order.

## Transformation and cancellation

HTML transformation writes transformed output separately from the retrieved source payload. The execution pipeline can therefore run cache work on retrieved bytes before publication uses transformed output.

Deadline checks are cooperative across discovery, reads, staging, and publication. Dropping the staging future signals workers to stop at their next checkpoint; in-flight blocking work may finish later while its workspace remains alive.
