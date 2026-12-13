// region:    --- Modules

mod destination;
mod execute;
mod operation;
mod selection;
mod sync;

pub(crate) use destination::{Destination, LocalSource, is_redirect, validate_target_names};
pub(crate) use execute::{CacheStaged, Discovery, FetchTarget, execute};
pub(crate) use operation::{Content, Operation, SourceFile, StagedFile, read_error};
pub(crate) use selection::ContentPath;
pub(crate) use sync::{GitSelection, RetrievalMetadata, SourceBinding};
pub(crate) use sync::{deserialize_path, serialize_path, write_state};

// endregion: --- Modules
