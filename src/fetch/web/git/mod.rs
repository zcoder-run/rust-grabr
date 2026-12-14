// region:    --- Modules

mod command;
mod content;
mod source;

pub(super) use content::{GitBlob, discover, target};
pub(super) use source::{ResolvedGit, detect, resolve};

// endregion: --- Modules
