//! Waiting for the hardware mode to change.
//!
//! The platform profile sysfs file supports `poll(2)` with `POLLPRI`: pressing
//! the vendor hotkey (Fn+Q on a Legion) wakes the waiter immediately with the
//! new value. Measured on kernel 7.3, both the ACPI path and the newer
//! platform-profile class behave this way, so there is no reason to poll in a
//! loop and no delay before limits follow the mode.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

/// Preferred first, because it is the interface that also accepts `custom`.
const CANDIDATES: &[&str] = &[
    "/sys/class/platform-profile/platform-profile-0/profile",
    "/sys/firmware/acpi/platform_profile",
];

pub struct ProfileWatcher {
    file: File,
    pub path: PathBuf,
}

impl ProfileWatcher {
    pub fn open() -> io::Result<Self> {
        let mut last = None;
        for candidate in CANDIDATES {
            let path = Path::new(candidate);
            if !path.exists() {
                continue;
            }
            match File::open(path) {
                Ok(file) => {
                    return Ok(Self {
                        file,
                        path: path.to_path_buf(),
                    })
                }
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "no platform profile interface found",
            )
        }))
    }

    pub fn current(&mut self) -> io::Result<String> {
        self.file.seek(SeekFrom::Start(0))?;
        let mut s = String::new();
        self.file.read_to_string(&mut s)?;
        Ok(s.trim().to_string())
    }

    /// Blocks until the mode changes, then returns the new one.
    ///
    /// `timeout_ms` of -1 waits forever. A finite timeout returns `Ok(None)`,
    /// which the caller uses to re-assert limits periodically in case firmware
    /// quietly reset them.
    pub fn wait(&mut self, timeout_ms: i32) -> io::Result<Option<String>> {
        // Safety: a single initialised pollfd for a file descriptor we own.
        let mut fds = libc::pollfd {
            fd: self.file.as_raw_fd(),
            events: libc::POLLPRI | libc::POLLERR,
            revents: 0,
        };
        let n = unsafe { libc::poll(&mut fds, 1, timeout_ms) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                return Ok(None);
            }
            return Err(e);
        }
        if n == 0 {
            return Ok(None);
        }
        self.current().map(Some)
    }
}
