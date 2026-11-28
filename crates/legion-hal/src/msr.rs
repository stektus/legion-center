//! Read-only MSR access.
//!
//! Nothing here writes. These registers answer questions sysfs cannot: whether
//! firmware locked the MSR power limits, where the thermal trip really is, and
//! — most useful of all — what the silicon itself says is currently holding it
//! back. [`limit_reasons`] turns guesswork into a one-line answer.
//!
//! Requires root and the `msr` module.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

pub mod reg {
    pub const APERF: u64 = 0xE8;
    pub const MPERF: u64 = 0xE7;
    pub const PLATFORM_INFO: u64 = 0xCE;
    pub const TEMPERATURE_TARGET: u64 = 0x1A2;
    pub const TURBO_RATIO_LIMIT: u64 = 0x1AD;
    pub const RAPL_POWER_UNIT: u64 = 0x606;
    pub const PKG_POWER_LIMIT: u64 = 0x610;
    pub const PKG_POWER_INFO: u64 = 0x614;
    pub const CORE_PERF_LIMIT_REASONS: u64 = 0x64F;
    pub const PKG_PERF_LIMIT_REASONS: u64 = 0x6B1;
    pub const HWP_CAPABILITIES: u64 = 0x771;
}

#[inline]
pub fn bits(value: u64, hi: u32, lo: u32) -> u64 {
    if hi >= 64 {
        return 0;
    }
    let width = hi - lo + 1;
    let mask = if width >= 64 {
        u64::MAX
    } else {
        (1u64 << width) - 1
    };
    (value >> lo) & mask
}

pub struct Msr {
    files: BTreeMap<u32, File>,
}

impl Msr {
    /// Opens `/dev/cpu/N/msr` for every given CPU. Fails as a whole if none
    /// can be opened, so the caller gets one clear "needs root" instead of a
    /// per-CPU mess.
    pub fn open(cpus: &[u32]) -> io::Result<Self> {
        let mut files = BTreeMap::new();
        let mut last_err = None;
        for &cpu in cpus {
            match File::open(format!("/dev/cpu/{cpu}/msr")) {
                Ok(f) => {
                    files.insert(cpu, f);
                }
                Err(e) => last_err = Some(e),
            }
        }
        if files.is_empty() {
            return Err(last_err.unwrap_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "no MSR devices; is the msr module loaded?",
                )
            }));
        }
        Ok(Self { files })
    }

    pub fn cpus(&self) -> impl Iterator<Item = u32> + '_ {
        self.files.keys().copied()
    }

    pub fn read(&self, cpu: u32, register: u64) -> io::Result<u64> {
        let f = self
            .files
            .get(&cpu)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("cpu{cpu} not open")))?;
        let mut buf = [0u8; 8];
        f.read_exact_at(&mut buf, register)?;
        Ok(u64::from_le_bytes(buf))
    }

    /// Convenience: read from the first available CPU.
    pub fn read_any(&self, register: u64) -> io::Result<u64> {
        let cpu = self
            .files
            .keys()
            .next()
            .copied()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no cpu"))?;
        self.read(cpu, register)
    }
}

/// MSR package power limits, plus the lock bit that explains why writing them
/// from the OS does nothing on this hardware.
#[derive(Debug, Clone, Copy)]
pub struct PkgPowerLimit {
    pub pl1_w: f64,
    pub pl1_enabled: bool,
    pub pl1_clamp: bool,
    pub pl2_w: f64,
    pub pl2_enabled: bool,
    pub locked: bool,
}

impl PkgPowerLimit {
    pub fn read(msr: &Msr) -> io::Result<Self> {
        let unit_raw = msr.read_any(reg::RAPL_POWER_UNIT)?;
        let power_unit = 1.0 / (1u64 << bits(unit_raw, 3, 0)) as f64;
        let v = msr.read_any(reg::PKG_POWER_LIMIT)?;
        Ok(Self {
            pl1_w: bits(v, 14, 0) as f64 * power_unit,
            pl1_enabled: bits(v, 15, 15) == 1,
            pl1_clamp: bits(v, 16, 16) == 1,
            pl2_w: bits(v, 46, 32) as f64 * power_unit,
            pl2_enabled: bits(v, 47, 47) == 1,
            locked: bits(v, 63, 63) == 1,
        })
    }
}

/// Where the thermal trip actually is: Tjmax minus the vendor offset.
#[derive(Debug, Clone, Copy)]
pub struct ThermalTarget {
    pub tjmax_c: u32,
    pub offset_c: u32,
}

impl ThermalTarget {
    pub fn read(msr: &Msr) -> io::Result<Self> {
        let v = msr.read_any(reg::TEMPERATURE_TARGET)?;
        Ok(Self {
            tjmax_c: bits(v, 23, 16) as u32,
            offset_c: bits(v, 29, 24) as u32,
        })
    }

    pub fn trip_c(&self) -> u32 {
        self.tjmax_c.saturating_sub(self.offset_c)
    }
}

/// What the silicon says is limiting it right now.
///
/// Bits 0..13 are live status, bits 16..29 are sticky log bits for the same
/// causes. A thermal cause and a power cause look identical from the outside;
/// this register is what tells them apart.
#[derive(Debug, Clone, Default)]
pub struct LimitReasons {
    pub now: Vec<&'static str>,
    pub logged: Vec<&'static str>,
}

const REASONS: &[(u32, &str)] = &[
    (0, "PROCHOT"),
    (1, "thermal"),
    (4, "residency state regulation"),
    (5, "running average thermal limit"),
    (6, "VR thermal alert"),
    (7, "VR thermal design current"),
    (8, "electrical design point / ICCmax"),
    (10, "PL1 (sustained power limit)"),
    (11, "PL2/PL3 (short power limit)"),
    (12, "max turbo ratio"),
    (13, "turbo transition attenuation"),
];

pub fn limit_reasons(value: u64) -> LimitReasons {
    let mut r = LimitReasons::default();
    for &(bit, text) in REASONS {
        if bits(value, bit, bit) == 1 {
            r.now.push(text);
        }
        if bits(value, bit + 16, bit + 16) == 1 {
            r.logged.push(text);
        }
    }
    r
}

/// Base (max non-turbo) frequency in MHz, used to turn APERF/MPERF into a real
/// average frequency.
pub fn base_mhz(msr: &Msr) -> io::Result<f64> {
    Ok(bits(msr.read_any(reg::PLATFORM_INFO)?, 15, 8) as f64 * 100.0)
}

/// Whether the silicon allows the ratio and TDP to be reprogrammed at all.
#[derive(Debug, Clone, Copy)]
pub struct PlatformCapabilities {
    pub base_mhz: f64,
    pub min_mhz: f64,
    pub programmable_ratio: bool,
    pub programmable_tdp: bool,
    pub programmable_temperature: bool,
}

impl PlatformCapabilities {
    pub fn read(msr: &Msr) -> io::Result<Self> {
        let v = msr.read_any(reg::PLATFORM_INFO)?;
        Ok(Self {
            base_mhz: bits(v, 15, 8) as f64 * 100.0,
            min_mhz: bits(v, 47, 40) as f64 * 100.0,
            programmable_ratio: bits(v, 28, 28) == 1,
            programmable_tdp: bits(v, 29, 29) == 1,
            programmable_temperature: bits(v, 30, 30) == 1,
        })
    }
}

/// Average frequency across CPUs between two calls, from APERF/MPERF.
pub struct FrequencyProbe {
    aperf: u64,
    mperf: u64,
    base_mhz: f64,
}

impl FrequencyProbe {
    pub fn new(msr: &Msr) -> io::Result<Self> {
        let (aperf, mperf) = Self::totals(msr)?;
        Ok(Self {
            aperf,
            mperf,
            base_mhz: base_mhz(msr)?,
        })
    }

    fn totals(msr: &Msr) -> io::Result<(u64, u64)> {
        let (mut a, mut m) = (0u64, 0u64);
        for cpu in msr.cpus() {
            a = a.wrapping_add(msr.read(cpu, reg::APERF)?);
            m = m.wrapping_add(msr.read(cpu, reg::MPERF)?);
        }
        Ok((a, m))
    }

    /// Average MHz while the cores were awake, since the previous call.
    pub fn sample(&mut self, msr: &Msr) -> io::Result<f64> {
        let (a, m) = Self::totals(msr)?;
        let da = a.wrapping_sub(self.aperf) as f64;
        let dm = m.wrapping_sub(self.mperf) as f64;
        self.aperf = a;
        self.mperf = m;
        Ok(if dm > 0.0 {
            self.base_mhz * da / dm
        } else {
            0.0
        })
    }
}
