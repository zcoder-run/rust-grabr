// region:    --- Modules

mod decisions;
#[allow(dead_code, reason = "Durable state is wired into synchronization in later steps")]
mod manifest;
pub(super) mod publication;

pub(crate) use manifest::{GitSelection, RetrievalMetadata, SourceBinding};
pub(crate) use manifest::{deserialize_path, serialize_path, write_state};

// endregion: --- Modules
