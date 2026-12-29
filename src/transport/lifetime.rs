//! Some Windows command hosts reap all descendants when the launching
//! command exits. Let concurrent callers collect their replies before that
//! client leaves. No service or process ever escapes the enclosing job.
use std::{fs::File, io, path::Path, sync::Mutex, thread, time::Duration};
use windows_sys::Win32::System::JobObjects::{
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, QueryInformationJobObject,
};

pub(super) fn session_bound() -> bool {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // SAFETY: A null handle queries our own job. The output buffer matches
    // the information class and stays valid throughout the synchronous call.
    let ok = unsafe {
        QueryInformationJobObject(
            std::ptr::null_mut(),
            JobObjectExtendedLimitInformation,
            (&mut limits as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&limits) as u32,
            std::ptr::null_mut(),
        )
    };
    ok != 0 && limits.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE != 0
}

pub(super) fn enter(inbox: &Path) -> io::Result<Option<File>> {
    let file = match File::open(inbox.join("clients")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    fs2::FileExt::lock_shared(&file)?;
    Ok(Some(file))
}

#[derive(Default)]
pub(super) struct Host(Mutex<Option<File>>);

impl Host {
    pub(super) fn started(&self, inbox: &Path) {
        *self.0.lock().unwrap() = File::options()
            .read(true)
            .write(true)
            .open(inbox.join("clients"))
            .ok();
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let Ok(Some(file)) = self.0.get_mut() else {
            return;
        };
        // A queued exclusive lock can block new readers. Probe instead so
        // teammates can continue working during a long synchronous job.
        while let Err(e) = fs2::FileExt::try_lock_exclusive(file) {
            if e.raw_os_error() != fs2::lock_contended_error().raw_os_error() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn an_ephemeral_host_outlives_other_in_flight_calls() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        assert!(enter(dir.path())?.is_none());
        File::create_new(dir.path().join("clients"))?;
        let host = Host::default();
        host.started(dir.path());
        let first = enter(dir.path())?.unwrap();
        let (tx, rx) = mpsc::channel();
        let waiter = thread::spawn(move || {
            drop(host);
            tx.send(()).unwrap();
        });
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(100)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        let second = enter(dir.path())?.unwrap();
        drop(first);
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(100)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        drop(second);
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        waiter.join().unwrap();
        Ok(())
    }
}
