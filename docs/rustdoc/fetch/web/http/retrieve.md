# HTTP Retrieval

The HTTP adapter retrieves the starting response, follows bounded redirects, optionally walks eligible HTML links, and returns discovered resources to shared execution.

## Requests and responses

Requests disable automatic decompression and ask for identity encoding so transfer size and staged bytes remain consistent. Redirects are handled explicitly, bounded by a fixed hop limit, and cannot downgrade HTTPS to HTTP. Credentials are sent only to the original URL origin.

The starting response can use a conditional validator from the cache. Linked pages are fetched without that validator. A valid not-modified response reuses a verified cached body; an unusable cache entry triggers an unconditional request.

## Link discovery and staging

When link depth is enabled for HTML, pages are inspected breadth-first. Links must remain on the starting response's effective origin and within its base directory. Query links are skipped, fragments are removed for deduplication, and missing linked pages return no resource. Link inspection is capped at 8 MiB per page.

Selected responses are spooled for shared staging. Unselected pages may still be read when needed for link inspection, and those transferred bytes are reported separately. Final selection, destination validation, transformations, and publication remain in the shared pipeline.
