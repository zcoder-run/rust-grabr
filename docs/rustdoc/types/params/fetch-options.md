## Defaults

`FetchOptions` is shared by local, web, and reserved S3 fetch parameters. By default, there are no include or exclude patterns, file or size limits, timeout, or custom state directory. Concurrency defaults to 8. Pruning and adoption are disabled.

## Selection and limits

- `include` and `exclude` provide optional pattern lists for content selection.
- `max_files` limits the number of selected source files.
- `max_size` limits aggregate selected source content in bytes.
- `concurrency` sets the upper bound on active retrieval work; zero is invalid at fetch time.
- `timeout` limits the entire operation.

## Synchronization

- `prune` controls whether eligible managed files removed upstream may be deleted.
- `adopt_existing` controls whether verified identical unmanaged files may be adopted.
- `state_dir` overrides the root directory for synchronization state. Keep a custom state root outside all destination trees.

## HTML processing

- `html_slim` controls whether HTML is slimmed before saving. When unset, slimming is applied only when converting to Markdown.
- `html_to_md` enables saving `.html` and `.htm` files as `.md`. Selection filters match the resulting `.md` paths.
