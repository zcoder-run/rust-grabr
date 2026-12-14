use simple_fs::SPath;
use std::time::Duration;

/// Shared configuration for content selection, limits, and synchronization.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct FetchOptions {
    pub include: Option<Vec<String>>,
    pub exclude: Option<Vec<String>>,
    pub max_files: Option<usize>,
    pub max_size: Option<u64>,
    pub timeout: Option<Duration>,
    pub concurrency: usize,
    pub prune: bool,
    pub adopt_existing: bool,
    pub state_dir: Option<SPath>,

    /// Slim HTML before saving it. When unset, slim only when converting to Markdown.
    pub html_slim: Option<bool>,

    /// Save `.html` and `.htm` files as `.md`. When unset, do not convert.
    pub html_to_md: Option<bool>,
}

/// Configuration for fetching a local file or directory.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct FetchLocalParams {
    pub path: SPath,
    pub dest_dir: SPath,
    pub options: FetchOptions,
}

/// Configuration for fetching an HTTP resource or Git content.
#[derive(Clone)]
#[non_exhaustive]
pub struct FetchWebParams {
    pub url: String,
    pub dest_dir: SPath,
    pub options: FetchOptions,
    pub strategy: WebStrategy,

    /// Maximum HTTP link depth from the starting resource. Defaults to 100; zero disables walking.
    pub max_link_depth: usize,
}

/// Configuration reserved for future S3 retrieval.
#[derive(Clone)]
#[non_exhaustive]
pub struct FetchS3Params {
    pub bucket: String,
    pub prefix: Option<String>,
    pub key: Option<String>,
    pub dest_dir: SPath,
    pub options: FetchOptions,
    pub region: Option<String>,
    pub endpoint: Option<String>,
}

/// Controls how a web source is interpreted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WebStrategy {
    /// Detect supported Git URLs and otherwise use HTTP retrieval.
    #[default]
    Auto,
    /// Retrieve the URL as an HTTP resource, even if it identifies a Git repository.
    Http,
    /// Require Git retrieval without falling back to ordinary HTTP.
    Git,
}

/// Constructors
impl FetchLocalParams {
    pub fn new(path: impl Into<SPath>, dest_dir: impl Into<SPath>) -> Self {
        Self {
            path: path.into(),
            dest_dir: dest_dir.into(),
            options: FetchOptions::default(),
        }
    }
}

/// Constructors
impl FetchWebParams {
    pub fn new(url: impl Into<String>, dest_dir: impl Into<SPath>) -> Self {
        Self {
            url: url.into(),
            dest_dir: dest_dir.into(),
            options: FetchOptions::default(),
            strategy: WebStrategy::default(),
            max_link_depth: 100,
        }
    }
}

/// Constructors
impl FetchS3Params {
    pub fn new(bucket: impl Into<String>, dest_dir: impl Into<SPath>) -> Self {
        Self {
            bucket: bucket.into(),
            prefix: None,
            key: None,
            dest_dir: dest_dir.into(),
            options: FetchOptions::default(),
            region: None,
            endpoint: None,
        }
    }
}

/// Common option builders
impl FetchOptions {
    /// Replaces the include pattern list.
    pub fn with_include(mut self, patterns: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.include = Some(patterns.into_iter().map(Into::into).collect());
        self
    }

    /// Adds one include pattern without replacing existing patterns.
    pub fn append_include(self, pattern: impl Into<String>) -> Self {
        self.append_includes([pattern])
    }

    /// Extends the include pattern list.
    pub fn append_includes(mut self, patterns: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.include.get_or_insert_with(Vec::new).extend(patterns.into_iter().map(Into::into));
        self
    }

    /// Replaces the exclude pattern list.
    pub fn with_exclude(mut self, patterns: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.exclude = Some(patterns.into_iter().map(Into::into).collect());
        self
    }

    /// Adds one exclude pattern without replacing existing patterns.
    pub fn append_exclude(self, pattern: impl Into<String>) -> Self {
        self.append_excludes([pattern])
    }

    /// Extends the exclude pattern list.
    pub fn append_excludes(mut self, patterns: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.exclude.get_or_insert_with(Vec::new).extend(patterns.into_iter().map(Into::into));
        self
    }

    /// Sets the maximum number of selected source files.
    pub fn with_max_files(mut self, max_files: usize) -> Self {
        self.max_files = Some(max_files);
        self
    }

    /// Sets the maximum aggregate size of selected source content in bytes.
    pub fn with_max_size(mut self, max_size: u64) -> Self {
        self.max_size = Some(max_size);
        self
    }

    /// Sets a timeout for the entire operation.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Sets the upper bound on active retrieval work. Zero is invalid at fetch time.
    pub fn with_concurrency(mut self, concurrency: usize) -> Self {
        self.concurrency = concurrency;
        self
    }

    /// Controls whether eligible managed files removed upstream may be deleted.
    pub fn with_prune(mut self, prune: bool) -> Self {
        self.prune = prune;
        self
    }

    /// Controls whether verified identical unmanaged files may be adopted.
    pub fn with_adopt_existing(mut self, adopt_existing: bool) -> Self {
        self.adopt_existing = adopt_existing;
        self
    }

    /// Overrides the root directory for synchronization state.
    pub fn with_state_dir(mut self, state_dir: impl Into<SPath>) -> Self {
        self.state_dir = Some(state_dir.into());
        self
    }

    /// Enables HTML slimming or explicitly disables it, including before Markdown conversion.
    pub fn with_html_slim(mut self, html_slim: bool) -> Self {
        self.html_slim = Some(html_slim);
        self
    }

    /// Controls conversion of HTML files to Markdown. Filters match the resulting `.md` paths.
    pub fn with_html_to_md(mut self, html_to_md: bool) -> Self {
        self.html_to_md = Some(html_to_md);
        self
    }
}

/// Web option builders
impl FetchWebParams {
    pub fn with_strategy(mut self, strategy: WebStrategy) -> Self {
        self.strategy = strategy;
        self
    }

    /// Sets the HTTP link depth. Zero fetches only the starting resource. Git ignores this setting.
    pub fn with_max_link_depth(mut self, max_link_depth: usize) -> Self {
        self.max_link_depth = max_link_depth;
        self
    }
}

/// S3 option builders
impl FetchS3Params {
    /// Sets the prefix without clearing an exact key. The two are mutually exclusive at fetch time.
    pub fn with_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = Some(prefix.into());
        self
    }

    /// Sets the exact key without clearing a prefix. The two are mutually exclusive at fetch time.
    pub fn with_key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    pub fn with_region(mut self, region: impl Into<String>) -> Self {
        self.region = Some(region.into());
        self
    }

    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = Some(endpoint.into());
        self
    }
}

/// Default fetch configuration
impl Default for FetchOptions {
    fn default() -> Self {
        Self {
            include: None,
            exclude: None,
            max_files: None,
            max_size: None,
            timeout: None,
            concurrency: 8,
            prune: false,
            adopt_existing: false,
            state_dir: None,
            html_slim: None,
            html_to_md: None,
        }
    }
}

// region:    --- Common Parameter Builders

macro_rules! impl_common_builders {
    ($($params:ty),+ $(,)?) => {
        $(impl_common_builders!(@one $params {
            with_include(patterns: impl IntoIterator<Item = impl Into<String>>),
            append_include(pattern: impl Into<String>),
            append_includes(patterns: impl IntoIterator<Item = impl Into<String>>),
            with_exclude(patterns: impl IntoIterator<Item = impl Into<String>>),
            append_exclude(pattern: impl Into<String>),
            append_excludes(patterns: impl IntoIterator<Item = impl Into<String>>),
            with_max_files(max_files: usize),
            with_max_size(max_size: u64),
            with_timeout(timeout: Duration),
            with_concurrency(concurrency: usize),
            with_prune(prune: bool),
            with_adopt_existing(adopt_existing: bool),
            with_state_dir(state_dir: impl Into<SPath>),
            with_html_slim(html_slim: bool),
            with_html_to_md(html_to_md: bool),
        });)+
    };
    (@one $params:ty { $($method:ident($arg:ident: $arg_ty:ty)),+ $(,)? }) => {
        /// Common option builders
        impl $params {
            /// Replaces the complete common options value.
            pub fn with_options(mut self, options: FetchOptions) -> Self {
                self.options = options;
                self
            }

            $(
                #[doc = concat!("See [`FetchOptions::", stringify!($method), "`].")]
                pub fn $method(mut self, $arg: $arg_ty) -> Self {
                    self.options = self.options.$method($arg);
                    self
                }
            )+
        }
    };
}

impl_common_builders!(FetchLocalParams, FetchWebParams, FetchS3Params);

// endregion: --- Common Parameter Builders
