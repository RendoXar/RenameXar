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
    let base = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_uppercase();
    if matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|p| {
        base.strip_prefix(p).is_some_and(|s| {
            matches!(
                s,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    }) {
        return Err("Reserved Windows name");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_names() {
        for name in [
            "",
            ".",
            "..",
            "a/b",
            "a\\b",
            "CON.txt",
            "com¹.jpg",
            "LPT9",
            "NUL .txt",
            "foo.",
            "foo ",
        ] {
            assert!(validate_name(name).is_err(), "{name}");
        }
        assert!(validate_name("Grüße 🌅.jpg").is_ok());
        assert!(validate_name(&"a".repeat(256)).is_err());
    }
}

/// Pure directory-local scheduling model. The caller must supply a complete,
/// fresh directory snapshot and an equivalence key for the namespace.
/// No filesystem operation is performed here. Native identity checks,
/// namespace equivalence, durable journaling and no-replace execution
/// remain mandatory before this plan may be used for real files.
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub source: String,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub source: String,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    AmbiguousSnapshot(String),
    MissingSource(String),
    DuplicateSource(String),
    InvalidTarget(String, &'static str),
    DuplicateTarget(String),
    OccupiedTarget(String),
    TemporaryNameExhausted,
    InconsistentState,
}

/// Schedule only actual changes. Each step moves into a free name in the
/// supplied model. Cycles (including case-only changes in a case-insensitive
/// namespace) are broken by a reserved intermediate name.
/// The supplied key function must be consistent across the snapshot, source,
/// target and temporary names; it is not itself a native filesystem check.
pub fn schedule_directory(
    snapshot: &[String],
    changes: &[Change],
    key: impl Fn(&str) -> String,
) -> Result<Vec<Step>, PlanError> {
    let mut occupied = HashMap::new();
    for name in snapshot {
        if occupied.insert(key(name), name.clone()).is_some() {
            return Err(PlanError::AmbiguousSnapshot(name.clone()));
        }
    }

    let mut selected = HashSet::new();
    let mut moving = HashSet::new();
    let mut targets = HashMap::new();
    let mut work = Vec::new();

    for change in changes {
        let source_key = key(&change.source);
        if occupied.get(&source_key) != Some(&change.source) {
            return Err(PlanError::MissingSource(change.source.clone()));
        }
        if !selected.insert(source_key.clone()) {
            return Err(PlanError::DuplicateSource(change.source.clone()));
        }
        if change.source == change.target {
            continue;
        }
        validate_name(&change.target)
            .map_err(|why| PlanError::InvalidTarget(change.target.clone(), why))?;
        let target_key = key(&change.target);
        if targets.insert(target_key, work.len()).is_some() {
            return Err(PlanError::DuplicateTarget(change.target.clone()));
        }
        moving.insert(source_key);
        work.push(change.clone());
    }

    for change in &work {
        let k = key(&change.target);
        if occupied.contains_key(&k) && !moving.contains(&k) {
            return Err(PlanError::OccupiedTarget(change.target.clone()));
        }
    }

    // Never use an existing source or a final target as an intermediate.
    let mut reserved: HashSet<String> = occupied.keys().cloned().collect();
    reserved.extend(targets.keys().cloned());
    let mut pending: BTreeSet<usize> = (0..work.len()).collect();
    let mut ready = VecDeque::new();
    for (i, change) in work.iter().enumerate() {
        if !occupied.contains_key(&key(&change.target)) {
            ready.push_back(i);
        }
    }

    let mut steps = Vec::new();
    let mut next_temp = 0u64;
    while let Some(&first) = pending.first() {
        if let Some(i) = ready.pop_front() {
            if !pending.contains(&i) {
                continue;
            }
            let change = &work[i];
            let from = key(&change.source);
            let to = key(&change.target);
            if occupied.contains_key(&to) || occupied.get(&from) != Some(&change.source) {
                return Err(PlanError::InconsistentState);
            }
            occupied.remove(&from);
            occupied.insert(to, change.target.clone());
            steps.push(Step {
                source: change.source.clone(),
                target: change.target.clone(),
            });
            pending.remove(&i);
            if let Some(&dependent) = targets.get(&from) {
                if pending.contains(&dependent) {
                    ready.push_back(dependent);
                }
            }
        } else {
            // Every remaining target is occupied by a remaining source.
            // One free intermediate breaks a cycle, including a self-cycle.
            let change = &mut work[first];
            let from = key(&change.source);
            if occupied.get(&from) != Some(&change.source) {
                return Err(PlanError::InconsistentState);
            }
            let temporary = loop {
                next_temp = next_temp
                    .checked_add(1)
                    .ok_or(PlanError::TemporaryNameExhausted)?;
                let candidate = format!(".renamexar-{next_temp:016x}.tmp");
                let k = key(&candidate);
                if reserved.insert(k.clone()) {
                    break (candidate, k);
                }
                // A namespace adapter must not map all candidates to one key.
                if next_temp > 1_000_000 {
                    return Err(PlanError::TemporaryNameExhausted);
                }
            };
            occupied.remove(&from);
            occupied.insert(temporary.1, temporary.0.clone());
            steps.push(Step {
                source: change.source.clone(),
                target: temporary.0.clone(),
            });
            change.source = temporary.0;
            if let Some(&dependent) = targets.get(&from) {
                if pending.contains(&dependent) {
                    ready.push_back(dependent);
                }
            } else {
                return Err(PlanError::InconsistentState);
            }
        }
    }
    Ok(steps)
}

#[cfg(test)]
mod scheduling_tests {
    use super::*;

    fn change(source: &str, target: &str) -> Change {
        Change {
            source: source.into(),
            target: target.into(),
        }
    }

    fn plan(names: &[&str], changes: &[Change]) -> Result<Vec<Step>, PlanError> {
        let snapshot = names
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>();
        schedule_directory(&snapshot, changes, str::to_ascii_lowercase)
    }

    /// Check the intermediate model as well as the final identity mapping.
    fn verify(names: &[&str], changes: &[Change], steps: &[Step]) {
        let mut state: HashMap<String, (String, String)> = names
            .iter()
            .map(|name| (name.to_ascii_lowercase(), ((*name).into(), (*name).into())))
            .collect();
        for step in steps {
            let from = step.source.to_ascii_lowercase();
            let to = step.target.to_ascii_lowercase();
            let (identity, actual) = state.remove(&from).expect("source exists");
            assert_eq!(actual, step.source);
            assert!(!state.contains_key(&to), "would overwrite");
            state.insert(to, (identity, step.target.clone()));
        }
        for original in names {
            let expected = changes
                .iter()
                .find(|c| c.source.as_str() == *original)
                .map_or(*original, |c| c.target.as_str());
            let actual = state
                .get(&expected.to_ascii_lowercase())
                .expect("final name");
            assert_eq!(actual.0.as_str(), *original);
            assert_eq!(actual.1.as_str(), expected);
        }
        assert_eq!(state.len(), names.len());
    }

    #[test]
    fn chains_do_not_need_temporary_names() {
        let names = ["a.txt", "b.txt", "unrelated.txt"];
        let changes = [change("a.txt", "b.txt"), change("b.txt", "c.txt")];
        let steps = plan(&names, &changes).unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].source, "b.txt");
        verify(&names, &changes, &steps);
    }

    #[test]
    fn swaps_cycles_and_case_only_changes() {
        let names = [
            "a",
            "b",
            "c",
            "Photo.JPG",
            ".renamexar-0000000000000001.tmp",
        ];
        let changes = [
            change("a", "b"),
            change("b", "c"),
            change("c", "a"),
            change("Photo.JPG", "photo.JPG"),
        ];
        let steps = plan(&names, &changes).unwrap();
        assert_eq!(steps.len(), 6);
        verify(&names, &changes, &steps);
    }

    #[test]
    fn external_names_and_unselected_sources_are_protected() {
        assert!(matches!(
            plan(&["a", "External"], &[change("a", "external")]),
            Err(PlanError::OccupiedTarget(_))
        ));
        assert!(matches!(
            plan(&["a", "b"], &[change("a", "b"), change("b", "b")]),
            Err(PlanError::OccupiedTarget(_))
        ));
    }

    #[test]
    fn invalid_or_duplicate_targets_and_stale_sources_block() {
        assert!(matches!(
            plan(&["a", "b"], &[change("a", "X"), change("b", "x")]),
            Err(PlanError::DuplicateTarget(_))
        ));
        assert!(matches!(
            plan(&["a"], &[change("a", "NUL.txt")]),
            Err(PlanError::InvalidTarget(_, _))
        ));
        assert!(matches!(
            plan(&["A"], &[change("a", "b")]),
            Err(PlanError::MissingSource(_))
        ));
    }
}
