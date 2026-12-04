//! Deleting files recoverably: they go to the user's Trash.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

/// Moves the file or folder at `path` to the Trash and returns where it
/// landed (the Trash renames on a name clash). Blocking: call it off the UI
/// thread.
///
/// # Errors
/// If `path` does not exist, is not valid UTF-8, or the system refuses (no
/// permission, a volume without a Trash).
#[cfg(target_os = "macos")]
pub fn move_to_trash(path: &Path) -> Result<PathBuf> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};

    // A dangling symlink is still something to delete.
    path.symlink_metadata()
        .with_context(|| format!("cannot delete {}", path.display()))?;
    let text = path
        .to_str()
        .with_context(|| format!("{} is not valid UTF-8", path.display()))?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(text));
    let mut landed = None;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut landed))
        .map_err(|e| anyhow::anyhow!("{}", e.localizedDescription()))
        .with_context(|| format!("moving {} to the Trash", path.display()))?;
    Ok(landed
        .and_then(|url| url.path())
        .map_or_else(|| path.to_path_buf(), |p| PathBuf::from(p.to_string())))
}

/// There is no Trash to move to on this platform.
///
/// # Errors
/// Always.
#[cfg(not(target_os = "macos"))]
pub fn move_to_trash(path: &Path) -> Result<PathBuf> {
    anyhow::bail!(
        "moving {} to the Trash is not supported on this platform",
        path.display()
    )
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn file_and_folder_leave_the_tree_and_survive_in_the_trash() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("gridterm-trash-test.txt");
        std::fs::write(&file, "keep me").unwrap();
        let dir = tmp.path().join("gridterm-trash-test-dir");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("inner.txt"), "x").unwrap();

        let trashed_file = move_to_trash(&file).unwrap();
        let trashed_dir = move_to_trash(&dir).unwrap();

        assert!(!file.exists() && !dir.exists());
        assert_eq!(std::fs::read_to_string(&trashed_file).unwrap(), "keep me");
        assert!(trashed_dir.join("inner.txt").is_file());
        // Do not litter the Trash of whoever runs the tests.
        std::fs::remove_file(trashed_file).unwrap();
        std::fs::remove_dir_all(trashed_dir).unwrap();
    }

    #[test]
    fn missing_path_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(move_to_trash(&tmp.path().join("nope")).is_err());
    }
}
