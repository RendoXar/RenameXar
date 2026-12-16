//! Initial pure validation only. Not a complete filesystem preflight.
pub fn validate_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() || name == "." || name == ".." {
        return Err("Empty or relative name");
    }
    if name.ends_with([' ', '.']) || name.chars().any(|c| c < ' ' || "<>:\"/\\|?*".contains(c)) {
        return Err("Invalid Windows name");
    }
    if name.encode_utf16().count() > 255 {
        return Err("Name too long");
    }
    let base = name.split('.').next().unwrap_or("").trim_end_matches(' ').to_uppercase();
    if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"].iter().any(|p| base.strip_prefix(p).is_some_and(|s| matches!(s, "1"|"2"|"3"|"4"|"5"|"6"|"7"|"8"|"9"|"¹"|"²"|"³")))
    {
        return Err("Reserved Windows name");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_names() {
        for name in ["", ".", "..", "a/b", "a\\b", "CON.txt", "com¹.jpg", "LPT9", "NUL .txt", "foo.", "foo "] {
            assert!(validate_name(name).is_err(), "{name}");
        }
        assert!(validate_name("Grüße 🌅.jpg").is_ok());
        assert!(validate_name(&"a".repeat(256)).is_err());
    }
}
