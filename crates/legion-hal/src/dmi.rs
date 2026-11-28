//! Machine identification. The model code here is what a per-model profile is
//! keyed on: on Legion laptops `product_name` is the machine type (e.g. 83NN)
//! and `product_version` is the marketing name.

use crate::sysfs::opt_str;

const DMI: &str = "/sys/class/dmi/id";

#[derive(Debug, Clone, Default)]
pub struct Dmi {
    pub vendor: Option<String>,
    /// Machine type, e.g. "83NN". This is the profile key.
    pub product_name: Option<String>,
    /// Marketing name, e.g. "Legion Pro 5 16IRX10".
    pub product_version: Option<String>,
    pub board_name: Option<String>,
    pub bios_version: Option<String>,
    pub bios_date: Option<String>,
    /// Lenovo packs the machine type and family in here, never the shop SKU.
    pub product_sku: Option<String>,
}

impl Dmi {
    pub fn read() -> Self {
        Self {
            vendor: opt_str(format!("{DMI}/sys_vendor")),
            product_name: opt_str(format!("{DMI}/product_name")),
            product_version: opt_str(format!("{DMI}/product_version")),
            board_name: opt_str(format!("{DMI}/board_name")),
            bios_version: opt_str(format!("{DMI}/bios_version")),
            bios_date: opt_str(format!("{DMI}/bios_date")),
            product_sku: opt_str(format!("{DMI}/product_sku")),
        }
    }

    pub fn is_lenovo(&self) -> bool {
        self.vendor
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case("LENOVO"))
    }

    /// Key used to look up a model profile.
    pub fn model_key(&self) -> Option<&str> {
        self.product_name.as_deref()
    }
}
