//! Platform profiles. Two interfaces exist and they are not equivalent: the
//! legacy ACPI one lists `custom` among its choices but rejects writing it,
//! while the newer platform-profile class accepts it. Code that only knows the
//! legacy path concludes `custom` is unavailable when it is not.

use crate::sysfs::{entries, opt_str};
use std::path::PathBuf;

const ACPI: &str = "/sys/firmware/acpi/platform_profile";
const ACPI_CHOICES: &str = "/sys/firmware/acpi/platform_profile_choices";
const CLASS: &str = "/sys/class/platform-profile";

#[derive(Debug, Clone, Default)]
pub struct Profiles {
    pub active: Option<String>,
    pub choices: Vec<String>,
    /// Newer per-handler interface, when present.
    pub class_handler: Option<PathBuf>,
    pub class_active: Option<String>,
    pub class_choices: Vec<String>,
}

impl Profiles {
    pub fn read() -> Self {
        let mut p = Profiles {
            active: opt_str(ACPI),
            choices: opt_str(ACPI_CHOICES)
                .map(|s| s.split_whitespace().map(String::from).collect())
                .unwrap_or_default(),
            ..Default::default()
        };
        if let Some(handler) = entries(CLASS).into_iter().find(|e| e.is_dir()) {
            p.class_active = opt_str(handler.join("profile"));
            p.class_choices = opt_str(handler.join("choices"))
                .map(|s| s.split_whitespace().map(String::from).collect())
                .unwrap_or_default();
            p.class_handler = Some(handler);
        }
        p
    }

    /// Whether `custom` can actually be selected, and through which path.
    pub fn custom_path(&self) -> Option<PathBuf> {
        if self.class_choices.iter().any(|c| c == "custom") {
            self.class_handler.as_ref().map(|h| h.join("profile"))
        } else {
            None
        }
    }
}
