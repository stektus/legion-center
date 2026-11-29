//! Writing fan targets.
//!
//! A non-zero target is a fixed speed the firmware will not override (see
//! [`legion_hal::fans`]), so this module only offers three safe things to the
//! outside: auto, maximum, and a value the caller has validated against
//! temperature. Holding a fixed speed over time is the daemon's job.

use crate::ApplyError;
use legion_hal::fans::{self, Fan};
use std::fs;
use std::io;

fn write(fan: &Fan, rpm: u64) -> Result<(), ApplyError> {
    if !fan.accepts(rpm) {
        return Err(ApplyError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "fan{} does not accept {rpm} rpm (range {:?}..{:?}, step {:?})",
                fan.index, fan.min, fan.max, fan.div
            ),
        )));
    }
    fs::write(&fan.target_path, rpm.to_string()).map_err(|e| {
        if e.kind() == io::ErrorKind::PermissionDenied {
            ApplyError::NeedsRoot(e)
        } else {
            ApplyError::Io(e)
        }
    })
}

/// Hands every fan back to the firmware. Always safe. Tries every fan even
/// when one fails, so a single bad node never leaves the others fixed; the
/// first error is returned.
pub fn all_auto() -> Result<(), ApplyError> {
    let mut first_error = None;
    for f in fans::fans() {
        if let Err(e) = write(&f, 0) {
            first_error.get_or_insert(e);
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Runs every fan at its maximum. Always safe for temperature.
pub fn all_max() -> Result<(), ApplyError> {
    for f in fans::fans() {
        if let Some(max) = f.max {
            write(&f, f.snap(max))?;
        }
    }
    Ok(())
}

/// Sets every fan to `rpm`, snapped to what each one accepts. Returns the
/// values actually written. The caller owns the temperature decision.
pub fn all_fixed(rpm: u64) -> Result<Vec<(u32, u64)>, ApplyError> {
    let mut written = Vec::new();
    for f in fans::fans() {
        let v = f.snap(rpm);
        write(&f, v)?;
        written.push((f.index, v));
    }
    Ok(written)
}
