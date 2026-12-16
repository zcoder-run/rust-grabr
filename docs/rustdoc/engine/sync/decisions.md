# Synchronization Decisions

The planner compares the complete staged selection, the stored ownership baseline, and the observed destination bytes. It returns actions without modifying destination content or state.

## Inputs and observations

For each path in the union of staged source files and managed baseline files, the planner observes whether the destination is missing, a regular file with a verified size and hash, or incompatible with publication. Excluded paths are not changed, and their existing ownership remains in the projected manifest.

The baseline used for updates, adoption, and pruning belongs to the current source. After transformations, selected output paths are checked against other sources' ownership before inspecting their filesystem entries. Exact names, equivalent case or Unicode spellings, and file-versus-directory overlaps are reported as `OwnedByAnotherSource`, even if the other source's file is missing. Independent paths can still be published.

## Actions

- `Add` installs selected source content when the destination is missing.
- `Update` replaces a managed file only when its current bytes still match the prior baseline.
- `Unchanged` means source, baseline, and destination agree.
- `Adopt` takes ownership of matching unmanaged content when adoption is enabled.
- `Reconcile` updates ownership metadata when the destination already matches the source.
- `Retain` keeps a removed source file when pruning is disabled.
- `Prune` removes a removed source file when pruning is enabled and the destination still matches its baseline.
- `Retire` drops ownership for a managed file that is already missing and absent from the source.
- `Conflict` preserves the destination when it is incompatible, unmanaged, or locally modified.

Publication rechecks observations before applying actions that depend on them. This narrows races with external edits but does not lock out those edits.
