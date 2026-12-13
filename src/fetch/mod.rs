// region:    --- Modules

mod local;
mod s3;
mod web;

pub use local::fetch_local;
pub use s3::fetch_s3;
pub use web::fetch_web;

// endregion: --- Modules
