# Git Command Execution

`GitWorkspace` owns a disposable bare object database and runs Git commands inside it. The workspace is temporary to one fetch and is dropped when the resolved content is no longer needed.

## Process isolation

The command environment is cleared, with only required platform variables restored. Git system and global configuration are disabled, terminal prompts are disabled, and allowed network protocols are restricted to HTTP and HTTPS. Redirects are disabled for Git HTTP transport.

Commands have a bounded runtime and honor the operation deadline. Low-speed settings constrain stalled transport. Standard output and error are redirected to temporary files, then read under a metadata-size limit.

Blob extraction uses `git cat-file` and verifies the resulting file length against the size from the tree listing. The shared staging pipeline subsequently hashes and stages the bytes.
