use super::*;

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn test_fetch_result_from_report_counts_and_ordering() {
    // -- Setup & Fixtures
    let mut entries = [
        ("z.txt", FileOutcome::Conflict(ConflictReason::LocallyModified)),
        ("b/old.txt", FileOutcome::Retained),
        ("a.txt", FileOutcome::Unchanged),
        ("c.txt", FileOutcome::Removed),
        ("b/new.txt", FileOutcome::Added),
        ("adopt.txt", FileOutcome::Adopted),
        ("b.txt", FileOutcome::Updated),
    ]
    .map(|(path, outcome)| FetchedFile::from_outcome(path.into(), 100, outcome));
    let bytes_transferred = 37;

    // -- Exec
    let result = report(entries.to_vec(), bytes_transferred);
    entries.reverse();
    let reversed_result = report(entries.to_vec(), bytes_transferred);

    // -- Check
    let expected = [
        ("a.txt", FileStatus::Unchanged),
        ("adopt.txt", FileStatus::Adopted),
        ("b.txt", FileStatus::Updated),
        ("b/new.txt", FileStatus::Added),
        ("b/old.txt", FileStatus::Retained),
        ("c.txt", FileStatus::Removed),
        ("z.txt", FileStatus::Conflict),
    ];
    for report in [result, reversed_result] {
        let entries: Vec<_> = report.files.iter().map(|file| (file.path.as_str(), file.status)).collect();
        assert_eq!(entries.as_slice(), &expected);
        assert_eq!(
            report.stats,
            FetchStats {
                added: 1,
                updated: 1,
                unchanged: 1,
                adopted: 1,
                retained: 1,
                removed: 1,
                conflicts: 1,
                bytes_transferred,
            }
        );
        assert!(report.has_changes());
        assert!(report.has_conflicts());
    }
}

#[test]
fn test_fetch_result_has_changes_by_status() {
    // -- Setup & Fixtures
    let cases = [
        (FileOutcome::Added, true, false),
        (FileOutcome::Updated, true, false),
        (FileOutcome::Removed, true, false),
        (FileOutcome::Unchanged, false, false),
        (FileOutcome::Adopted, false, false),
        (FileOutcome::Retained, false, false),
        (FileOutcome::Conflict(ConflictReason::UnmanagedDestination), false, true),
    ];

    // -- Exec & Check
    for (outcome, changes, conflicts) in cases {
        let result = report(vec![FetchedFile::from_outcome("entry.txt".into(), 10, outcome)], 0);
        assert_eq!(result.has_changes(), changes, "{:?}", result.files[0].status);
        assert_eq!(result.has_conflicts(), conflicts, "{:?}", result.files[0].status);
        assert_eq!(result.files[0].conflict.is_some(), conflicts);
    }
}

#[test]
fn test_fetched_file_from_outcome_conflict_reasons() {
    // -- Setup & Fixtures
    let reasons = [
        ConflictReason::LocallyModified,
        ConflictReason::UnmanagedDestination,
        ConflictReason::IncompatibleDestination,
    ];

    // -- Exec & Check
    for reason in reasons {
        let file = FetchedFile::from_outcome("entry.txt".into(), 20, FileOutcome::Conflict(reason));
        assert_eq!(file.status, FileStatus::Conflict);
        assert_eq!(file.conflict, Some(reason));
    }
}

#[test]
fn test_fetch_result_from_report_empty() {
    // -- Setup & Fixtures
    let files = Vec::new();

    // -- Exec
    let result = report(files, 0);

    // -- Check
    assert_eq!(result.source, "source");
    assert_eq!(result.kind, ResourceKind::LocalDir);
    assert_eq!(result.dest_dir.as_str(), "destination");
    assert!(result.files.is_empty());
    assert_eq!(result.stats, FetchStats::default());
    assert!(!result.has_changes());
    assert!(!result.has_conflicts());
}

#[test]
fn test_fetch_result_from_report_upstream_removal_size() -> Result<()> {
    // -- Setup & Fixtures
    let installed_size = 512;
    let outcomes = [
        (FileOutcome::Removed, FileStatus::Removed),
        (FileOutcome::Retained, FileStatus::Retained),
        (FileOutcome::Conflict(ConflictReason::LocallyModified), FileStatus::Conflict),
    ];

    // -- Exec & Check
    for (outcome, status) in outcomes {
        let result = report(vec![FetchedFile::from_outcome("old.txt".into(), installed_size, outcome)], 0);
        let file = result.files.first().ok_or("Should report the upstream removal")?;
        assert_eq!(file.status, status);
        assert_eq!(file.size, installed_size);
        assert_eq!(result.stats.bytes_transferred, 0);
    }

    Ok(())
}

// region:    --- Test Support

fn report(files: Vec<FetchedFile>, bytes_transferred: u64) -> FetchResult {
    FetchResult::from_report("source".into(), ResourceKind::LocalDir, "destination".into(), files, bytes_transferred)
}

// endregion: --- Test Support
