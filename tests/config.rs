use grabr::{FetchLocalParams, FetchOptions, FetchS3Params, FetchWebParams, WebStrategy};
use simple_fs::SPath;
use std::time::Duration;

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn test_fetch_params_new_defaults() -> Result<()> {
    // -- Setup & Fixtures
    let dest_dir = SPath::from("output");
    let url = "https://example.com/docs";

    // -- Exec
    let defaults = FetchOptions::default();
    let local = FetchLocalParams::new(SPath::from("docs"), dest_dir.clone());
    let web = FetchWebParams::new(url.to_owned(), dest_dir.clone());
    let s3 = FetchS3Params::new(String::from("my-bucket"), "output");

    // -- Check
    assert_eq!(local.path, SPath::from("docs"));
    assert_eq!(local.dest_dir, dest_dir);
    assert_eq!(web.url, url);
    assert_eq!(web.dest_dir, dest_dir);
    assert_eq!(web.strategy, WebStrategy::Auto);
    assert_eq!(WebStrategy::default(), WebStrategy::Auto);
    assert_eq!(s3.bucket, "my-bucket");
    assert_eq!(s3.dest_dir, dest_dir);
    assert_eq!(s3.prefix, None);
    assert_eq!(s3.key, None);
    assert_eq!(s3.region, None);
    assert_eq!(s3.endpoint, None);

    for options in [defaults, local.options, web.options, s3.options] {
        assert_eq!(options.include, None);
        assert_eq!(options.exclude, None);
        assert_eq!(options.max_files, None);
        assert_eq!(options.max_size, None);
        assert_eq!(options.timeout, None);
        assert_eq!(options.concurrency, 8);
        assert!(!options.prune);
        assert!(!options.adopt_existing);
        assert_eq!(options.state_dir, None);
    }

    Ok(())
}

#[test]
fn test_fetch_options_pattern_builders_replacement_and_append() -> Result<()> {
    // -- Setup & Fixtures
    let options = FetchOptions::default()
        .append_include("old.txt")
        .append_excludes(["old/**"]);

    // -- Exec
    let options = options
        .with_include(vec![String::from("**/*.md")])
        .append_include("README")
        .append_includes(["**/*.txt", "!drafts/**"])
        .with_exclude(["generated/**"])
        .append_exclude(String::from("private/**"))
        .append_excludes(["temp/**", "cache/**"]);

    // -- Check
    assert_eq!(
        options.include.as_deref().ok_or("Should have include patterns")?,
        ["**/*.md", "README", "**/*.txt", "!drafts/**"],
    );
    assert_eq!(
        options.exclude.as_deref().ok_or("Should have exclude patterns")?,
        ["generated/**", "private/**", "temp/**", "cache/**"],
    );
    Ok(())
}

#[test]
fn test_fetch_params_common_builders_all_sources() -> Result<()> {
    // -- Setup & Fixtures
    macro_rules! configure {
        ($params:expr) => {
            $params
                .with_include(["discarded"])
                .with_include(["**/*.md"])
                .append_include("README")
                .append_includes(["**/*.txt", "LICENSE"])
                .with_exclude(["discarded"])
                .with_exclude(["private/**"])
                .append_exclude("drafts/**")
                .append_excludes(["generated/**", "cache/**"])
                .with_max_files(0)
                .with_max_size(1_024)
                .with_timeout(Duration::from_secs(5))
                .with_concurrency(0)
                .with_prune(true)
                .with_adopt_existing(true)
                .with_state_dir("state")
        };
    }

    // -- Exec
    let local = configure!(FetchLocalParams::new("docs", "local-out"));
    let web = configure!(FetchWebParams::new("https://example.com", "web-out"));
    let s3 = configure!(FetchS3Params::new("my-bucket", "s3-out"));

    // -- Check
    for options in [local.options, web.options, s3.options] {
        assert_eq!(
            options.include.as_deref().ok_or("Should have include patterns")?,
            ["**/*.md", "README", "**/*.txt", "LICENSE"],
        );
        assert_eq!(
            options.exclude.as_deref().ok_or("Should have exclude patterns")?,
            ["private/**", "drafts/**", "generated/**", "cache/**"],
        );
        assert_eq!(options.max_files, Some(0));
        assert_eq!(options.max_size, Some(1_024));
        assert_eq!(options.timeout, Some(Duration::from_secs(5)));
        assert_eq!(options.concurrency, 0);
        assert!(options.prune);
        assert!(options.adopt_existing);
        assert_eq!(options.state_dir, Some(SPath::from("state")));
    }
    Ok(())
}

#[test]
fn test_fetch_params_with_options_replaces_shared_configuration() -> Result<()> {
    // -- Setup & Fixtures
    let initial = FetchOptions::default()
        .with_include(["old.md"])
        .with_exclude(["old/**"])
        .with_max_files(2)
        .with_max_size(10)
        .with_timeout(Duration::from_secs(1))
        .with_concurrency(1)
        .with_prune(true)
        .with_adopt_existing(true)
        .with_state_dir("old-state");
    let reusable = FetchOptions::default().with_include(["**/*.md"]);

    // -- Exec
    let local = FetchLocalParams::new("docs", "local-out")
        .with_options(initial.clone())
        .with_options(reusable.clone())
        .append_include("README");
    let web = FetchWebParams::new("https://example.com", "web-out")
        .with_strategy(WebStrategy::Git)
        .with_options(initial.clone())
        .with_options(reusable.clone())
        .with_max_files(100);
    let s3 = FetchS3Params::new("my-bucket", "s3-out")
        .with_prefix("docs/")
        .with_options(initial)
        .with_options(reusable)
        .with_state_dir(SPath::from("new-state"));

    // -- Check
    assert_eq!(web.strategy, WebStrategy::Git);
    assert_eq!(s3.prefix.as_deref(), Some("docs/"));

    for (options, include, max_files, state_dir) in [
        (local.options, &["**/*.md", "README"][..], None, None),
        (web.options, &["**/*.md"][..], Some(100), None),
        (s3.options, &["**/*.md"][..], None, Some(SPath::from("new-state"))),
    ] {
        assert_eq!(options.include.as_deref().ok_or("Should have include patterns")?, include);
        assert_eq!(options.exclude, None);
        assert_eq!(options.max_files, max_files);
        assert_eq!(options.max_size, None);
        assert_eq!(options.timeout, None);
        assert_eq!(options.concurrency, 8);
        assert!(!options.prune);
        assert!(!options.adopt_existing);
        assert_eq!(options.state_dir, state_dir);
    }
    Ok(())
}

#[test]
fn test_fetch_params_source_builders_preserve_selection() -> Result<()> {
    // -- Setup & Fixtures
    let web = FetchWebParams::new("https://example.com/repo.git", "web-out");
    let s3 = FetchS3Params::new("my-bucket", "s3-out");

    // -- Exec
    let web = web.with_strategy(WebStrategy::Git).with_strategy(WebStrategy::Http);
    let prefix_first = s3.clone().with_prefix("docs/").with_key("docs/index.html");
    let key_first = s3.with_key("docs/index.html").with_prefix("docs/");
    let configured = key_first.with_region("us-east-1").with_endpoint("https://s3.example.com");

    // -- Check
    assert_eq!(web.strategy, WebStrategy::Http);
    for params in [&prefix_first, &configured] {
        assert_eq!(params.prefix.as_deref(), Some("docs/"));
        assert_eq!(params.key.as_deref(), Some("docs/index.html"));
    }
    assert_eq!(configured.region.as_deref(), Some("us-east-1"));
    assert_eq!(configured.endpoint.as_deref(), Some("https://s3.example.com"));
    Ok(())
}
