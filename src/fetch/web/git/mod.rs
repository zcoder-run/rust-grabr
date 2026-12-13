// region:    --- Modules

mod command;
mod content;
mod source;

pub(super) use content::{discover, target, GitBlob};
pub(super) use source::{detect, resolve, ResolvedGit};

// endregion: --- Modules
