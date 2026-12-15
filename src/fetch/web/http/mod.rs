// region:    --- Modules

mod cache;
mod response;
mod retrieve;
mod throttle;

pub(super) use cache::{CacheKey, CacheRecord, Validator};
pub(super) use response::{filename, media_is_html, prefix_is_html, single_header};
pub(super) use retrieve::{HttpBody, HttpInput, discover, is_web_url, open, prepare};

// endregion: --- Modules
