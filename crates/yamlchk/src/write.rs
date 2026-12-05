use std::fs;
use std::io::{self, Write};
use std::path::Path;

use astral_yaml::Source;
use tempfile::NamedTempFile;

fn same_file(before: &fs::Metadata, after: &fs::Metadata) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.dev() != after.dev() || before.ino() != after.ino() {
            return Ok(false);
        }
    }
    Ok(after.is_file()
        && before.len() == after.len()
        && before.modified()? == after.modified()?
        && before.permissions() == after.permissions())
}

pub(super) fn replace(path: &Path, source: &Source<'_>, candidate: &str) -> io::Result<()> {
    let bytes = source.encoding().encode(candidate);
    // Without a BOM the first characters determine the byte encoding.
    if !Source::from_bytes(&bytes).is_ok_and(|decoded| decoded.text() == candidate) {
        return Err(io::Error::other("cannot preserve YAML encoding"));
    }

    let mut file = NamedTempFile::new_in(path.parent().unwrap())?;
    file.write_all(&bytes)?;

    let changed = || io::Error::other("file changed during formatting");
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.len() != source.bytes().len() as u64 {
        return Err(changed());
    }
    if metadata.permissions().readonly() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "file is read-only",
        ));
    }

    // Ask the OS to check this user's write access without truncating the file.
    let original = fs::File::options().read(true).write(true).open(path)?;
    if !same_file(&metadata, &original.metadata()?)?
        || crate::read_limited(&original, source.bytes().len())? != source.bytes()
    {
        return Err(changed());
    }

    file.as_file().set_permissions(metadata.permissions())?;
    if !same_file(&metadata, &path.symlink_metadata()?)? {
        return Err(changed());
    }
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input");
        let source = Source::from_bytes(b"[ a,b ]").unwrap();
        fs::write(&path, "changed").unwrap();
        assert!(replace(&path, &source, "[a, b]\n").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "changed");
    }
}
