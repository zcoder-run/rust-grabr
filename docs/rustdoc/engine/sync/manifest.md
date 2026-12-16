# Durable Synchronization State

The manifest stores durable ownership separately from disposable retrieval data. It is loaded and saved by synchronization while the destination state directory is checked.

## Ownership and source identity

Each destination has one manifest for its configured state root. It records a source binding and separate retrieval metadata for each source. Each managed file belongs to exactly one source and records a destination-relative path, its last accepted size, and its BLAKE3 hash. A binding records a source kind and digest rather than raw remote identity material. Git retrieval metadata separately records the selected revision information; HTTP validators and bodies are cached outside the manifest by requested URL.

A missing manifest creates an empty ownership baseline. A new source in an existing destination also starts with an empty baseline and cannot take ownership of paths reserved by other sources. Changing a source URL does not transfer ownership or remove the old source's files.

## Validation and persistence

Loaded and saved manifests validate their version, destination identity, path collisions, and target names. File entries are sorted by path before persistence.

State records are written through a temporary file in the checked state directory, synchronized, and atomically persisted. A manifest that is already identical is not rewritten.

Version 1 manifests load with all files and retrieval metadata assigned to their original source. A pending legacy journal is resolved against that ownership before new publication. The next manifest write persists version 2. Older binaries reject version 2 and must not be used on upgraded state. Legacy unscoped HTTP cache files are not reused.
