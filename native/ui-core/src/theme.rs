//! Theme pure logic ported from `js/theme.js` (cookie
//! `theme_preference`, Auto -> prefers-color-scheme resolution,
//! Auto/Light/Dark cycle, theme-color meta values). DOM/cookie I/O
//! stays platform-side until the island wiring lands; these functions
//! are the decision core. Contract (invariant 3): resolved theme is
//! always "dark" or "light", never "auto".

pub const THEME_CYCLE: [&str; 3] = ["auto", "light", "dark"];

/// getCookie equivalent: regex `(^| )name=([^;]+)` over document.cookie.
pub fn cookie_value(cookie: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=");
    let bytes = cookie.as_bytes();
    let nb = needle.as_bytes();
    let mut i = 0;
    while i + nb.len() <= bytes.len() {
        let at_start = i == 0;
        let after_space = i > 0 && bytes[i - 1] == b' ';
        if (at_start || after_space) && &bytes[i..i + nb.len()] == nb {
            let rest = &cookie[i + nb.len()..];
            let end = rest.find(';').unwrap_or(rest.len());
            let val = &rest[..end];
            if !val.is_empty() {
                return Some(val.to_string());
            }
            return None;
        }
        i += 1;
    }
    None
}

/// Saved preference: missing/empty cookie -> "auto" (getSavedTheme).
pub fn saved_pref(cookie: &str) -> &str {
    match cookie_value(cookie, "theme_preference") {
        Some(v) if THEME_CYCLE.contains(&v.as_str()) => {
            // Leak-free restore of the static literal.
            match v.as_str() {
                "light" => "light",
                "dark" => "dark",
                _ => "auto",
            }
        }
        Some(_) => "auto", // toggle normalizes unknown values to auto
        None => "auto",
    }
}

pub fn normalize_pref(pref: &str) -> &'static str {
    match pref {
        "light" => "light",
        "dark" => "dark",
        _ => "auto",
    }
}

/// applyTheme resolution: auto follows the system preference.
pub fn resolve(pref: &str, system_dark: bool) -> &'static str {
    match normalize_pref(pref) {
        "dark" => "dark",
        "light" => "light",
        _ => {
            if system_dark {
                "dark"
            } else {
                "light"
            }
        }
    }
}

/// Toggle cycle: Auto -> Light -> Dark -> Auto (unknown -> auto via
/// indexOf(-1)+1 = 0 in JS).
pub fn cycle_next(current_attr: &str) -> &'static str {
    match current_attr {
        "auto" => "light",
        "light" => "dark",
        _ => "auto",
    }
}

pub fn meta_label(pref: &str) -> &'static str {
    match normalize_pref(pref) {
        "light" => "Light",
        "dark" => "Dark",
        _ => "Auto",
    }
}

pub fn meta_title(pref: &str) -> &'static str {
    match normalize_pref(pref) {
        "light" => "Light theme — click to cycle Auto / Light / Dark",
        "dark" => "Dark theme — click to cycle Auto / Light / Dark",
        _ => "Auto theme — click to cycle Auto / Light / Dark",
    }
}

/// theme-color meta content for a resolved data-theme attribute
/// (falls back to system when the attribute is neither dark nor light).
pub fn meta_color(attr: &str, system_dark: bool) -> &'static str {
    match attr {
        "dark" => "#121212",
        "light" => "#f6f5f4",
        _ => {
            if system_dark {
                "#121212"
            } else {
                "#f6f5f4"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_parse() {
        assert_eq!(cookie_value("theme_preference=dark; other=1", "theme_preference").unwrap(), "dark");
        assert_eq!(cookie_value("other=1; theme_preference=light", "theme_preference").unwrap(), "light");
        assert_eq!(cookie_value("x=1", "theme_preference"), None);
        assert_eq!(cookie_value("theme_preference=", "theme_preference"), None);
        assert_eq!(cookie_value("nottheme_preference=dark", "theme_preference"), None);
    }

    #[test]
    fn resolve_and_cycle() {
        assert_eq!(resolve("auto", true), "dark");
        assert_eq!(resolve("auto", false), "light");
        assert_eq!(resolve("dark", false), "dark");
        assert_eq!(resolve("light", true), "light");
        assert_eq!(resolve("bogus", true), "dark");
        assert_eq!(cycle_next("auto"), "light");
        assert_eq!(cycle_next("light"), "dark");
        assert_eq!(cycle_next("dark"), "auto");
        assert_eq!(cycle_next("bogus"), "auto");
        assert_eq!(saved_pref("theme_preference=dark"), "dark");
        assert_eq!(saved_pref(""), "auto");
        assert_eq!(meta_color("dark", false), "#121212");
        assert_eq!(meta_color("other", true), "#121212");
        assert_eq!(meta_color("other", false), "#f6f5f4");
    }
}
