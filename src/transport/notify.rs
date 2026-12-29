//! A rename publishes each message. Arm before scanning and rearm before
//! returning to the scan so a burst of renames can coalesce safely. The
//! files remain authoritative even if notifications fail or are unavailable.
use std::{path::Path, thread, time::Duration};

#[cfg(not(windows))]
pub(super) fn watch(_: &Path, _: u32) -> impl FnMut(Duration) {
    thread::sleep
}

#[cfg(windows)]
pub(super) fn watch(dir: &Path, max_wait_ms: u32) -> impl FnMut(Duration) {
    let mut change = windows::Change::open(dir);
    move |poll| {
        // Even when idle, periodically check cancellation and owner leases.
        if change
            .as_ref()
            .is_none_or(|c| c.wait(max_wait_ms).is_none())
        {
            change = None;
            thread::sleep(poll);
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::{os::windows::ffi::OsStrExt, path::Path};
    use windows_sys::Win32::{
        Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Storage::FileSystem::{
            FILE_NOTIFY_CHANGE_FILE_NAME, FindCloseChangeNotification,
            FindFirstChangeNotificationW, FindNextChangeNotification,
        },
        System::Threading::WaitForSingleObject,
    };

    pub(super) struct Change(HANDLE);

    impl Change {
        pub(super) fn open(dir: &Path) -> Option<Self> {
            let path: Vec<_> = dir.as_os_str().encode_wide().chain([0]).collect();
            // SAFETY: path is a live, NUL-terminated UTF-16 directory name.
            let h = unsafe {
                FindFirstChangeNotificationW(path.as_ptr(), 0, FILE_NOTIFY_CHANGE_FILE_NAME)
            };
            if h == INVALID_HANDLE_VALUE {
                None
            } else {
                Some(Self(h))
            }
        }

        pub(super) fn wait(&self, ms: u32) -> Option<bool> {
            // SAFETY: This synchronous wait borrows the live handle. Only
            // successful signals are rearmed, never timeouts.
            unsafe {
                match WaitForSingleObject(self.0, ms) {
                    WAIT_TIMEOUT => Some(false),
                    WAIT_OBJECT_0 if FindNextChangeNotification(self.0) != 0 => Some(true),
                    _ => None,
                }
            }
        }
    }

    impl Drop for Change {
        fn drop(&mut self) {
            // SAFETY: We own this valid notification handle exclusively.
            unsafe { FindCloseChangeNotification(self.0) };
        }
    }

    #[test]
    fn notifications_survive_timeouts_and_rearm_before_the_next_scan() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let watch = Change::open(dir.path()).unwrap();
        assert_eq!(watch.wait(0), Some(false));
        for name in ["request", "response"] {
            std::fs::write(dir.path().join(name), b"{}")?;
            assert_eq!(watch.wait(5000), Some(true));
        }
        drop(watch);
        dir.close()
    }
}
