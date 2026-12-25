//! Files only this user may read.

use std::io;
use std::path::Path;

/// Writes a file that only this user may read: on Unix it is made so, never open for a moment
/// first. On Windows the user's own folders are private already.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    // One that was there keeps the mode it had.
    owner_only(path, 0o600);
    io::Write::write_all(&mut file, bytes)
}

/// Takes every other user's access away. On Windows it does nothing.
pub fn owner_only(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

/// `bytes` in a form only this user on this computer can turn back with [`unseal`] and the same
/// `purpose` (Windows' data protection). Elsewhere they stay as they are, and the mode
/// [`write()`] gives the file is what guards them.
pub fn seal(bytes: &[u8], purpose: &str) -> io::Result<Vec<u8>> {
    #[cfg(windows)]
    {
        crate::win::seal::seal(bytes, purpose.as_bytes())
    }
    #[cfg(not(windows))]
    {
        let _ = purpose;
        Ok(bytes.to_vec())
    }
}

/// What [`seal`] was given; an error when it was sealed by another user or computer or for
/// another purpose, or was changed since.
pub fn unseal(sealed: &[u8], purpose: &str) -> io::Result<Vec<u8>> {
    #[cfg(windows)]
    {
        crate::win::seal::unseal(sealed, purpose.as_bytes())
    }
    #[cfg(not(windows))]
    {
        let _ = purpose;
        Ok(sealed.to_vec())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn what_was_sealed_comes_back() {
        for text in ["", "ochs_secret"] {
            let sealed = seal(text.as_bytes(), "a").unwrap();
            assert_eq!(unseal(&sealed, "a").unwrap(), text.as_bytes());
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_seal_hides_its_content_and_breaks_when_touched_or_used_for_something_else() {
        let sealed = seal(b"ochs_secret", "a").unwrap();
        assert!(!sealed.windows(5).any(|w| w == b"ochs_"));
        assert!(unseal(&sealed, "b").is_err());
        let mut touched = sealed;
        *touched.last_mut().unwrap() ^= 1;
        assert!(unseal(&touched, "a").is_err());
        assert!(unseal(b"plain", "a").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_the_users_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s");
        std::fs::write(&path, "old").unwrap();
        write(&path, b"new").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
