//! Changing the charging policy and USB power-off charging.

use crate::ApplyError;
use legion_hal::battery;
use std::fs;
use std::io;

fn map_err(e: io::Error) -> ApplyError {
    if e.kind() == io::ErrorKind::PermissionDenied {
        ApplyError::NeedsRoot(e)
    } else {
        ApplyError::Io(e)
    }
}

/// Accepts the firmware's own names and friendlier ones: `fast`, `standard`,
/// `long-life` / `conservation`.
pub fn normalise(choice: &str) -> String {
    match choice.to_ascii_lowercase().replace('-', "_").as_str() {
        "fast" | "rapid" => "Fast".into(),
        "standard" | "normal" => "Standard".into(),
        "long_life" | "longlife" | "conservation" | "conserve" => "Long_Life".into(),
        other => other.to_string(),
    }
}

pub fn set_charge_type(choice: &str) -> Result<String, ApplyError> {
    let bat = battery::battery()
        .ok_or_else(|| ApplyError::Io(io::Error::new(io::ErrorKind::NotFound, "no battery")))?;
    let want = normalise(choice);
    if !bat.charge_types.iter().any(|c| c == &want) {
        return Err(ApplyError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "'{choice}' is not offered here; choose one of: {}",
                bat.charge_types.join(", ")
            ),
        )));
    }
    fs::write(bat.charge_types_path(), &want).map_err(map_err)?;
    let after = battery::battery().and_then(|b| b.charge_type);
    match after {
        Some(a) if a == want => Ok(a),
        other => Err(ApplyError::Io(io::Error::other(format!(
            "firmware reports {other:?} after writing {want}"
        )))),
    }
}

pub fn set_usb_charging(on: bool) -> Result<(), ApplyError> {
    fs::write(battery::usb_charging_path(), if on { "1" } else { "0" }).map_err(map_err)
}
