# Destination and Storage

`Destination` resolves the published root and the private state and cache locations before source discovery. It also checks paths at the boundaries where state is created or published.

## Resolution and storage

- The requested destination is resolved to an absolute directory. Its parent must remain outside the published tree.
- By default, `.grabr/` under the destination contains state and cache data. A configured state root must not overlap the destination.
- Default state and cache directory names use `sibling-` followed by the Base58 encoding of the full BLAKE3 digest of the destination name. With a custom state root, the directory names still use a hexadecimal digest of the resolved destination path.
- Existing hexadecimal `sibling-` directories are moved to the Base58 paths on the next fetch if those paths do not already exist. Stored manifest identities are unchanged.
- A marked legacy state directory can be moved into the current `states/` layout so its manifest and pending publication journal stay together.

## Target safety

`inspect` checks every component of a target path and rejects symbolic links and platform redirect entries. `validate_targets` also detects names that alias through case or Unicode normalization. `ensure_target_parent` creates only the directories needed for a target.

Content paths cannot use reserved storage names, state markers, or publication temporary-name prefixes. These checks prevent published content from overlapping synchronization storage.
