//! Windows AppContainers can give each command its own temporary directory.
//! Give the project a common private channel across hosts. Never inherit a
//! project's access list or trust a directory just because its name matches.
use anyhow::{Context, Result, ensure};
use std::{
    fs, io,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, HANDLE},
    Security::*,
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, FILE_ALL_ACCESS,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, GetFileInformationByHandle,
    },
};

// GetCurrentProcessToken() is a pseudo handle. It is never closed.
const TOKEN: HANDLE = -4isize as HANDLE;

fn checked(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

// Canonicalization can fail in an isolated shell even when it can access
// the directory. Use its volume and file ID across case and path aliases.
pub(super) fn directory_id(path: &Path) -> io::Result<String> {
    let dir = fs::File::options()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: The handle remains open and info is a writable output buffer.
    checked(unsafe { GetFileInformationByHandle(dir.as_raw_handle(), &mut info) })?;
    Ok(format!(
        "{:08x}-{:08x}{:08x}",
        info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
    ))
}

// A portable installation can be visible to shells with different profiles.
// Store only its project index here. Read-only installations use per-user state.
pub(super) fn catalog(executable: &Path) -> Result<PathBuf> {
    let dir = executable
        .parent()
        .context("Missing installation directory")?
        .join(".propolis-sessions");
    private(&dir, true)?;
    Ok(dir)
}

fn ordinary_directory(path: &Path) -> Result<bool> {
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        other => other?,
    };
    ensure!(
        meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "Expected a local directory without redirects at {}",
        path.display()
    );
    Ok(true)
}

pub(super) fn registry(project: &Path, create: bool) -> Result<PathBuf> {
    let home = project.join(".propolis");
    let path = home.join("sessions");
    if !ordinary_directory(&home)? || (!ordinary_directory(&path)? && !create) {
        return Ok(path);
    }
    private(&path, create).context(
        "Cannot use the private project session directory. Set PROPOLIS_WORKSPACE_SESSION_DIR to a private directory shared by the clients."
    )?;
    Ok(path)
}

fn private(path: &Path, create: bool) -> Result<()> {
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut size = 0;
    with_owner_acl(|attributes, sid, acl| {
        if create {
            // SAFETY: The UTF-16 path is terminated. All descriptor data lives
            // until the directory has been created with these permissions.
            if unsafe { CreateDirectoryW(name.as_ptr(), attributes) } == 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(ERROR_ALREADY_EXISTS as i32) {
                    return Err(err.into());
                }
            }
        }
        ensure!(
            ordinary_directory(path)?,
            "Missing private session directory"
        );
        // Our descriptor contains one owner and one inheritable grant. Reject
        // larger or differently configured directories instead of changing ACLs.
        let mut data = [0usize; 128];
        let actual = data.as_mut_ptr().cast();
        let mut owner = ptr::null_mut();
        let mut actual_acl = ptr::null_mut();
        let (mut defaulted, mut present, mut control, mut rev) = (0, 0, 0, 0);
        // SAFETY: GetFileSecurityW returns a valid self-relative descriptor.
        // Its components and the template ACL stay alive through comparison.
        unsafe {
            checked(GetFileSecurityW(
                name.as_ptr(),
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                actual,
                size_of_val(&data) as u32,
                &mut size,
            ))?;
            checked(GetSecurityDescriptorOwner(
                actual,
                &mut owner,
                &mut defaulted,
            ))?;
            checked(GetSecurityDescriptorControl(actual, &mut control, &mut rev))?;
            checked(GetSecurityDescriptorDacl(
                actual,
                &mut present,
                &mut actual_acl,
                &mut defaulted,
            ))?;
            ensure!(
                !owner.is_null()
                    && EqualSid(sid, owner) != 0
                    && control & SE_DACL_PROTECTED != 0
                    && present != 0
                    && !actual_acl.is_null()
                    && (*actual_acl).AceCount == 1,
                "Session directory is not private"
            );
            let mut expected = ptr::null_mut();
            let mut found = ptr::null_mut();
            checked(GetAce(acl, 0, &mut expected))?;
            checked(GetAce(actual_acl, 0, &mut found))?;
            let len = (*expected.cast::<ACE_HEADER>()).AceSize as usize;
            ensure!(
                (*found.cast::<ACE_HEADER>()).AceSize as usize == len
                    && std::slice::from_raw_parts(expected.cast::<u8>(), len)
                        == std::slice::from_raw_parts(found.cast::<u8>(), len),
                "Unexpected session directory permissions"
            );
        }
        Ok(())
    })
}

pub(super) fn with_owner_acl<T>(
    f: impl FnOnce(&SECURITY_ATTRIBUTES, PSID, *mut ACL) -> Result<T>,
) -> Result<T> {
    let mut size = 0;
    // TOKEN_USER plus its SID (at most 68 bytes). Buffers are pointer-aligned.
    let mut user = [0usize; 32];
    let mut storage = [0usize; 32];
    let acl = storage.as_mut_ptr().cast::<ACL>();
    // SAFETY: Both buffers are aligned and sized for the requested structures.
    // Windows bounds-checks their lengths. The SID points into user, which
    // remains alive for construction and verification of the security descriptor.
    let sid = unsafe {
        checked(GetTokenInformation(
            TOKEN,
            TokenUser,
            user.as_mut_ptr().cast(),
            size_of_val(&user) as u32,
            &mut size,
        ))?;
        let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        checked(InitializeAcl(
            acl,
            size_of_val(&storage) as u32,
            ACL_REVISION,
        ))?;
        checked(AddAccessAllowedAceEx(
            acl,
            ACL_REVISION,
            CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE,
            FILE_ALL_ACCESS,
            sid,
        ))?;
        sid
    };

    let mut descriptor = SECURITY_DESCRIPTOR {
        Revision: 1,
        Control: SE_DACL_PRESENT | SE_DACL_PROTECTED,
        Owner: sid,
        Dacl: acl,
        ..Default::default()
    };
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: (&mut descriptor as *mut SECURITY_DESCRIPTOR).cast(),
        bInheritHandle: 0,
    };

    f(&attributes, sid, acl)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_are_independent_of_the_requested_directory_name() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let a = dir.path().join("Workspace");
        let b = dir.path().join("workspace");
        fs::create_dir(&a)?;
        let id = directory_id(&a)?;
        assert_ne!(id, directory_id(dir.path())?);
        if b.exists() {
            assert_eq!(id, directory_id(&b)?);
        }
        Ok(())
    }

    #[test]
    fn private_channel_is_reusable_and_discovery_creates_nothing() -> Result<()> {
        let project = tempfile::tempdir()?;
        let path = registry(project.path(), false)?;
        assert!(!project.path().join(".propolis").exists());
        fs::create_dir(project.path().join(".propolis"))?;
        assert_eq!(registry(project.path(), false)?, path);
        assert!(!path.exists());
        assert_eq!(registry(project.path(), true)?, path);
        assert!(path.is_dir());
        assert_eq!(registry(project.path(), false)?, path);
        assert_eq!(registry(project.path(), true)?, path);
        Ok(())
    }

    #[test]
    fn inherited_permissions_are_never_adopted_or_modified() -> Result<()> {
        let project = tempfile::tempdir()?;
        let path = project.path().join(".propolis/sessions");
        fs::create_dir_all(&path)?;
        let sentinel = path.join("existing");
        fs::write(&sentinel, "unchanged")?;
        assert!(registry(project.path(), false).is_err());
        assert!(registry(project.path(), true).is_err());
        assert_eq!(fs::read_to_string(sentinel)?, "unchanged");
        Ok(())
    }
}
