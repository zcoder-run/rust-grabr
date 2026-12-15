# Durable Synchronization State

The manifest stores durable ownership separately from disposable retrieval data. It is loaded and saved by synchronization while the destination state directory is checked.

## Ownership and source identity

Each managed file records a destination-relative path, its last accepted size, and its BLAKE3 hash. The source binding records a source kind and digest rather than raw remote identity material. Git retrieval metadata separately records the selected revision information; HTTP validators and cached bodies are stored outside the manifest.

A missing manifest creates an empty ownership baseline. It does not claim existing destination files. A different source binding is rejected rather than reusing another source's ownership state.

## Validation and persistence

Loaded and saved manifests validate their version, destination identity, path collisions, and target names. File entries are sorted by path before persistence.

State records are written through a temporary file in the checked state directory, synchronized, and atomically persisted. A manifest that is already identical is not rewritten.
