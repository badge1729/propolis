//! Shared path checks for workspace storage, locks and private session directories.
use anyhow::{Result, ensure};
use std::{
    borrow::Cow,
    fs::{self, File, Metadata},
    io,
    path::Path,
};

/// SQLite and Win32 renames take raw paths. Use the extended spelling of the
/// existing parent when the target or its journal could exceed MAX_PATH.
/// The last component might not exist yet and must never be dereferenced.
pub(crate) fn native_target(path: &Path) -> io::Result<Cow<'_, Path>> {
    #[cfg(windows)]
    {
        let full = std::path::absolute(path)?;
        if full.as_os_str().len() + "-journal".len()
            >= windows_sys::Win32::Foundation::MAX_PATH as usize
            && let (Some(parent), Some(name)) = (full.parent(), full.file_name())
        {
            return Ok(Cow::Owned(parent.canonicalize()?.join(name)));
        }
    }
    Ok(Cow::Borrowed(path))
}

/// Even an extension does not make a device name a portable file or folder.
pub(crate) fn windows_device(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || matches!(
        stem.strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT")),
        Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
    )
}

fn metadata(path: &Path) -> Result<Option<Metadata>> {
    let meta = match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    // Junctions can redirect a whole directory without being symlinks.
    #[cfg(windows)]
    let redirected = {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    };
    #[cfg(not(windows))]
    let redirected = meta.is_symlink();
    ensure!(
        !redirected,
        "Expected a local path without redirects at {}",
        path.display()
    );
    Ok(Some(meta))
}

pub(crate) fn directory(path: &Path) -> Result<bool> {
    let Some(meta) = metadata(path)? else {
        return Ok(false);
    };
    ensure!(meta.is_dir(), "Expected a directory at {}", path.display());
    Ok(true)
}

pub(crate) fn file(path: &Path) -> Result<Option<Metadata>> {
    let meta = metadata(path)?;
    ensure!(
        meta.as_ref().is_none_or(Metadata::is_file),
        "Expected a regular file at {}",
        path.display()
    );
    Ok(meta)
}

pub(crate) fn lockfile(project: &Path, name: &str) -> Result<File> {
    let home = project.join(".propolis");
    if !directory(&home)? {
        fs::create_dir_all(&home)?;
    }
    let path = home.join(name);
    file(&path)?;
    Ok(File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?)
}
