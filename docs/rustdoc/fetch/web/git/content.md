# Git Content Discovery

Git content discovery lists entries from a resolved immutable commit and creates reader inputs for regular blobs. It does not check out a working tree or run checkout filters and hooks.

## Listing and path mapping

Repository and tree selections use recursive tree listings. A selected file must resolve to one regular blob and is written using its basename. Tree paths are validated as portable relative content paths.

Regular file modes are accepted. Symlink blobs and submodule entries are skipped in tree listings, but are not valid regular-file selections. Git metadata path components are rejected. Each accepted entry carries its exact size and object ID.

## Blob retrieval

A `GitBlob` retains the operation's temporary object database, object ID, and expected size. Opening it reads the blob directly from that database and checks the extracted file size before shared staging verifies and hashes its content.
