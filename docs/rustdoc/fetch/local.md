# Local Source Adapter

The local adapter discovers regular files and directories, then presents source entries to the shared execution pipeline. Directory traversal is relative to the resolved source root; symbolic links encountered during traversal are skipped.

## Source checks

An explicitly requested symbolic link is rejected. Discovered entries retain their initial metadata, which is checked before opening the file. The open file and its current path are checked again when staging reaches end of file.

On Unix, the observation includes device, inode, and change time. Other platforms compare the available creation-time observation. These checks detect many source changes but do not provide a filesystem snapshot or pin parent directories.

Local content is marked as transferred when read, so its payload bytes contribute to transfer accounting.
