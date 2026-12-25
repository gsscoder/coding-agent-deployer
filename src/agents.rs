/// One supported coding agent; locations are relative to the target root
pub struct Profile {
    pub id: &'static str,
    /// Coding agent folder, e.g. `.claude`
    pub folder: &'static str,
    /// Agent directory inside `folder`; `None` = coding agent without agents
    pub agent_dir: Option<&'static str>,
    /// Skill directory inside `folder`
    pub skill_dir: &'static str,
    agent_check: fn(&str) -> Result<String, String>,
    pub reload_hint: &'static str,
}

pub static PROFILES: &[Profile] = &[
    Profile {
        id: "claude-code",
        folder: ".claude",
        agent_dir: Some("agents"),
        skill_dir: "skills",
        agent_check: check_markdown_agent,
        reload_hint: "Run /reload-plugins or restart Claude Code to load the changes",
    },
    Profile {
        id: "grok-build",
        folder: ".grok",
        agent_dir: Some("agents"),
        skill_dir: "skills",
        agent_check: check_markdown_agent,
        reload_hint: "Restart Grok Build to load the changes",
    },
];

impl Profile {
    /// Returns the agent name, or the reason why this coding agent rejects the file
    pub fn check_agent(&self, text: &str) -> Result<String, String> {
        match self.agent_dir {
            Some(_) => (self.agent_check)(text),
            None => Err(format!("no agents in {}", self.id)),
        }
    }
}

const NAME_PATTERN: &str = "^[a-z0-9]+(-[a-z0-9]+)*$";
const MAX_NAME_CHARS: usize = 64;

/// Matches `^[a-z0-9]+(-[a-z0-9]+)*$`; also the alias pattern
pub fn matches_name_pattern(text: &str) -> bool {
    text.split('-').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

/// Checks an asset name: name pattern, length limit, and Windows reserved names (all platforms)
pub fn check_name(name: &str) -> Result<(), String> {
    if !matches_name_pattern(name) {
        return Err(format!("name `{name}` does not match {NAME_PATTERN}"));
    }
    if name.len() > MAX_NAME_CHARS {
        return Err(format!(
            "name `{name}` is longer than {MAX_NAME_CHARS} characters"
        ));
    }
    if is_windows_reserved(name) {
        return Err(format!("name {name} is a Windows reserved name"));
    }
    Ok(())
}

/// `CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`, `LPT1`-`LPT9`, with or without an extension, any case
pub fn is_windows_reserved(component: &str) -> bool {
    let stem = component
        .split_once('.')
        .map_or(component, |(stem, _)| stem)
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|digit| matches!(digit.as_bytes(), [b'1'..=b'9']))
}

pub struct Field<'a> {
    key: &'a str,
    /// Inline value: trimmed, one level of matching quotes removed; empty for a block value
    pub value: &'a str,
    /// Inline value, block value, or indented continuation lines contain a non-space character
    pub has_content: bool,
}

impl<'a> Field<'a> {
    fn new(key: &'a str, raw: &'a str) -> Self {
        let is_block = matches!(raw, "|" | "|-" | "|+" | ">" | ">-" | ">+");
        let value = if is_block { "" } else { unquote(raw) };
        Field {
            key,
            value,
            has_content: !value.trim().is_empty(),
        }
    }
}

/// Top-level keys of a frontmatter block
// ponytail: not a YAML parser (spec ceiling); use a YAML crate if a coding agent rejects files that pass
pub struct Frontmatter<'a>(Vec<Field<'a>>);

impl<'a> Frontmatter<'a> {
    /// `None` when the text does not start with a `---` line or has no closing `---` line
    pub fn parse(text: &'a str) -> Option<Self> {
        // a UTF-8 byte order mark is not part of the first line
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut lines = text
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line));
        if lines.next()? != "---" {
            return None;
        }
        let mut fields: Vec<Field> = Vec::new();
        for line in lines {
            if line == "---" {
                return Some(Self(fields));
            }
            if let Some((key, rest)) = top_level_key(line) {
                fields.push(Field::new(key, rest.trim()));
            } else if line.starts_with([' ', '\t'])
                && !line.trim().is_empty()
                && let Some(field) = fields.last_mut()
            {
                field.has_content = true;
            }
        }
        None
    }

    /// First field with this key
    pub fn get(&self, key: &str) -> Option<&Field<'a>> {
        self.0.iter().find(|field| field.key == key)
    }
}

/// Splits a line matching `^[A-Za-z_][A-Za-z0-9_-]*:` into key and the text after `:`
fn top_level_key(line: &str) -> Option<(&str, &str)> {
    let (key, rest) = line.split_once(':')?;
    let mut chars = key.chars();
    let first = chars.next()?;
    let is_key = (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    is_key.then_some((key, rest))
}

fn unquote(value: &str) -> &str {
    ['"', '\'']
        .into_iter()
        .find_map(|quote| value.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(value)
}

/// Agent format that Claude Code and Grok Build share: frontmatter with `name` and `description`
fn check_markdown_agent(text: &str) -> Result<String, String> {
    let frontmatter = Frontmatter::parse(text).ok_or("no frontmatter")?;
    let name = frontmatter.get("name").ok_or("no name")?.value;
    check_name(name)?;
    if !frontmatter
        .get("description")
        .is_some_and(|field| field.has_content)
    {
        return Err("no description".to_string());
    }
    Ok(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_needs_a_closed_block_at_the_start() {
        for text in [
            "",
            "name: foo\n",
            "\n---\nname: foo\n---\n",
            "---\nname: foo\n",
        ] {
            assert!(Frontmatter::parse(text).is_none(), "{text:?}");
        }
    }

    #[test]
    fn frontmatter_fields() {
        let cases = [
            ("---\nname: foo\n---\n", "name", Some(("foo", true))),
            // a byte order mark before the first line
            ("\u{feff}---\nname: foo\n---\n", "name", Some(("foo", true))),
            ("---\nname: \"foo\"\n---\n", "name", Some(("foo", true))),
            ("---\nname: 'foo'\n---\n", "name", Some(("foo", true))),
            ("---\nname: \"foo'\n---\n", "name", Some(("\"foo'", true))),
            ("---\nname: \"\"\n---\n", "name", Some(("", false))),
            ("---\nname:\n---\n", "name", Some(("", false))),
            ("---\nname:   \n---\n", "name", Some(("", false))),
            ("---\nd: |\n  text\n---\n", "d", Some(("", true))),
            ("---\nd: >-\n  text\n---\n", "d", Some(("", true))),
            ("---\nd: >-\n\n---\n", "d", Some(("", false))),
            ("---\nd:\n  more\n---\n", "d", Some(("", true))),
            ("---\nd:\nother: x\n  more\n---\n", "d", Some(("", false))),
            ("---\nmeta:\n  name: foo\n---\n", "name", None),
            ("---\n# name: foo\n---\n", "name", None),
            (
                "---\r\nname: foo\r\nd: |\r\n  x\r\n---\r\n",
                "name",
                Some(("foo", true)),
            ),
            (
                "---\r\nname: foo\r\nd: |\r\n  x\r\n---\r\n",
                "d",
                Some(("", true)),
            ),
            ("---\n---\nname: foo\n", "name", None),
            // the first of two equal keys wins
            (
                "---\nname: foo\nname: bar\n---\n",
                "name",
                Some(("foo", true)),
            ),
            ("---\nname:\nname: bar\n---\n", "name", Some(("", false))),
        ];
        for (text, key, expected) in cases {
            let frontmatter = Frontmatter::parse(text).expect("frontmatter");
            let actual = frontmatter
                .get(key)
                .map(|field| (field.value, field.has_content));
            assert_eq!(actual, expected, "{text:?}");
        }
    }

    #[test]
    fn check_name_accepts_only_short_kebab_case_names() {
        let max = "a".repeat(64);
        let over = "a".repeat(65);
        let cases = [
            ("a", true),
            ("a1-b2-c3", true),
            (max.as_str(), true),
            (over.as_str(), false),
            ("", false),
            ("-a", false),
            ("a-", false),
            ("a--b", false),
            ("A", false),
            ("a_b", false),
            ("a.b", false),
        ];
        for (name, valid) in cases {
            assert_eq!(check_name(name).is_ok(), valid, "{name:?}");
        }
    }

    #[test]
    fn claude_code_agent_check_gives_the_name_or_the_reason() {
        let long = format!("---\nname: {}\ndescription: d\n---\n", "a".repeat(65));
        let cases = [
            (
                "---\nname: foo-bar\ndescription: d\n---\nbody\n",
                Ok("foo-bar"),
            ),
            (
                "---\r\nname: 'foo'\r\ndescription: >-\r\n  d\r\n---\r\n",
                Ok("foo"),
            ),
            ("body\n", Err("no frontmatter".to_string())),
            (
                "---\nname: foo\ndescription: d\n",
                Err("no frontmatter".to_string()),
            ),
            ("---\ndescription: d\n---\n", Err("no name".to_string())),
            (
                "---\nname: Foo\ndescription: d\n---\n",
                Err(format!("name `Foo` does not match {NAME_PATTERN}")),
            ),
            (
                long.as_str(),
                Err(format!(
                    "name `{}` is longer than 64 characters",
                    "a".repeat(65)
                )),
            ),
            // spec ceiling: a block name counts as empty
            (
                "---\nname: |\n  foo\ndescription: d\n---\n",
                Err(format!("name `` does not match {NAME_PATTERN}")),
            ),
            ("---\nname: foo\n---\n", Err("no description".to_string())),
            (
                "---\nname: foo\ndescription:\n---\n",
                Err("no description".to_string()),
            ),
        ];
        for (text, expected) in cases {
            let actual = check_markdown_agent(text);
            assert_eq!(
                actual.as_deref().map_err(String::as_str),
                expected.as_ref().copied().map_err(String::as_str),
                "{text:?}"
            );
        }
    }

    #[test]
    fn check_agent_fails_for_a_coding_agent_without_agents() {
        let profile = Profile {
            id: "no-agents",
            agent_dir: None,
            ..PROFILES[0]
        };
        let text = "---\nname: foo\ndescription: d\n---\n";
        assert_eq!(
            profile.check_agent(text),
            Err("no agents in no-agents".to_string())
        );
    }
}
