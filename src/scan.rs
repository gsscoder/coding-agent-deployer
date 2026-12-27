use std::collections::HashMap;

use anyhow::Result;

use crate::agents::{Frontmatter, PROFILES, SKILL_SPEC_FIELDS, check_name, is_windows_reserved};
use crate::git::Tree;
use crate::state::{Asset, Kind};

const MAX_DESCRIPTION_CHARS: usize = 1024;

/// Discovers the assets of one commit, sorted by kind, name, path.
/// `read`: returns the bytes of the blob at a path.
pub fn scan(tree: &Tree, mut read: impl FnMut(&str) -> Result<Vec<u8>>) -> Result<Vec<Asset>> {
    let utf8: Vec<&str> = tree.files.iter().map(|(_, path)| path.as_str()).collect();
    let paths: Vec<&str> = utf8
        .iter()
        .copied()
        .chain(tree.non_utf8.iter().map(String::as_str))
        .collect();
    let roots = skill_roots(&paths);
    let mut assets = Vec::new();
    if utf8.contains(&"SKILL.md") {
        let reason = "SKILL.md at source root has no name".to_string();
        assets.push(invalid(Kind::Skill, "(root)", ".", reason));
    }
    for root in &roots {
        let asset = match tree.non_utf8.iter().find(|path| is_inside(path, root)) {
            Some(path) => invalid(Kind::Skill, base_name(root), root, non_utf8_reason(path)),
            None => {
                let skill_md = read(&format!("{root}/SKILL.md"))?;
                skill(root, &paths, &String::from_utf8_lossy(&skill_md))
            }
        };
        assets.push(asset);
    }
    for path in utf8.iter().filter(|path| is_agent_candidate(path, &roots)) {
        assets.push(agent(path, &String::from_utf8_lossy(&read(path)?)));
    }
    for path in tree
        .non_utf8
        .iter()
        .filter(|path| is_agent_candidate(path, &roots))
    {
        assets.push(invalid(
            Kind::Agent,
            file_stem(path),
            path,
            non_utf8_reason(path),
        ));
    }
    mark_duplicates(&mut assets);
    assets.sort_by(|a, b| (a.kind, &a.name, &a.path).cmp(&(b.kind, &b.name, &b.path)));
    Ok(assets)
}

fn invalid(kind: Kind, name: &str, path: &str, reason: String) -> Asset {
    Asset {
        kind,
        name: name.to_string(),
        path: path.to_string(),
        tags: Vec::new(),
        fields: Vec::new(),
        invalid: Some(reason),
    }
}

fn non_utf8_reason(lossy_path: &str) -> String {
    format!("path is not valid UTF-8: {lossy_path}")
}

/// Directories that hold a `SKILL.md` blob and are not inside another such directory.
/// Non-UTF-8 directories that differ only in invalid bytes share one lossy root.
fn skill_roots<'a>(paths: &[&'a str]) -> Vec<&'a str> {
    let all: Vec<&str> = paths
        .iter()
        .filter_map(|path| path.strip_suffix("/SKILL.md"))
        .filter(|root| !is_hidden_dir(root))
        .collect();
    let mut roots: Vec<&str> = all
        .iter()
        .copied()
        .filter(|root| !all.iter().any(|outer| is_inside(root, outer)))
        .collect();
    roots.sort_unstable();
    roots.dedup();
    roots
}

/// A directory path with a component that starts with `.`
fn is_hidden_dir(dir: &str) -> bool {
    dir.split('/').any(|component| component.starts_with('.'))
}

fn is_inside(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn base_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

fn skill(root: &str, paths: &[&str], skill_md: &str) -> Asset {
    let name = base_name(root);
    let files: Vec<&str> = paths
        .iter()
        .filter_map(|path| path.strip_prefix(root)?.strip_prefix('/'))
        .collect();
    let fields = match check_skill(name, &files, skill_md) {
        Ok(fields) => fields,
        Err(reason) => return invalid(Kind::Skill, name, root, reason),
    };
    let tags = PROFILES
        .iter()
        .filter(|profile| profile.accepts_skill(&fields))
        .map(|profile| profile.id.to_string())
        .collect();
    Asset {
        kind: Kind::Skill,
        name: name.to_string(),
        path: root.to_string(),
        tags,
        fields,
        invalid: None,
    }
}

/// Class of a valid skill: the id of the only coding agent that accepts all its fields, `shared`
/// (more than one), `unknown` (a field that no coding agent accepts), or `mixed`
pub fn skill_class(asset: &Asset) -> &str {
    let is_known = |field: &String| {
        PROFILES
            .iter()
            .any(|profile| profile.accepts_skill_field(field))
    };
    match asset.tags.as_slice() {
        [id] => id,
        [] if asset.fields.iter().all(is_known) => "mixed",
        [] => "unknown",
        _ => "shared",
    }
}

/// Returns the distinct frontmatter fields outside the specification, or the reason why the skill
/// is invalid.
/// `files`: paths relative to the skill root
fn check_skill(name: &str, files: &[&str], skill_md: &str) -> Result<Vec<String>, String> {
    let frontmatter = Frontmatter::parse(skill_md).ok_or("SKILL.md has no frontmatter")?;
    let declared = frontmatter.get("name").map_or("", |field| field.value);
    if declared != name {
        return Err(format!(
            "name `{declared}` in SKILL.md differs from directory name `{name}`"
        ));
    }
    check_name(name)?;
    let description = frontmatter
        .get("description")
        .filter(|field| field.has_content)
        .ok_or("no description")?;
    // ponytail: only the first line of an inline description is measured, and a block description
    // passes unmeasured; collect continuation and block text in the frontmatter scanner if needed
    if description.value.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(format!(
            "description is longer than {MAX_DESCRIPTION_CHARS} characters"
        ));
    }
    if let Some(file) = files
        .iter()
        .find(|file| !file.split('/').all(is_safe_component))
    {
        return Err(format!("unsafe file path `{file}`"));
    }
    // each file path and each of its directory prefixes
    let mut seen = HashMap::new();
    for file in files {
        let ends = file.match_indices('/').map(|(end, _)| end);
        for end in [file.len()].into_iter().chain(ends) {
            let path = &file[..end];
            if let Some(other) = seen.insert(path.to_lowercase(), path)
                && other != path
            {
                return Err(format!(
                    "file paths differ only in letter case: `{other}`, `{path}`"
                ));
            }
        }
    }
    Ok(frontmatter
        .keys()
        .into_iter()
        .filter(|key| !SKILL_SPEC_FIELDS.contains(key))
        .map(str::to_string)
        .collect())
}

fn is_safe_component(component: &str) -> bool {
    !component.is_empty()
        && component != "."
        && component != ".."
        && !component.eq_ignore_ascii_case(".git")
        && !component.contains(['\\', ':'])
        && !is_windows_reserved(component)
}

/// A `.md` blob below a directory named `agents`, outside every skill root and hidden directory
fn is_agent_candidate(path: &str, skill_roots: &[&str]) -> bool {
    let Some((dir, _)) = path.rsplit_once('/') else {
        return false;
    };
    path.ends_with(".md")
        && !is_hidden_dir(dir)
        && dir.split('/').any(|component| component == "agents")
        && !skill_roots.iter().any(|root| is_inside(path, root))
}

fn agent(path: &str, text: &str) -> Asset {
    let mut name = None;
    let mut tags = Vec::new();
    let mut failures = Vec::new();
    for profile in PROFILES {
        match profile.check_agent(text) {
            Ok(checked) => {
                name.get_or_insert(checked);
                tags.push(profile.id.to_string());
            }
            Err(reason) if !failures.contains(&reason) => failures.push(reason),
            Err(_) => {}
        }
    }
    let invalid = tags.is_empty().then(|| failures.join("; "));
    let name = name.unwrap_or_else(|| fallback_agent_name(path, text).to_string());
    Asset {
        kind: Kind::Agent,
        name,
        path: path.to_string(),
        tags,
        fields: Vec::new(),
        invalid,
    }
}

/// Name of an agent no profile accepts: frontmatter `name`, else the file name without `.md`
fn fallback_agent_name<'a>(path: &'a str, text: &'a str) -> &'a str {
    Frontmatter::parse(text)
        .and_then(|frontmatter| frontmatter.get("name").map(|field| field.value))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| file_stem(path))
}

/// File name without `.md`
fn file_stem(path: &str) -> &str {
    let file = base_name(path);
    file.strip_suffix(".md").unwrap_or(file)
}

/// Valid assets that share (kind, name) become invalid; the reason names the other paths
fn mark_duplicates(assets: &mut [Asset]) {
    let reasons: Vec<Option<String>> = assets
        .iter()
        .map(|asset| {
            if asset.invalid.is_some() {
                return None;
            }
            let others: Vec<String> = assets
                .iter()
                .filter(|other| {
                    other.invalid.is_none()
                        && other.kind == asset.kind
                        && other.name == asset.name
                        && other.path != asset.path
                })
                .map(|other| format!("`{}`", other.path))
                .collect();
            (!others.is_empty()).then(|| format!("duplicate name, also at {}", others.join(", ")))
        })
        .collect();
    for (asset, reason) in assets.iter_mut().zip(reasons) {
        if reason.is_some() {
            asset.invalid = reason;
            asset.tags.clear();
            asset.fields.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::*;

    fn md(name: &str) -> String {
        format!("---\nname: {name}\ndescription: does things\n---\nbody\n")
    }

    fn run(files: &[(&str, &str)]) -> Vec<Asset> {
        run_with_non_utf8(files, &[])
    }

    /// `non_utf8`: lossy paths of blobs that cannot be read
    fn run_with_non_utf8(files: &[(&str, &str)], non_utf8: &[&str]) -> Vec<Asset> {
        let tree = Tree {
            files: files
                .iter()
                .map(|(path, _)| ("100644", path.to_string()))
                .collect(),
            non_utf8: non_utf8.iter().map(|path| path.to_string()).collect(),
        };
        scan(&tree, |path| {
            files
                .iter()
                .find(|(p, _)| *p == path)
                .map(|(_, text)| text.as_bytes().to_vec())
                .ok_or_else(|| anyhow!("no blob {path}"))
        })
        .expect("scan")
    }

    fn asset(kind: Kind, name: &str, path: &str, invalid: Option<&str>) -> Asset {
        let tags = match invalid {
            Some(_) => Vec::new(),
            None => vec!["claude-code".to_string(), "grok-build".to_string()],
        };
        Asset {
            kind,
            name: name.to_string(),
            path: path.to_string(),
            tags,
            fields: Vec::new(),
            invalid: invalid.map(str::to_string),
        }
    }

    #[test]
    fn valid_agent_tagged_for_each_coding_agent() {
        let agent_md = md("foo");
        let assets = run(&[("x/agents/sub/file.md", &agent_md)]);
        assert_eq!(
            assets,
            [asset(Kind::Agent, "foo", "x/agents/sub/file.md", None)]
        );
    }

    #[test]
    fn nested_skill_md_belongs_to_outer_skill() {
        let (outer, inner) = (md("foo"), md("bar"));
        let assets = run(&[
            ("skills/foo/SKILL.md", &outer),
            ("skills/foo/sub/bar/SKILL.md", &inner),
            ("skills/foo/sub/bar/notes.txt", "x"),
        ]);
        assert_eq!(assets, [asset(Kind::Skill, "foo", "skills/foo", None)]);
    }

    #[test]
    fn skill_md_at_source_root_is_not_a_skill() {
        let (root, agent_md, skill_md) = (md("foo"), md("bar"), md("baz"));
        let assets = run(&[
            ("SKILL.md", &root),
            ("agents/bar.md", &agent_md),
            ("skills/baz/SKILL.md", &skill_md),
        ]);
        assert_eq!(
            assets,
            [
                asset(Kind::Agent, "bar", "agents/bar.md", None),
                asset(
                    Kind::Skill,
                    "(root)",
                    ".",
                    Some("SKILL.md at source root has no name")
                ),
                asset(Kind::Skill, "baz", "skills/baz", None),
            ]
        );
    }

    #[test]
    fn non_utf8_path_makes_its_asset_invalid() {
        let md_foo = md("foo");
        let files = [
            ("skills/foo/SKILL.md", md_foo.as_str()),
            ("agents/ok.md", md_foo.as_str()),
        ];
        let non_utf8 = [
            "skills/foo/n\u{FFFD}.txt",
            "skills/b\u{FFFD}d/SKILL.md",
            "agents/b\u{FFFD}d.md",
            "docs/n\u{FFFD}.md",
        ];
        let reason = |path: &str| format!("path is not valid UTF-8: {path}");
        let assets = run_with_non_utf8(&files, &non_utf8);
        assert_eq!(
            assets,
            [
                invalid(
                    Kind::Agent,
                    "b\u{FFFD}d",
                    "agents/b\u{FFFD}d.md",
                    reason("agents/b\u{FFFD}d.md")
                ),
                asset(Kind::Agent, "foo", "agents/ok.md", None),
                invalid(
                    Kind::Skill,
                    "b\u{FFFD}d",
                    "skills/b\u{FFFD}d",
                    reason("skills/b\u{FFFD}d/SKILL.md")
                ),
                invalid(
                    Kind::Skill,
                    "foo",
                    "skills/foo",
                    reason("skills/foo/n\u{FFFD}.txt")
                ),
            ]
        );
    }

    #[test]
    fn invalid_skill_gives_the_reason() {
        let long = format!("---\nname: foo\ndescription: {}\n---\n", "d".repeat(1025));
        let mismatch = md("bar");
        let cases = [
            ("no frontmatter", "SKILL.md has no frontmatter"),
            (
                "---\nname: foo\ndescription: d\n",
                "SKILL.md has no frontmatter",
            ),
            ("---\nname: foo\n---\n", "no description"),
            (long.as_str(), "description is longer than 1024 characters"),
            (
                mismatch.as_str(),
                "name `bar` in SKILL.md differs from directory name `foo`",
            ),
        ];
        for (skill_md, reason) in cases {
            let assets = run(&[("skills/foo/SKILL.md", skill_md)]);
            assert_eq!(assets[0].invalid.as_deref(), Some(reason), "{skill_md:?}");
        }
        let bad_name = md("Foo");
        let assets = run(&[("skills/Foo/SKILL.md", &bad_name)]);
        assert_eq!(
            assets[0].invalid.as_deref(),
            Some("name `Foo` does not match ^[a-z0-9]+(-[a-z0-9]+)*$")
        );
    }

    #[test]
    fn skill_with_crlf_and_quoted_name_is_valid() {
        let skill_md = "---\r\nname: \"foo\"\r\ndescription: d\r\n---\r\nbody\r\n";
        let assets = run(&[("skills/foo/SKILL.md", skill_md)]);
        assert_eq!(assets, [asset(Kind::Skill, "foo", "skills/foo", None)]);
    }

    #[test]
    fn skill_with_duplicate_name_keys_uses_the_first() {
        let skill_md = "---\nname: foo\nname: bar\ndescription: d\n---\n";
        let assets = run(&[("skills/foo/SKILL.md", skill_md)]);
        assert_eq!(assets, [asset(Kind::Skill, "foo", "skills/foo", None)]);
    }

    #[test]
    fn skill_with_an_unsafe_file_path_is_invalid() {
        let skill_md = md("foo");
        let cases = [
            ("a//b", false),
            ("./x", false),
            ("sub/../x", false),
            (r"a\b", false),
            ("a:b", false),
            ("CON", false),
            ("con.txt", false),
            ("sub/Nul.tar.gz", false),
            ("COM1", false),
            ("lpt9.md", false),
            (".git", false),
            (".git/config", false),
            ("sub/.GIT/HEAD", false),
            ("COM0", true),
            ("LPT10", true),
            ("CONSOLE.txt", true),
            (".hidden", true),
            (".gitignore", true),
            (".github/ci.yml", true),
            ("sub/file.md", true),
        ];
        for (file, safe) in cases {
            let path = format!("skills/foo/{file}");
            let assets = run(&[("skills/foo/SKILL.md", &skill_md), (&path, "x")]);
            let expected = (!safe).then(|| format!("unsafe file path `{file}`"));
            assert_eq!(assets[0].invalid, expected, "{file:?}");
        }
    }

    #[test]
    fn skill_with_file_paths_that_differ_only_in_case_is_invalid() {
        let skill_md = md("foo");
        let cases = [
            (["Sub/a.txt", "sub/A.txt"], "`Sub/a.txt`, `sub/A.txt`"),
            // the files differ, but their directories collide
            (["Sub/a.txt", "sub/b.txt"], "`Sub`, `sub`"),
        ];
        for (files, named) in cases {
            let [first, second] = files.map(|file| format!("skills/foo/{file}"));
            let assets = run(&[
                ("skills/foo/SKILL.md", &skill_md),
                (&first, "x"),
                (&second, "x"),
            ]);
            let expected = format!("file paths differ only in letter case: {named}");
            assert_eq!(assets[0].invalid, Some(expected), "{files:?}");
        }
    }

    #[test]
    fn md_outside_agents_ignored() {
        let agent_md = md("foo");
        let assets = run(&[
            ("agents.md", &agent_md),
            ("docs/foo.md", &agent_md),
            ("my-agents/foo.md", &agent_md),
            ("Agents/foo.md", &agent_md),
            ("agents/foo.txt", &agent_md),
        ]);
        assert_eq!(assets, []);
    }

    #[test]
    fn agent_inside_skill_ignored() {
        let (skill_md, agent_md) = (md("foo"), md("helper"));
        let assets = run(&[
            ("skills/foo/SKILL.md", &skill_md),
            ("skills/foo/agents/helper.md", &agent_md),
        ]);
        assert_eq!(assets, [asset(Kind::Skill, "foo", "skills/foo", None)]);
    }

    #[test]
    fn hidden_directories_are_ignored() {
        let (skill_md, agent_md) = (md("x"), md("a"));
        let files = [
            (".claude/skills/x/SKILL.md", skill_md.as_str()),
            (".claude/agents/a.md", agent_md.as_str()),
            ("agents/.hidden/a.md", agent_md.as_str()),
        ];
        let non_utf8 = [
            ".claude/skills/b\u{FFFD}d/SKILL.md",
            ".claude/agents/b\u{FFFD}.md",
        ];
        assert_eq!(run_with_non_utf8(&files, &non_utf8), []);
    }

    #[test]
    fn hidden_copy_does_not_duplicate_skill() {
        let skill_md = md("handoff");
        let assets = run(&[
            ("skills/workflow/handoff/SKILL.md", &skill_md),
            (".claude/skills/handoff/SKILL.md", &skill_md),
        ]);
        assert_eq!(
            assets,
            [asset(
                Kind::Skill,
                "handoff",
                "skills/workflow/handoff",
                None
            )]
        );
    }

    #[test]
    fn invalid_agent_keeps_best_name() {
        let no_description = "---\nname: foo\n---\n";
        let assets = run(&[("agents/bar.md", "body"), ("agents/x.md", no_description)]);
        assert_eq!(
            assets,
            [
                asset(Kind::Agent, "bar", "agents/bar.md", Some("no frontmatter")),
                asset(Kind::Agent, "foo", "agents/x.md", Some("no description")),
            ]
        );
    }

    #[test]
    fn duplicate_pair_both_invalid() {
        let agent_md = md("foo");
        let assets = run(&[
            ("agents/b/foo.md", &agent_md),
            ("agents/a/foo.md", &agent_md),
            ("agents/c/foo.md", "no frontmatter"),
            ("skills/foo/SKILL.md", &agent_md),
        ]);
        assert_eq!(
            assets,
            [
                asset(
                    Kind::Agent,
                    "foo",
                    "agents/a/foo.md",
                    Some("duplicate name, also at `agents/b/foo.md`")
                ),
                asset(
                    Kind::Agent,
                    "foo",
                    "agents/b/foo.md",
                    Some("duplicate name, also at `agents/a/foo.md`")
                ),
                asset(
                    Kind::Agent,
                    "foo",
                    "agents/c/foo.md",
                    Some("no frontmatter")
                ),
                asset(Kind::Skill, "foo", "skills/foo", None),
            ]
        );
    }

    #[test]
    fn windows_reserved_names_are_invalid() {
        let reason = |name: &str| format!("name {name} is a Windows reserved name");
        let agent_reason = reason("con");
        let (con, nul, com1, console) = (md("con"), md("nul"), md("com1"), md("console"));
        let assets = run(&[
            ("agents/con.md", &con),
            ("agents/console.md", &console),
            ("skills/nul/SKILL.md", &nul),
            ("skills/com1/SKILL.md", &com1),
            ("skills/console/SKILL.md", &console),
        ]);
        assert_eq!(
            assets,
            [
                asset(Kind::Agent, "con", "agents/con.md", Some(&agent_reason)),
                asset(Kind::Agent, "console", "agents/console.md", None),
                asset(Kind::Skill, "com1", "skills/com1", Some(&reason("com1"))),
                asset(Kind::Skill, "console", "skills/console", None),
                asset(Kind::Skill, "nul", "skills/nul", Some(&reason("nul"))),
            ]
        );
    }

    #[test]
    fn skill_tags_and_class_follow_the_frontmatter_fields() {
        type Case = (
            &'static str,
            &'static [&'static str],
            &'static [&'static str],
            &'static str,
        );
        let cases: [Case; 9] = [
            ("", &[], &["claude-code", "grok-build"], "shared"),
            (
                "license: MIT\nmodel: x\n",
                &["model"],
                &["claude-code", "grok-build"],
                "shared",
            ),
            // nested keys do not count
            (
                "metadata:\n  context: x\n  foo: x\n",
                &[],
                &["claude-code", "grok-build"],
                "shared",
            ),
            (
                "context: fork\n",
                &["context"],
                &["claude-code"],
                "claude-code",
            ),
            // repeated keys count once
            (
                "context: fork\ncontext: x\n",
                &["context"],
                &["claude-code"],
                "claude-code",
            ),
            (
                "when-to-use: x\n",
                &["when-to-use"],
                &["grok-build"],
                "grok-build",
            ),
            (
                "when-to-use: x\ncontext: fork\n",
                &["context", "when-to-use"],
                &[],
                "mixed",
            ),
            ("foo: x\n", &["foo"], &[], "unknown"),
            // `unknown` wins over the fields of coding agents
            (
                "when-to-use: x\nfoo: x\ncontext: fork\n",
                &["context", "foo", "when-to-use"],
                &[],
                "unknown",
            ),
        ];
        for (extra, fields, tags, class) in cases {
            let skill_md = format!("---\nname: foo\ndescription: d\n{extra}---\n");
            let assets = run(&[("skills/foo/SKILL.md", &skill_md)]);
            assert_eq!(assets[0].invalid, None, "{extra:?}");
            assert_eq!(assets[0].fields, fields, "{extra:?}");
            assert_eq!(assets[0].tags, tags, "{extra:?}");
            assert_eq!(skill_class(&assets[0]), class, "{extra:?}");
        }
    }

    #[test]
    fn only_valid_skills_have_fields() {
        let with_field = "---\nname: foo\ndescription: d\ncontext: fork\n---\n";
        let assets = run(&[
            ("agents/foo.md", with_field),
            ("skills/a/foo/SKILL.md", with_field),
            ("skills/b/foo/SKILL.md", with_field),
            ("skills/bar/SKILL.md", with_field),
        ]);
        assert_eq!(
            assets,
            [
                asset(Kind::Agent, "foo", "agents/foo.md", None),
                asset(
                    Kind::Skill,
                    "bar",
                    "skills/bar",
                    Some("name `foo` in SKILL.md differs from directory name `bar`")
                ),
                asset(
                    Kind::Skill,
                    "foo",
                    "skills/a/foo",
                    Some("duplicate name, also at `skills/b/foo`")
                ),
                asset(
                    Kind::Skill,
                    "foo",
                    "skills/b/foo",
                    Some("duplicate name, also at `skills/a/foo`")
                ),
            ]
        );
    }
}
