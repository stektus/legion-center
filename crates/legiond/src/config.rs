//! One line per hardware mode, so the file reads like the thing it describes.
//!
//! ```text
//! # mode      = PL1 PL2   (watts, sustained then burst)
//! balanced    = 70 100
//! performance = 90 120
//! ```
//!
//! A mode with no line is left alone. That matters: it means a half-filled
//! config degrades into "do nothing here" instead of into a wrong value.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModeLimits {
    pub pl1_w: f64,
    pub pl2_w: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Config {
    pub modes: BTreeMap<String, ModeLimits>,
    /// Lines that could not be understood, reported rather than ignored.
    pub problems: Vec<String>,
}

impl Config {
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        Ok(Self::parse(&fs::read_to_string(path)?))
    }

    pub fn parse(text: &str) -> Self {
        let mut cfg = Config::default();
        for (n, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((mode, values)) = line.split_once('=') else {
                cfg.problems
                    .push(format!("line {}: expected 'mode = PL1 PL2'", n + 1));
                continue;
            };
            let nums: Vec<&str> = values.split_whitespace().collect();
            if nums.len() != 2 {
                cfg.problems.push(format!(
                    "line {}: expected two numbers, got {}",
                    n + 1,
                    nums.len()
                ));
                continue;
            }
            match (nums[0].parse::<f64>(), nums[1].parse::<f64>()) {
                (Ok(pl1), Ok(pl2)) => {
                    cfg.modes.insert(
                        mode.trim().to_string(),
                        ModeLimits {
                            pl1_w: pl1,
                            pl2_w: pl2,
                        },
                    );
                }
                _ => cfg.problems.push(format!(
                    "line {}: '{}' is not two numbers",
                    n + 1,
                    values.trim()
                )),
            }
        }
        cfg
    }

    pub fn for_mode(&self, mode: &str) -> Option<ModeLimits> {
        self.modes.get(mode).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modes_and_ignores_comments() {
        let c = Config::parse("# comment\nbalanced = 70 100\n\nperformance=90 120 # trailing\n");
        assert_eq!(c.modes.len(), 2);
        assert_eq!(
            c.for_mode("balanced"),
            Some(ModeLimits {
                pl1_w: 70.0,
                pl2_w: 100.0
            })
        );
        assert_eq!(
            c.for_mode("performance"),
            Some(ModeLimits {
                pl1_w: 90.0,
                pl2_w: 120.0
            })
        );
        assert!(c.problems.is_empty());
    }

    #[test]
    fn reports_bad_lines_instead_of_guessing() {
        let c = Config::parse("balanced = 70\nperformance = a b\nnonsense\n");
        assert!(c.modes.is_empty());
        assert_eq!(c.problems.len(), 3);
    }

    #[test]
    fn unknown_mode_is_simply_absent() {
        let c = Config::parse("balanced = 70 100");
        assert_eq!(c.for_mode("max-power"), None);
    }
}
