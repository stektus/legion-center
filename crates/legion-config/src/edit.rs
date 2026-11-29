//! Changing the configuration without losing what a person wrote in it.
//!
//! The file is meant to be read and edited by hand, and its comments explain
//! the numbers. So edits replace only the line they concern, and append when
//! there is none — the rest of the text, comments included, is left alone.

/// Key of a configuration line: what stands before `=`, if the line is not a
/// comment or blank.
fn key_of(line: &str) -> Option<&str> {
    let code = line.split('#').next().unwrap_or("").trim();
    if code.is_empty() {
        return None;
    }
    code.split_once('=').map(|(k, _)| k.trim())
}

/// Sets `key = value`, replacing the first active line with that key and
/// dropping any later duplicates, or appending if the key is absent.
pub fn set(text: &str, key: &str, value: &str) -> String {
    let mut out = Vec::new();
    let mut done = false;
    for line in text.lines() {
        if key_of(line) == Some(key) {
            if !done {
                out.push(format!("{key:<11} = {value}"));
                done = true;
            }
            continue;
        }
        out.push(line.to_string());
    }
    if !done {
        if out.last().is_some_and(|l| !l.trim().is_empty()) {
            out.push(String::new());
        }
        out.push(format!("{key:<11} = {value}"));
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

/// Removes every active line with `key`, keeping comments.
pub fn remove(text: &str, key: &str) -> String {
    let mut s: String = text
        .lines()
        .filter(|l| key_of(l) != Some(key))
        .collect::<Vec<_>>()
        .join("\n");
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# limits per mode\nbalanced    = 70 100\n# the busy one\nperformance = 90 120\n# curve = 50:1700 85:5300\nfan = auto\n";

    #[test]
    fn replaces_in_place_and_keeps_comments() {
        let out = set(SAMPLE, "performance", "90 100");
        assert!(out.contains("# the busy one\nperformance = 90 100\n"));
        assert!(out.contains("# limits per mode"));
        assert!(
            out.contains("# curve = 50:1700 85:5300"),
            "commented line is not a key"
        );
        assert_eq!(out.matches("performance").count(), 1);
    }

    #[test]
    fn appends_a_missing_key() {
        let out = set(SAMPLE, "curve", "50:1700 85:5300");
        assert!(out.trim_end().ends_with("curve       = 50:1700 85:5300"));
        assert!(out.contains("# curve = 50:1700 85:5300"));
    }

    #[test]
    fn drops_duplicates_of_the_key() {
        let out = set("fan = auto\nfan = max\n", "fan", "curve");
        assert_eq!(out, "fan         = curve\n");
    }

    #[test]
    fn edited_text_still_parses_to_the_new_values() {
        let out = set(&set(SAMPLE, "performance", "80 95"), "fan", "max");
        let cfg = crate::Config::parse(&out);
        assert!(cfg.problems.is_empty());
        assert_eq!(
            cfg.for_mode("performance").map(|l| (l.pl1_w, l.pl2_w)),
            Some((80.0, 95.0))
        );
        assert_eq!(cfg.fan, crate::FanMode::Max);
    }

    #[test]
    fn remove_keeps_comments() {
        let out = remove(SAMPLE, "fan");
        assert!(!out.contains("fan = auto"));
        assert!(out.contains("# curve"));
    }
}
