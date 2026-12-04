//! Reading files the person chose.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

/// The whole file, or `None` when it holds more than `limit` bytes. The read
/// itself stops there, since a file can grow after its size was looked at.
pub fn read_capped(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let meta = fs::metadata(path)?;
    // Opening a pipe blocks and a device can go on for ever.
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    if meta.len() > limit {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= limit).then_some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("sealbook-read-{name}-{}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_file_up_to_the_limit_is_read_and_a_larger_one_is_not() {
        let path = temp("limit", b"1234");
        assert_eq!(read_capped(&path, 4).unwrap(), Some(b"1234".to_vec()));
        assert_eq!(read_capped(&path, 3).unwrap(), None);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn what_is_not_a_regular_file_is_refused() {
        assert!(read_capped(&std::env::temp_dir(), 4).is_err());
        // A device reports no length and never ends.
        #[cfg(unix)]
        assert!(read_capped(Path::new("/dev/zero"), 4).is_err());
        assert!(read_capped(Path::new("/no/such/file"), 4).is_err());
    }
}
