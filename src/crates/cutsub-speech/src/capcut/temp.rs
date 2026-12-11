//! Per-job scratch space shared by cloud transcription and native transport.
use std::path::{Path, PathBuf};

pub(super) fn directory() -> Result<tempfile::TempDir, String> {
    directory_with(&std::env::temp_dir(), || {
        cutsub_host::AppDirs::locate().map(|dirs| dirs.data.join("capcut-temp"))
    })
}

fn directory_with(
    primary: &Path,
    fallback: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<tempfile::TempDir, String> {
    let primary_error = match tempfile::tempdir_in(primary) {
        Ok(temp) => return Ok(temp),
        Err(error) => format!("system temp {}: {error}", primary.display()),
    };
    let temp = (|| {
        let fallback = fallback()?;
        std::fs::create_dir_all(&fallback)
            .and_then(|()| tempfile::tempdir_in(&fallback))
            .map_err(|error| format!("application temp {}: {error}", fallback.display()))
    })()
    .map_err(|error| {
        format!("Cannot create CapCut temporary directory; {primary_error}; {error}")
    })?;
    log::warn!(
        "capcut: {primary_error}; using application temporary directory {}",
        temp.path().display()
    );
    Ok(temp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn available_system_temp_needs_no_application_directory_and_cleans_up() {
        let scratch = tempfile::tempdir().unwrap();
        let temp = directory_with(scratch.path(), || panic!("unneeded fallback")).unwrap();
        let path = temp.path().to_path_buf();
        assert!(path.starts_with(scratch.path()));
        std::fs::write(path.join("chunk.wav"), b"temporary audio").unwrap();
        drop(temp);
        assert!(!path.exists());
    }

    #[test]
    fn missing_system_temp_uses_separate_application_directories_and_cleans_up() {
        let scratch = tempfile::tempdir().unwrap();
        let primary = scratch.path().join("missing-system-temp");
        let fallback = scratch.path().join("application").join("capcut-temp");
        let first = directory_with(&primary, || Ok(fallback.clone())).unwrap();
        let second = directory_with(&primary, || Ok(fallback.clone())).unwrap();
        let first_path = first.path().to_path_buf();
        let second_path = second.path().to_path_buf();
        assert!(first_path.starts_with(&fallback));
        assert!(second_path.starts_with(&fallback));
        assert_ne!(first_path, second_path);
        assert!(!primary.exists());
        std::fs::write(first_path.join("chunk.wav"), b"temporary audio").unwrap();
        drop(first);
        assert!(!first_path.exists());
        assert!(second_path.is_dir());
        drop(second);
        assert!(!second_path.exists());
    }

    #[test]
    fn a_file_at_system_temp_is_preserved_when_using_the_application_directory() {
        let scratch = tempfile::tempdir().unwrap();
        let primary = scratch.path().join("system-temp-file");
        std::fs::write(&primary, b"keep this file").unwrap();
        let fallback = scratch.path().join("capcut-temp");
        let temp = directory_with(&primary, || Ok(fallback.clone())).unwrap();
        assert!(temp.path().starts_with(&fallback));
        assert_eq!(std::fs::read(&primary).unwrap(), b"keep this file");
    }

    #[test]
    fn both_unavailable_directories_report_both_paths_and_preserve_existing_files() {
        let scratch = tempfile::tempdir().unwrap();
        let primary = scratch.path().join("system-temp-file");
        let fallback = scratch.path().join("application-temp-file");
        std::fs::write(&primary, b"system sentinel").unwrap();
        std::fs::write(&fallback, b"application sentinel").unwrap();
        let error = directory_with(&primary, || Ok(fallback.clone())).unwrap_err();
        assert!(error.contains(&primary.display().to_string()), "{error}");
        assert!(error.contains(&fallback.display().to_string()), "{error}");
        assert_eq!(std::fs::read(&primary).unwrap(), b"system sentinel");
        assert_eq!(std::fs::read(&fallback).unwrap(), b"application sentinel");
    }

    #[test]
    fn unavailable_application_location_preserves_the_system_error() {
        let scratch = tempfile::tempdir().unwrap();
        let primary = scratch.path().join("missing-system-temp");
        let error = directory_with(&primary, || Err("application location unavailable".into()))
            .unwrap_err();
        assert!(error.contains(&primary.display().to_string()), "{error}");
        assert!(
            error.contains("application location unavailable"),
            "{error}"
        );
    }
}
