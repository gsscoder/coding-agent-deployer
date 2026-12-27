use crate::state::{Asset, Kind};

/// Spec "Pattern": matches the whole name; `*` = any characters, including none, `?` = exactly
/// one character; the pattern is lowercased first
pub fn matches_pattern(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.to_lowercase().chars().collect();
    let name: Vec<char> = name.chars().collect();
    glob(&pattern, &name)
}

/// Spec "Pattern" of `deploy`: `[<kind>:][<folder>/...]<name>`, case-insensitive; all text before
/// the first `:` is the kind, an unknown kind matches nothing. The folders match the end of the
/// parent path of the asset: a `**` folder matches zero or more folders, a last segment `**`
/// matches every asset at any depth; an empty segment matches nothing
pub fn matches_asset(pattern: &str, asset: &Asset) -> bool {
    let pattern = match pattern.split_once(':') {
        Some((prefix, rest)) => {
            if !<Kind as clap::ValueEnum>::from_str(prefix, true)
                .is_ok_and(|kind| kind == asset.kind)
            {
                return false;
            }
            rest
        }
        None => pattern,
    };
    // the last part of the path is the skill root or the agent file: the asset name replaces it
    let path = asset.path.to_lowercase();
    let mut parts: Vec<&str> = path.split('/').collect();
    parts.pop();
    // valid names are lowercase; an invalid name keeps the case of the source
    let name = asset.name.to_lowercase();
    parts.push(&name);
    // the leading `**` anchors the pattern at the end of the path
    let mut segments: Vec<&str> = std::iter::once("**").chain(pattern.split('/')).collect();
    // a last `**` stands for folders, so a name must follow
    if segments.ends_with(&["**"]) {
        segments.push("*");
    }
    matches_segments(&segments, &parts)
}

/// `**` matches zero or more parts, each other segment one part
fn matches_segments(segments: &[&str], parts: &[&str]) -> bool {
    match segments.split_first() {
        None => parts.is_empty(),
        Some((&"**", rest)) => (0..=parts.len()).any(|skip| matches_segments(rest, &parts[skip..])),
        Some((segment, rest)) => parts.split_first().is_some_and(|(part, tail)| {
            matches_pattern(segment, part) && matches_segments(rest, tail)
        }),
    }
}

// ponytail: backtracking is exponential in the count of `*`; fine for names of at most 64
// characters and hand-typed patterns; switch to a two-pointer wildcard match if it ever matters
fn glob(pattern: &[char], name: &[char]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some(('*', rest)) => (0..=name.len()).any(|skip| glob(rest, &name[skip..])),
        Some(('?', rest)) => name.split_first().is_some_and(|(_, tail)| glob(rest, tail)),
        Some((c, rest)) => name
            .split_first()
            .is_some_and(|(first, tail)| first == c && glob(rest, tail)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pattern_matches_the_whole_name() {
        for (pattern, name, expected) in [
            ("*", "", true),
            ("task*", "task", true),
            ("task*", "task-builder", true),
            ("*-builder", "task-builder", true),
            ("t?sk", "task", true),
            ("t?sk", "tsk", false),
            ("t?sk", "taask", false),
            ("TASK-*", "task-builder", true),
            ("task", "task-builder", false),
            ("builder", "task-builder", false),
            ("ask", "task", false),
        ] {
            assert_eq!(matches_pattern(pattern, name), expected, "{pattern} {name}");
        }
    }

    fn asset(kind: Kind, name: &str, path: &str) -> Asset {
        Asset {
            kind,
            name: name.to_owned(),
            path: path.to_owned(),
            tags: Vec::new(),
            fields: Vec::new(),
            invalid: None,
        }
    }

    #[test]
    fn pattern_with_a_kind_matches_only_that_kind() {
        for (pattern, kind, name, expected) in [
            ("agent:*", Kind::Agent, "review", true),
            ("agent:*", Kind::Skill, "review", false),
            ("SKILL:re*", Kind::Skill, "review", true),
            ("review", Kind::Agent, "review", true),
            ("review", Kind::Skill, "review", true),
            ("agents:*", Kind::Agent, "review", false),
            ("agent:task-*", Kind::Agent, "task-builder", true),
        ] {
            assert_eq!(
                matches_asset(pattern, &asset(kind, name, name)),
                expected,
                "{pattern} {kind} {name}"
            );
        }
    }

    #[test]
    fn pattern_with_folders_matches_the_end_of_the_parent_path() {
        let direct = asset(Kind::Agent, "x", "agents/implement/x.md");
        let nested = asset(Kind::Agent, "y", "agents/implement/specialists/y.md");
        let skill = asset(Kind::Skill, "s", "skills/implement/s");
        let root = asset(Kind::Skill, "r", "");
        let top = asset(Kind::Skill, "t", "t");
        let capitals = asset(Kind::Agent, "Big", "Agents/Implement/big.md");
        for (pattern, asset, expected) in [
            ("implement/*", &direct, true),
            ("implement/*", &nested, false),
            ("implement/**", &direct, true),
            ("implement/**", &nested, true),
            ("specialists/*", &direct, false),
            ("specialists/*", &nested, true),
            ("implement/x", &direct, true),
            ("implement/y", &direct, false),
            ("agents/**/y", &nested, true),
            ("agents/**/x", &direct, true),
            ("agents/**", &nested, true),
            ("**/*", &root, true),
            ("**", &root, true),
            ("agents/implement/*", &direct, true),
            ("skills/implement/*", &skill, true),
            ("skills/implement/*", &direct, false),
            ("imp*/?", &direct, true),
            ("agents/*", &nested, false),
            ("plement/*", &direct, false),
            ("IMPLEMENT/X", &direct, true),
            ("implement/big", &capitals, true),
            ("skills/*", &root, false),
            ("skills/*", &top, false),
            ("implement/", &direct, false),
            ("/x", &direct, false),
            ("/*", &root, false),
            ("agents//x", &direct, false),
            ("implement//**", &direct, false),
            ("implement/**/", &direct, false),
            ("implement/**/x", &direct, true),
            ("**", &nested, true),
            ("**/**", &direct, true),
            ("implement/**/**", &direct, true),
            ("agents/implement/specialists/y/*", &nested, false),
            ("root/agents/implement/*", &direct, false),
            ("agents/implement/x/extra", &direct, false),
            ("agent:implement/*", &direct, true),
            ("skill:implement/*", &direct, false),
            ("skill:implement/*", &skill, true),
        ] {
            assert_eq!(
                matches_asset(pattern, asset),
                expected,
                "{pattern} {}",
                asset.path
            );
        }
    }
}
