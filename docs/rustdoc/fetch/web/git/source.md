# Git Source Resolution

The Git source adapter recognizes supported repository locators, resolves a revision and optional content root, and binds the selection to a stable source identity.

## Locator and revision resolution

Recognized provider URLs are mapped to repository URLs and decoded path selections. A recognized Git request does not fall back to ordinary HTTP after a resolution error. Git locators reject embedded credentials and query parameters.

Resolution reads advertised references, builds candidates for possible branch or tag selectors, and fetches candidate commits into an isolated workspace. Candidate roots are checked against the immutable commit. If more than one candidate resolves to a different selection, the request is rejected as ambiguous.

## Binding and retrieval metadata

The source binding identifies the repository and selected repository-relative root, not the moving branch, tag, or resolved commit. Retrieval metadata records the resolved commit and selector separately. This lets repeated synchronization retain the same ownership identity while tracking which revision was retrieved.
