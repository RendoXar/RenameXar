//! Pure, deterministic name generation. No filesystem operations.
use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Rule {
    Replace {
        from: String,
        to: String,
    },
    Regex {
        pattern: String,
        replacement: String,
    },
    Prefix(String),
    Suffix(String),
    Insert {
        at: usize,
        text: String,
    },
    Remove {
        at: usize,
        count: usize,
    },
    RemoveText(String),
    Lower,
    Upper,
    Clean,
    Template(String),
    Number {
        start: i64,
        step: i64,
        digits: usize,
    },
    Extension(String),
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub enabled: bool,
    pub rule: Rule,
}
pub struct Context<'a> {
    pub index: usize,
    pub folder: &'a str,
    pub created: &'a str,
    pub modified: &'a str,
}
pub struct Engine(Vec<Compiled>);
const MAX_NAME_BYTES: usize = 32768;

enum Replacement {
    Literal(String),
    Capture(usize),
}

enum Compiled {
    Regex(Regex, Vec<Replacement>),
    Plain(Rule),
}

fn check_growth(current: usize, extra: usize) -> Result<(), String> {
    if current > MAX_NAME_BYTES || extra > MAX_NAME_BYTES.saturating_sub(current) {
        return Err("Generated name too long".into());
    }
    Ok(())
}

fn append(out: &mut String, text: &str) -> Result<(), String> {
    check_growth(out.len(), text.len())?;
    out.push_str(text);
    Ok(())
}

/// Same longest-reference and escape semantics as regex's interpolation.
/// Unknown capture groups are rejected instead of silently becoming empty.
fn compile_replacement(regex: &Regex, mut text: &str) -> Result<Vec<Replacement>, String> {
    let mut tokens = Vec::new();
    while let Some(i) = text.find('
impl Engine {
    pub fn new(entries: &[Entry]) -> Result<Self, String> {
        let mut compiled = Vec::new();
        for entry in entries.iter().filter(|e| e.enabled) {
            if serde_json::to_vec(&entry.rule)
                .map_err(|e| e.to_string())?
                .len()
                > 32768
            {
                return Err("Rule exceeds supported length".into());
            }
            compiled.push(match &entry.rule {
                Rule::Replace { from, .. } | Rule::RemoveText(from) if from.is_empty() => {
                    return Err("Empty search text".into());
                }
                Rule::Regex {
                    pattern,
                    replacement,
                } => {
                    let regex = Regex::new(pattern).map_err(|e| e.to_string())?;
                    let tokens = compile_replacement(&regex, replacement)?;
                    Compiled::Regex(regex, tokens)
                }
                Rule::Template(t) => {
                    let mut rest = t.as_str();
                    while let Some(i) = rest.find('<') {
                        if rest[..i].contains('>') {
                            return Err("Unexpected template delimiter".into());
                        }
                        rest = &rest[i + 1..];
                        let end = rest.find('>').ok_or("Unclosed template token")?;
                        if !matches!(
                            &rest[..end],
                            "Name"
                                | "Endung"
                                | "Extension"
                                | "Nummer"
                                | "Number"
                                | "Ordner"
                                | "Folder"
                                | "Erstellt"
                                | "Created"
                                | "Geaendert"
                                | "Geändert"
                                | "Modified"
                        ) {
                            return Err("Unknown template token".into());
                        }
                        rest = &rest[end + 1..];
                    }
                    if rest.contains('>') {
                        return Err("Unexpected template delimiter".into());
                    }
                    Compiled::Plain(entry.rule.clone())
                }
                Rule::Number { digits, .. } if !(1..=20).contains(digits) => {
                    return Err("Invalid numbering width".into())
                }
                r => Compiled::Plain(r.clone()),
            });
        }
        Ok(Self(compiled))
    }

    /// Avoid formatting dates for rules that never use the metadata.
    pub fn date_requirements(&self) -> (bool, bool) {
        let mut created = false;
        let mut modified = false;
        for rule in &self.0 {
            if let Compiled::Plain(Rule::Template(template)) = rule {
                created |= template.contains("<Erstellt>") || template.contains("<Created>");
                modified |= template.contains("<Geaendert>") || template.contains("<Geändert>") || template.contains("<Modified>");
            }
        }
        (created, modified)
    }

    /// A manual full-name override must keep the original or explicitly
    /// configured protected suffix. Do not silently rewrite the user's input.
    pub fn validate_override(&self, original: &str, target: &str) -> Result<(), String> {
        let (_, mut extension) = split_name(original);
        for rule in &self.0 {
            if let Compiled::Plain(Rule::Extension(value)) = rule {
                extension = value.strip_prefix('.').unwrap_or(value);
            }
        }
        let valid = if extension.is_empty() {
            split_name(target).1.is_empty()
        } else {
            target
                .strip_suffix(extension)
                .and_then(|s| s.strip_suffix('.'))
                .is_some_and(|stem| !stem.is_empty())
        };
        if !valid {
            return Err("Manual name must preserve the effective extension / Einzelname muss die wirksame Endung beibehalten".into());
        }
        Ok(())
    }

    pub fn apply(&self, original: &str, context: &Context<'_>) -> Result<String, String> {
        check_growth(0, original.len())?;
        let (base, extension) = split_name(original);
        let mut stem = base.to_owned();
        let mut ext = extension.to_owned();
        for rule in &self.0 {
            match rule {
                Compiled::Regex(r, replacement) => {
                    let mut output = String::new();
                    let mut previous = 0;
                    for captures in r.captures_iter(&stem) {
                        let m = captures.get(0).ok_or("Missing regex match")?;
                        append(&mut output, &stem[previous..m.start()])?;
                        for token in replacement {
                            match token {
                                Replacement::Literal(s) => append(&mut output, s)?,
                                Replacement::Capture(index) => {
                                    if let Some(value) = captures.get(*index) {
                                        append(&mut output, value.as_str())?;
                                    }
                                }
                            }
                        }
                        previous = m.end();
                    }
                    append(&mut output, &stem[previous..])?;
                    stem = output;
                }
                Compiled::Plain(rule) => match rule {
                    Rule::Replace { from, to } if !from.is_empty() => {
                        let mut output = String::new();
                        let mut previous = 0;
                        for (index, matched) in stem.match_indices(from.as_str()) {
                            append(&mut output, &stem[previous..index])?;
                            append(&mut output, to)?;
                            previous = index + matched.len();
                        }
                        append(&mut output, &stem[previous..])?;
                        stem = output;
                    }
                    Rule::RemoveText(from) if !from.is_empty() => stem = stem.replace(from, ""),
                    Rule::Prefix(s) => {
                        check_growth(stem.len(), s.len())?;
                        stem.insert_str(0, s);
                    }
                    Rule::Suffix(s) => append(&mut stem, s)?,
                    Rule::Insert { at, text } => {
                        let offset = stem.char_indices().nth(*at).map_or(stem.len(), |(i, _)| i);
                        check_growth(stem.len(), text.len())?;
                        stem.insert_str(offset, text);
                    }
                    Rule::Remove { at, count } => {
                        let mut chars: Vec<char> = stem.chars().collect();
                        let start = (*at).min(chars.len());
                        let end = start.saturating_add(*count).min(chars.len());
                        chars.drain(start..end);
                        stem = chars.into_iter().collect();
                    }
                    Rule::Lower => stem = stem.to_lowercase(),
                    Rule::Upper => stem = stem.to_uppercase(),
                    Rule::Clean => {
                        stem = stem
                            .replace('ä', "ae")
                            .replace('ö', "oe")
                            .replace('ü', "ue")
                            .replace('Ä', "Ae")
                            .replace('Ö', "Oe")
                            .replace('Ü', "Ue")
                            .replace('ß', "ss")
                            .chars()
                            .map(|c| {
                                if c.is_whitespace() || "<>:\"/\\|?*".contains(c) || c.is_control()
                                {
                                    '_'
                                } else {
                                    c
                                }
                            })
                            .collect();
                    }
                    Rule::Template(t) => {
                        // Parse tokens in the template only; never reinterpret substituted filenames.
                        let mut result = String::new();
                        let mut rest = t
                            .strip_suffix(".<Endung>")
                            .or_else(|| t.strip_suffix(".<Extension>"))
                            .unwrap_or(t);
                        while let Some(i) = rest.find('<') {
                            append(&mut result, &rest[..i])?;
                            rest = &rest[i..];
                            let end = rest.find('>').ok_or("Unclosed template token")?;
                            match &rest[1..end] {
                                "Name" => append(&mut result, base)?,
                                "Endung" | "Extension" => append(&mut result, extension)?,
                                "Nummer" | "Number" => append(
                                    &mut result,
                                    &(context.index.checked_add(1).ok_or("Index overflow")?)
                                        .to_string(),
                                )?,
                                "Ordner" | "Folder" if !context.folder.is_empty() => {
                                    append(&mut result, context.folder)?
                                }
                                "Erstellt" | "Created" if !context.created.is_empty() => {
                                    append(&mut result, context.created)?
                                }
                                "Geaendert" | "Geändert" | "Modified"
                                    if !context.modified.is_empty() =>
                                {
                                    append(&mut result, context.modified)?
                                }
                                "Ordner" | "Folder" | "Erstellt" | "Created" | "Geaendert"
                                | "Geändert" | "Modified" => {
                                    return Err("Template metadata unavailable".into())
                                }
                                _ => return Err("Unknown template token".into()),
                            }
                            rest = &rest[end + 1..];
                        }
                        append(&mut result, rest)?;
                        stem = result;
                    }
                    Rule::Number {
                        start,
                        step,
                        digits,
                    } => {
                        let index = i64::try_from(context.index).map_err(|_| "Index overflow")?;
                        let n = step
                            .checked_mul(index)
                            .and_then(|v| start.checked_add(v))
                            .ok_or("Number overflow")?;
                        append(&mut stem, &format!("_{n:0width$}", width = *digits))?;
                    }
                    Rule::Extension(e) => ext = e.strip_prefix('.').unwrap_or(e).to_owned(),
                    _ => {}
                },
            }
            if stem.len() > MAX_NAME_BYTES || ext.len() > MAX_NAME_BYTES {
                return Err("Generated name too long".into());
            }
        }
        if stem.is_empty() {
            return Err("Empty base name".into());
        }
        if ext.is_empty() {
            Ok(stem)
        } else {
            append(&mut stem, ".")?;
            append(&mut stem, &ext)?;
            Ok(stem)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn apply(rules: Vec<Rule>, name: &str) -> Result<String, String> {
        let entries = rules
            .into_iter()
            .map(|rule| Entry {
                enabled: true,
                rule,
            })
            .collect::<Vec<_>>();
        Engine::new(&entries)?.apply(
            name,
            &Context {
                index: 2,
                folder: "Berlin",
                created: "2026-01-02",
                modified: "2026-01-03",
            },
        )
    }
    #[test]
    fn chains_and_protected_extension() {
        assert_eq!(
            apply(
                vec![
                    Rule::Template("Berlin".into()),
                    Rule::Number {
                        start: 1,
                        step: 2,
                        digits: 3
                    }
                ],
                "DSC.JPG"
            )
            .unwrap(),
            "Berlin_005.JPG"
        );
        assert_eq!(apply(vec![Rule::Lower], "ÄBC.JPG").unwrap(), "äbc.JPG");
    }
    #[test]
    fn unicode_positions() {
        assert_eq!(
            apply(
                vec![
                    Rule::Remove { at: 1, count: 1 },
                    Rule::Insert {
                        at: 1,
                        text: "x".into()
                    }
                ],
                "a🌅b.txt"
            )
            .unwrap(),
            "axb.txt"
        );
    }
    #[test]
    fn invalid_regex_and_overflow_block() {
        assert!(apply(
            vec![Rule::Regex {
                pattern: "[".into(),
                replacement: "".into()
            }],
            "a.txt"
        )
        .is_err());
        assert!(apply(
            vec![Rule::Number {
                start: i64::MAX,
                step: 1,
                digits: 3
            }],
            "a.txt"
        )
        .is_err());
    }
    #[test]
    fn extension_token_preserves_suffix() {
        assert_eq!(
            apply(vec![Rule::Template("<Name>.<Endung>".into())], "a.JPG").unwrap(),
            "a.JPG"
        );
        assert_eq!(
            apply(vec![Rule::Template("<Endung>_<Name>".into())], "a.JPG").unwrap(),
            "JPG_a.JPG"
        );
        assert_eq!(
            apply(
                vec![
                    Rule::Template("<Name>.<Extension>".into()),
                    Rule::Extension("png".into())
                ],
                "a.JPG"
            )
            .unwrap(),
            "a.png"
        );
        assert!(Engine::new(&[Entry {
            enabled: true,
            rule: Rule::Template("<Unknown>".into())
        }])
        .is_err());
    }
    #[test]
    fn replacement_growth_is_bounded_before_append() {
        let prefix = Rule::Prefix("a".repeat(16000));
        let replace = Rule::Replace {
            from: "a".into(),
            to: "b".repeat(16000),
        };
        assert!(apply(vec![prefix.clone(), replace], "a.txt").is_err());
        assert!(apply(
            vec![
                prefix,
                Rule::Regex {
                    pattern: "a".into(),
                    replacement: "b".repeat(16000),
                }
            ],
            "a.txt"
        )
        .is_err());
    }

    #[test]
    fn regex_capture_references_are_validated_and_bounded() {
        let rule = |replacement: &str| Rule::Regex {
            pattern: "(?P<first>a)(b)?".into(),
            replacement: replacement.into(),
        };
        assert_eq!(
            apply(vec![rule("$1-${first}-${2}-$$")], "a.txt").unwrap(),
            "a-a--$.txt"
        );
        assert!(apply(vec![rule("$3")], "a.txt").is_err());
        assert!(apply(vec![rule("$1suffix")], "a.txt").is_err());
        assert_eq!(apply(vec![rule("$")], "a.txt").unwrap(), "$.txt");
    }

    #[test]
    fn manual_names_preserve_effective_extension() {
        let engine = Engine::new(&[]).unwrap();
        assert!(engine.validate_override("a.JPG", "b.txt").is_err());
        assert!(engine.validate_override("a.JPG", "b").is_err());
        assert!(engine.validate_override("a.JPG", "b.more.JPG").is_ok());
        assert!(engine.validate_override("a", "b.txt").is_err());
        let engine = Engine::new(&[Entry {
            enabled: true,
            rule: Rule::Extension("png".into()),
        }])
        .unwrap();
        assert!(engine.validate_override("a.JPG", "b.png").is_ok());
        assert!(engine.validate_override("a.JPG", "b.JPG").is_err());
    }

    #[test]
    fn templates_do_not_reinterpret_values() {
        assert_eq!(
            apply(
                vec![Rule::Template("<Name>_<Ordner>".into())],
                "<Nummer>.txt"
            )
            .unwrap(),
            "<Nummer>_Berlin.txt"
        );
    }
}
) {
        if i != 0 {
            tokens.push(Replacement::Literal(text[..i].to_owned()));
        }
        let rest = &text[i + 1..];
        if let Some(after) = rest.strip_prefix('
impl Engine {
    pub fn new(entries: &[Entry]) -> Result<Self, String> {
        let mut compiled = Vec::new();
        for entry in entries.iter().filter(|e| e.enabled) {
            if serde_json::to_vec(&entry.rule)
                .map_err(|e| e.to_string())?
                .len()
                > 32768
            {
                return Err("Rule exceeds supported length".into());
            }
            compiled.push(match &entry.rule {
                Rule::Replace { from, .. } | Rule::RemoveText(from) if from.is_empty() => {
                    return Err("Empty search text".into());
                }
                Rule::Regex {
                    pattern,
                    replacement,
                } => Compiled::Regex(
                    Regex::new(pattern).map_err(|e| e.to_string())?,
                    replacement.clone(),
                ),
                Rule::Template(t) => {
                    let mut rest = t.as_str();
                    while let Some(i) = rest.find('<') {
                        if rest[..i].contains('>') {
                            return Err("Unexpected template delimiter".into());
                        }
                        rest = &rest[i + 1..];
                        let end = rest.find('>').ok_or("Unclosed template token")?;
                        if !matches!(
                            &rest[..end],
                            "Name"
                                | "Endung"
                                | "Extension"
                                | "Nummer"
                                | "Number"
                                | "Ordner"
                                | "Folder"
                                | "Erstellt"
                                | "Created"
                                | "Geaendert"
                                | "Geändert"
                                | "Modified"
                        ) {
                            return Err("Unknown template token".into());
                        }
                        rest = &rest[end + 1..];
                    }
                    if rest.contains('>') {
                        return Err("Unexpected template delimiter".into());
                    }
                    Compiled::Plain(entry.rule.clone())
                }
                Rule::Number { digits, .. } if !(1..=20).contains(digits) => {
                    return Err("Invalid numbering width".into())
                }
                r => Compiled::Plain(r.clone()),
            });
        }
        Ok(Self(compiled))
    }

    pub fn apply(&self, original: &str, context: &Context<'_>) -> Result<String, String> {
        let (base, extension) = match original.rsplit_once('.') {
            Some((b, e)) if !b.is_empty() => (b, e),
            _ => (original, ""),
        };
        let mut stem = base.to_owned();
        let mut ext = extension.to_owned();
        for rule in &self.0 {
            match rule {
                Compiled::Regex(r, replacement) => {
                    let mut output = String::new();
                    let mut previous = 0;
                    for captures in r.captures_iter(&stem) {
                        let m = captures.get(0).ok_or("Missing regex match")?;
                        output.push_str(&stem[previous..m.start()]);
                        captures.expand(replacement, &mut output);
                        if output.len() > 32768 {
                            return Err("Generated name too long".into());
                        }
                        previous = m.end();
                    }
                    output.push_str(&stem[previous..]);
                    stem = output;
                }
                Compiled::Plain(rule) => match rule {
                    Rule::Replace { from, to } if !from.is_empty() => {
                        stem = stem.replace(from, to);
                    }
                    Rule::RemoveText(from) if !from.is_empty() => stem = stem.replace(from, ""),
                    Rule::Prefix(s) => stem.insert_str(0, s),
                    Rule::Suffix(s) => stem.push_str(s),
                    Rule::Insert { at, text } => {
                        let offset = stem.char_indices().nth(*at).map_or(stem.len(), |(i, _)| i);
                        stem.insert_str(offset, text);
                    }
                    Rule::Remove { at, count } => {
                        let mut chars: Vec<char> = stem.chars().collect();
                        let start = (*at).min(chars.len());
                        let end = start.saturating_add(*count).min(chars.len());
                        chars.drain(start..end);
                        stem = chars.into_iter().collect();
                    }
                    Rule::Lower => stem = stem.to_lowercase(),
                    Rule::Upper => stem = stem.to_uppercase(),
                    Rule::Clean => {
                        stem = stem
                            .replace('ä', "ae")
                            .replace('ö', "oe")
                            .replace('ü', "ue")
                            .replace('Ä', "Ae")
                            .replace('Ö', "Oe")
                            .replace('Ü', "Ue")
                            .replace('ß', "ss")
                            .chars()
                            .map(|c| {
                                if c.is_whitespace() || "<>:\"/\\|?*".contains(c) || c.is_control()
                                {
                                    '_'
                                } else {
                                    c
                                }
                            })
                            .collect();
                    }
                    Rule::Template(t) => {
                        // Parse tokens in the template only; never reinterpret substituted filenames.
                        let mut result = String::new();
                        let mut rest = t
                            .strip_suffix(".<Endung>")
                            .or_else(|| t.strip_suffix(".<Extension>"))
                            .unwrap_or(t);
                        while let Some(i) = rest.find('<') {
                            result.push_str(&rest[..i]);
                            rest = &rest[i..];
                            let end = rest.find('>').ok_or("Unclosed template token")?;
                            match &rest[1..end] {
                                "Name" => result.push_str(base),
                                "Endung" | "Extension" => result.push_str(extension),
                                "Nummer" | "Number" => result.push_str(
                                    &(context.index.checked_add(1).ok_or("Index overflow")?)
                                        .to_string(),
                                ),
                                "Ordner" | "Folder" if !context.folder.is_empty() => {
                                    result.push_str(context.folder)
                                }
                                "Erstellt" | "Created" if !context.created.is_empty() => {
                                    result.push_str(context.created)
                                }
                                "Geaendert" | "Geändert" | "Modified"
                                    if !context.modified.is_empty() =>
                                {
                                    result.push_str(context.modified)
                                }
                                "Ordner" | "Folder" | "Erstellt" | "Created" | "Geaendert"
                                | "Geändert" | "Modified" => {
                                    return Err("Template metadata unavailable".into())
                                }
                                _ => return Err("Unknown template token".into()),
                            }
                            rest = &rest[end + 1..];
                        }
                        result.push_str(rest);
                        stem = result;
                    }
                    Rule::Number {
                        start,
                        step,
                        digits,
                    } => {
                        let index = i64::try_from(context.index).map_err(|_| "Index overflow")?;
                        let n = step
                            .checked_mul(index)
                            .and_then(|v| start.checked_add(v))
                            .ok_or("Number overflow")?;
                        stem.push_str(&format!("_{n:0width$}", width = *digits));
                    }
                    Rule::Extension(e) => ext = e.strip_prefix('.').unwrap_or(e).to_owned(),
                    _ => {}
                },
            }
            if stem.len() > 32768 || ext.len() > 32768 {
                return Err("Generated name too long".into());
            }
        }
        if stem.is_empty() {
            return Err("Empty base name".into());
        }
        if ext.is_empty() {
            Ok(stem)
        } else {
            Ok(format!("{stem}.{ext}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn apply(rules: Vec<Rule>, name: &str) -> Result<String, String> {
        let entries = rules
            .into_iter()
            .map(|rule| Entry {
                enabled: true,
                rule,
            })
            .collect::<Vec<_>>();
        Engine::new(&entries)?.apply(
            name,
            &Context {
                index: 2,
                folder: "Berlin",
                created: "2026-01-02",
                modified: "2026-01-03",
            },
        )
    }
    #[test]
    fn chains_and_protected_extension() {
        assert_eq!(
            apply(
                vec![
                    Rule::Template("Berlin".into()),
                    Rule::Number {
                        start: 1,
                        step: 2,
                        digits: 3
                    }
                ],
                "DSC.JPG"
            )
            .unwrap(),
            "Berlin_005.JPG"
        );
        assert_eq!(apply(vec![Rule::Lower], "ÄBC.JPG").unwrap(), "äbc.JPG");
    }
    #[test]
    fn unicode_positions() {
        assert_eq!(
            apply(
                vec![
                    Rule::Remove { at: 1, count: 1 },
                    Rule::Insert {
                        at: 1,
                        text: "x".into()
                    }
                ],
                "a🌅b.txt"
            )
            .unwrap(),
            "axb.txt"
        );
    }
    #[test]
    fn invalid_regex_and_overflow_block() {
        assert!(apply(
            vec![Rule::Regex {
                pattern: "[".into(),
                replacement: "".into()
            }],
            "a.txt"
        )
        .is_err());
        assert!(apply(
            vec![Rule::Number {
                start: i64::MAX,
                step: 1,
                digits: 3
            }],
            "a.txt"
        )
        .is_err());
    }
    #[test]
    fn extension_token_preserves_suffix() {
        assert_eq!(
            apply(vec![Rule::Template("<Name>.<Endung>".into())], "a.JPG").unwrap(),
            "a.JPG"
        );
        assert_eq!(
            apply(vec![Rule::Template("<Endung>_<Name>".into())], "a.JPG").unwrap(),
            "JPG_a.JPG"
        );
        assert_eq!(
            apply(
                vec![
                    Rule::Template("<Name>.<Extension>".into()),
                    Rule::Extension("png".into())
                ],
                "a.JPG"
            )
            .unwrap(),
            "a.png"
        );
        assert!(Engine::new(&[Entry {
            enabled: true,
            rule: Rule::Template("<Unknown>".into())
        }])
        .is_err());
    }
    #[test]
    fn templates_do_not_reinterpret_values() {
        assert_eq!(
            apply(
                vec![Rule::Template("<Name>_<Ordner>".into())],
                "<Nummer>.txt"
            )
            .unwrap(),
            "<Nummer>_Berlin.txt"
        );
    }
}
) {
            tokens.push(Replacement::Literal("$".into()));
            text = after;
            continue;
        }
        let reference = if let Some(braced) = rest.strip_prefix('{') {
            braced.split_once('}')
        } else {
            let count = rest
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            (count > 0).then(|| rest.split_at(count))
        };
        if let Some((name, after)) = reference {
            let index = if let Ok(index) = name.parse::<usize>() {
                (index < regex.captures_len()).then_some(index)
            } else {
                regex.capture_names().position(|n| n == Some(name))
            };
            tokens.push(Replacement::Capture(
                index.ok_or_else(|| format!("Unknown regex capture group: {name}"))?,
            ));
            text = after;
        } else {
            tokens.push(Replacement::Literal("$".into()));
            text = rest;
        }
    }
    if !text.is_empty() {
        tokens.push(Replacement::Literal(text.to_owned()));
    }
    Ok(tokens)
}

fn split_name(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((base, extension)) if !base.is_empty() => (base, extension),
        _ => (name, ""),
    }
}
impl Engine {
    pub fn new(entries: &[Entry]) -> Result<Self, String> {
        let mut compiled = Vec::new();
        for entry in entries.iter().filter(|e| e.enabled) {
            if serde_json::to_vec(&entry.rule)
                .map_err(|e| e.to_string())?
                .len()
                > 32768
            {
                return Err("Rule exceeds supported length".into());
            }
            compiled.push(match &entry.rule {
                Rule::Replace { from, .. } | Rule::RemoveText(from) if from.is_empty() => {
                    return Err("Empty search text".into());
                }
                Rule::Regex {
                    pattern,
                    replacement,
                } => Compiled::Regex(
                    Regex::new(pattern).map_err(|e| e.to_string())?,
                    replacement.clone(),
                ),
                Rule::Template(t) => {
                    let mut rest = t.as_str();
                    while let Some(i) = rest.find('<') {
                        if rest[..i].contains('>') {
                            return Err("Unexpected template delimiter".into());
                        }
                        rest = &rest[i + 1..];
                        let end = rest.find('>').ok_or("Unclosed template token")?;
                        if !matches!(
                            &rest[..end],
                            "Name"
                                | "Endung"
                                | "Extension"
                                | "Nummer"
                                | "Number"
                                | "Ordner"
                                | "Folder"
                                | "Erstellt"
                                | "Created"
                                | "Geaendert"
                                | "Geändert"
                                | "Modified"
                        ) {
                            return Err("Unknown template token".into());
                        }
                        rest = &rest[end + 1..];
                    }
                    if rest.contains('>') {
                        return Err("Unexpected template delimiter".into());
                    }
                    Compiled::Plain(entry.rule.clone())
                }
                Rule::Number { digits, .. } if !(1..=20).contains(digits) => {
                    return Err("Invalid numbering width".into())
                }
                r => Compiled::Plain(r.clone()),
            });
        }
        Ok(Self(compiled))
    }

    pub fn apply(&self, original: &str, context: &Context<'_>) -> Result<String, String> {
        let (base, extension) = match original.rsplit_once('.') {
            Some((b, e)) if !b.is_empty() => (b, e),
            _ => (original, ""),
        };
        let mut stem = base.to_owned();
        let mut ext = extension.to_owned();
        for rule in &self.0 {
            match rule {
                Compiled::Regex(r, replacement) => {
                    let mut output = String::new();
                    let mut previous = 0;
                    for captures in r.captures_iter(&stem) {
                        let m = captures.get(0).ok_or("Missing regex match")?;
                        output.push_str(&stem[previous..m.start()]);
                        captures.expand(replacement, &mut output);
                        if output.len() > 32768 {
                            return Err("Generated name too long".into());
                        }
                        previous = m.end();
                    }
                    output.push_str(&stem[previous..]);
                    stem = output;
                }
                Compiled::Plain(rule) => match rule {
                    Rule::Replace { from, to } if !from.is_empty() => {
                        stem = stem.replace(from, to);
                    }
                    Rule::RemoveText(from) if !from.is_empty() => stem = stem.replace(from, ""),
                    Rule::Prefix(s) => stem.insert_str(0, s),
                    Rule::Suffix(s) => stem.push_str(s),
                    Rule::Insert { at, text } => {
                        let offset = stem.char_indices().nth(*at).map_or(stem.len(), |(i, _)| i);
                        stem.insert_str(offset, text);
                    }
                    Rule::Remove { at, count } => {
                        let mut chars: Vec<char> = stem.chars().collect();
                        let start = (*at).min(chars.len());
                        let end = start.saturating_add(*count).min(chars.len());
                        chars.drain(start..end);
                        stem = chars.into_iter().collect();
                    }
                    Rule::Lower => stem = stem.to_lowercase(),
                    Rule::Upper => stem = stem.to_uppercase(),
                    Rule::Clean => {
                        stem = stem
                            .replace('ä', "ae")
                            .replace('ö', "oe")
                            .replace('ü', "ue")
                            .replace('Ä', "Ae")
                            .replace('Ö', "Oe")
                            .replace('Ü', "Ue")
                            .replace('ß', "ss")
                            .chars()
                            .map(|c| {
                                if c.is_whitespace() || "<>:\"/\\|?*".contains(c) || c.is_control()
                                {
                                    '_'
                                } else {
                                    c
                                }
                            })
                            .collect();
                    }
                    Rule::Template(t) => {
                        // Parse tokens in the template only; never reinterpret substituted filenames.
                        let mut result = String::new();
                        let mut rest = t
                            .strip_suffix(".<Endung>")
                            .or_else(|| t.strip_suffix(".<Extension>"))
                            .unwrap_or(t);
                        while let Some(i) = rest.find('<') {
                            result.push_str(&rest[..i]);
                            rest = &rest[i..];
                            let end = rest.find('>').ok_or("Unclosed template token")?;
                            match &rest[1..end] {
                                "Name" => result.push_str(base),
                                "Endung" | "Extension" => result.push_str(extension),
                                "Nummer" | "Number" => result.push_str(
                                    &(context.index.checked_add(1).ok_or("Index overflow")?)
                                        .to_string(),
                                ),
                                "Ordner" | "Folder" if !context.folder.is_empty() => {
                                    result.push_str(context.folder)
                                }
                                "Erstellt" | "Created" if !context.created.is_empty() => {
                                    result.push_str(context.created)
                                }
                                "Geaendert" | "Geändert" | "Modified"
                                    if !context.modified.is_empty() =>
                                {
                                    result.push_str(context.modified)
                                }
                                "Ordner" | "Folder" | "Erstellt" | "Created" | "Geaendert"
                                | "Geändert" | "Modified" => {
                                    return Err("Template metadata unavailable".into())
                                }
                                _ => return Err("Unknown template token".into()),
                            }
                            rest = &rest[end + 1..];
                        }
                        result.push_str(rest);
                        stem = result;
                    }
                    Rule::Number {
                        start,
                        step,
                        digits,
                    } => {
                        let index = i64::try_from(context.index).map_err(|_| "Index overflow")?;
                        let n = step
                            .checked_mul(index)
                            .and_then(|v| start.checked_add(v))
                            .ok_or("Number overflow")?;
                        stem.push_str(&format!("_{n:0width$}", width = *digits));
                    }
                    Rule::Extension(e) => ext = e.strip_prefix('.').unwrap_or(e).to_owned(),
                    _ => {}
                },
            }
            if stem.len() > 32768 || ext.len() > 32768 {
                return Err("Generated name too long".into());
            }
        }
        if stem.is_empty() {
            return Err("Empty base name".into());
        }
        if ext.is_empty() {
            Ok(stem)
        } else {
            Ok(format!("{stem}.{ext}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn apply(rules: Vec<Rule>, name: &str) -> Result<String, String> {
        let entries = rules
            .into_iter()
            .map(|rule| Entry {
                enabled: true,
                rule,
            })
            .collect::<Vec<_>>();
        Engine::new(&entries)?.apply(
            name,
            &Context {
                index: 2,
                folder: "Berlin",
                created: "2026-01-02",
                modified: "2026-01-03",
            },
        )
    }
    #[test]
    fn chains_and_protected_extension() {
        assert_eq!(
            apply(
                vec![
                    Rule::Template("Berlin".into()),
                    Rule::Number {
                        start: 1,
                        step: 2,
                        digits: 3
                    }
                ],
                "DSC.JPG"
            )
            .unwrap(),
            "Berlin_005.JPG"
        );
        assert_eq!(apply(vec![Rule::Lower], "ÄBC.JPG").unwrap(), "äbc.JPG");
    }
    #[test]
    fn unicode_positions() {
        assert_eq!(
            apply(
                vec![
                    Rule::Remove { at: 1, count: 1 },
                    Rule::Insert {
                        at: 1,
                        text: "x".into()
                    }
                ],
                "a🌅b.txt"
            )
            .unwrap(),
            "axb.txt"
        );
    }
    #[test]
    fn invalid_regex_and_overflow_block() {
        assert!(apply(
            vec![Rule::Regex {
                pattern: "[".into(),
                replacement: "".into()
            }],
            "a.txt"
        )
        .is_err());
        assert!(apply(
            vec![Rule::Number {
                start: i64::MAX,
                step: 1,
                digits: 3
            }],
            "a.txt"
        )
        .is_err());
    }
    #[test]
    fn extension_token_preserves_suffix() {
        assert_eq!(
            apply(vec![Rule::Template("<Name>.<Endung>".into())], "a.JPG").unwrap(),
            "a.JPG"
        );
        assert_eq!(
            apply(vec![Rule::Template("<Endung>_<Name>".into())], "a.JPG").unwrap(),
            "JPG_a.JPG"
        );
        assert_eq!(
            apply(
                vec![
                    Rule::Template("<Name>.<Extension>".into()),
                    Rule::Extension("png".into())
                ],
                "a.JPG"
            )
            .unwrap(),
            "a.png"
        );
        assert!(Engine::new(&[Entry {
            enabled: true,
            rule: Rule::Template("<Unknown>".into())
        }])
        .is_err());
    }
    #[test]
    fn templates_do_not_reinterpret_values() {
        assert_eq!(
            apply(
                vec![Rule::Template("<Name>_<Ordner>".into())],
                "<Nummer>.txt"
            )
            .unwrap(),
            "<Nummer>_Berlin.txt"
        );
    }
}
