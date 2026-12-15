# Content Paths and Selection

`ContentPath` represents a validated path relative to a source content root. `Selection` compiles include and exclude patterns once and applies them to discovered and previously managed paths.

## Path validation

Slash-separated source paths are checked for portable components and rejected if normalization changes their spelling. Backslashes are not remapped to separators in slash-separated input. A single-resource filename is validated separately and cannot contain a separator.

The selection layer detects duplicate paths and file-versus-directory prefix collisions across the complete discovered listing before filtering. Destination validation separately checks filesystem aliases such as case and Unicode-equivalent names.

## Pattern behavior

- `*` matches within one path segment.
- `**` is accepted only as a whole path segment.
- A leading `!` in an include pattern adds an exclusion.
- Explicit exclusions and negative include patterns take precedence over positive includes.

Selected paths are returned in lexical path order. This gives all source adapters consistent filtering and ordering.
