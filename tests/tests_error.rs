use grabr::{Error, Result as GrabrResult};
use simple_fs::SPath;
use std::error::Error as _;
use std::io;

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn test_error_custom_messages() {
	// -- Setup & Fixtures
	let message = String::from("invalid configuration");
	let external = io::Error::new(io::ErrorKind::InvalidInput, message.clone());

	// -- Exec
	let errors = [
		Error::custom(&message),
		Error::custom_from_err(external),
		Error::from(message.as_str()),
		Error::from(&message),
		Error::from(message.clone()),
	];

	// -- Check
	for error in errors {
		assert!(error.to_string().contains(&message));
		assert!(matches!(error, Error::Custom(text) if text == message));
	}
}

#[test]
fn test_error_from_io_preserves_source() -> Result<()> {
	// -- Setup & Fixtures
	let kind = io::ErrorKind::PermissionDenied;

	// -- Exec
	let result: GrabrResult<()> = Err(io::Error::from(kind).into());

	// -- Check
	let error = result.err().ok_or("expected an I/O error")?;
	assert!(matches!(&error, Error::Io(source) if source.kind() == kind));
	let source = error
		.source()
		.and_then(|source| source.downcast_ref::<io::Error>())
		.ok_or("expected the underlying I/O error")?;
	assert_eq!(source.kind(), kind);

	Ok(())
}

#[test]
fn test_error_filesystem_preserves_path_and_source() -> Result<()> {
	// -- Setup & Fixtures
	let path = SPath::new("output/guide.md");
	let kind = io::ErrorKind::NotFound;

	// -- Exec
	let error = Error::Filesystem {
		path: path.clone(),
		source: io::Error::from(kind),
	};

	// -- Check
	assert!(matches!(&error, Error::Filesystem { path: failed_path, .. } if failed_path == &path));
	let source = error
		.source()
		.and_then(|source| source.downcast_ref::<io::Error>())
		.ok_or("expected the underlying filesystem error")?;
	assert_eq!(source.kind(), kind);

	Ok(())
}
