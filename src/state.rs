use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

const CONFIG_VERSION: u32 = 1;

#[derive(
    Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Agent,
    Skill,
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Kind::Agent => "agent",
            Kind::Skill => "skill",
        })
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Config {
    pub version: u32,
    #[serde(default)]
    pub repos: Vec<RepoEntry>,
    #[serde(default)]
    pub targets: Vec<Target>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct RepoEntry {
    pub alias: String,
    pub url: String,
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    pub commit: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Target {
    pub path: String,
    pub records: Vec<Record>,
    /// Patterns of the deploys with patterns, by alias
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub picks: BTreeMap<String, Vec<String>>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Record {
    pub coding_agent: String,
    pub kind: Kind,
    pub name: String,
    pub alias: String,
    pub path: String,
    pub commit: String,
    pub active: bool,
    /// The user accepted that the coding agent does not accept all fields of the skill
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mismatch: bool,
}

impl Record {
    /// True when this is a record of the asset with this kind and name, for any source
    pub fn is_asset(&self, kind: Kind, name: &str) -> bool {
        self.kind == kind && self.name == name
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Scan {
    pub commit: String,
    pub cadep_version: String,
    pub assets: Vec<Asset>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Asset {
    pub kind: Kind,
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Distinct `SKILL.md` frontmatter fields outside the specification; empty for an agent and an
    /// invalid asset. No serde default: a scan cache without them is stale
    pub fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid: Option<String>,
}

impl Asset {
    /// The asset can be written for this coding agent, also when the skill is a mismatch
    pub fn deployable_to(&self, id: &str) -> bool {
        self.invalid.is_none() && (self.kind == Kind::Skill || self.accepted_by(id))
    }

    /// A valid skill with fields that this coding agent does not accept
    pub fn mismatches(&self, id: &str) -> bool {
        self.invalid.is_none() && self.kind == Kind::Skill && !self.accepted_by(id)
    }

    /// A valid asset that this coding agent accepts as it is
    pub fn accepted_by(&self, id: &str) -> bool {
        self.tags.iter().any(|tag| tag == id)
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            version: CONFIG_VERSION,
            repos: Vec::new(),
            targets: Vec::new(),
        }
    }
}

impl Config {
    /// A missing file is an empty config.
    pub fn load(path: &Path) -> Result<Config> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Config::default()),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        // the version is checked before the schema, so a config of another version
        // fails with a version error and not with a field error
        let value: serde_json::Value = serde_json::from_str(&text)
            .with_context(|| format!("cannot parse {}", path.display()))?;
        if value["version"] != CONFIG_VERSION {
            bail!(
                "{}: unsupported config version {} (expected {CONFIG_VERSION})",
                path.display(),
                value["version"]
            );
        }
        serde_json::from_value(value).with_context(|| format!("cannot parse {}", path.display()))
    }

    /// Removes the `picks` entries whose alias has no record in their target and the targets
    /// with no records, then writes the config atomically.
    pub fn save(&mut self, path: &Path) -> Result<()> {
        for Target { records, picks, .. } in &mut self.targets {
            picks.retain(|alias, _| records.iter().any(|record| record.alias == *alias));
        }
        self.targets.retain(|target| !target.records.is_empty());
        write_json(path, self)
    }
}

/// First 7 characters of a commit SHA
pub fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

/// Missing file: `None`.
pub fn load_scan(path: &Path) -> Result<Option<Scan>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    // the scan cache is disposable: an unparsable file (for example from another
    // cadep version) is treated as stale, so the caller scans again
    Ok(serde_json::from_str(&text).ok())
}

/// Writes pretty-printed JSON to a temp file in the same directory, then renames it
/// over `path`; creates the directory if it is missing.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let mut text = serde_json::to_string_pretty(value)?;
    text.push('\n');
    let temp = path.with_added_extension("tmp");
    let mut file =
        fs::File::create(&temp).with_context(|| format!("cannot write {}", temp.display()))?;
    // the config can hold a URL with credentials: owner only, before any content is written
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .with_context(|| format!("cannot set permissions of {}", temp.display()))?;
    }
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .with_context(|| format!("cannot write {}", temp.display()))?;
    fs::rename(&temp, path).with_context(|| format!("cannot replace {}", path.display()))
}

pub fn home_dir() -> Result<PathBuf> {
    std::env::var_os("CADEP_HOME_DIR")
        .map(PathBuf::from)
        .or_else(dirs::home_dir)
        .context("cannot find the home directory")
}

pub fn config_path() -> Result<PathBuf> {
    let dir = match std::env::var_os("CADEP_CONFIG_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => home_dir()?.join(".config").join(".cadep"),
    };
    Ok(dir.join("cadep.json"))
}

/// Takes the exclusive lock of the config and the source cache; waits while another process holds
/// it. The lock lasts as long as the returned file
// ponytail: one global lock; per-source locks if throughput matters
pub fn lock() -> Result<fs::File> {
    let path = config_path()?.with_extension("lock");
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    file.lock()
        .with_context(|| format!("cannot lock {}", path.display()))?;
    Ok(file)
}

/// Bare repo cache of a source URL.
pub fn source_cache_path(url: &str) -> Result<PathBuf> {
    Ok(repos_cache_dir()?.join(format!("{}.git", cache_key(url))))
}

pub fn scan_cache_path(url: &str) -> Result<PathBuf> {
    Ok(repos_cache_dir()?.join(format!("{}.scan.json", cache_key(url))))
}

/// `text` as a CLI sample: blue (#3498DB) on stderr when colors are enabled; only the foreground color
/// is reset, so a bold line stays bold
pub fn sample(text: &str) -> String {
    if dialoguer::console::colors_enabled_stderr() {
        format!("\x1b[38;2;52;152;219m{text}\x1b[39m")
    } else {
        text.to_owned()
    }
}

/// `text` as one argument for bash and PowerShell
pub fn quote(text: &str) -> String {
    let mark = if text.contains('\'') { '"' } else { '\'' };
    format!("{mark}{text}{mark}")
}

fn repos_cache_dir() -> Result<PathBuf> {
    let dir = std::env::var_os("CADEP_CACHE_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::cache_dir().map(|dir| dir.join("cadep")))
        .context("cannot find the cache directory")?;
    Ok(dir.join("repos"))
}

/// Source URL without credentials, each character outside `[A-Za-z0-9._-]` replaced by `_`, then
/// `-` and the hash of that URL: distinct URLs that read the same after the replacement get
/// distinct keys.
pub fn cache_key(url: &str) -> String {
    let url = redact(url);
    let name: String = url
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{name}-{:016x}", fnv1a(url.as_bytes()))
}

/// 64-bit FNV-1a; the value names files on disk, so it must not change between Rust releases
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// `arg` without the `user[:password]@` part of its URL authority
pub fn redact(arg: &str) -> Cow<'_, str> {
    let Some((scheme, rest)) = arg.split_once("://") else {
        return Cow::Borrowed(arg);
    };
    let authority_end = rest.find('/').unwrap_or(rest.len());
    match rest[..authority_end].rfind('@') {
        Some(at) => Cow::Owned(format!("{scheme}://{}", &rest[at + 1..])),
        None => Cow::Borrowed(arg),
    }
}

/// `text` with each control character shown as its `\u{..}` escape: text of a source must not
/// drive the terminal or forge rows
pub fn printable(text: &str) -> Cow<'_, str> {
    if !text.chars().any(char::is_control) {
        return Cow::Borrowed(text);
    }
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            escaped.extend(c.escape_unicode());
        } else {
            escaped.push(c);
        }
    }
    Cow::Owned(escaped)
}

/// Stored form of a canonical target path: without the Windows verbatim prefix
/// (`\\?\C:\x` -> `C:\x`, `\\?\UNC\server\share` -> `\\server\share`).
pub fn target_key(canonical: &Path) -> Result<String> {
    let path = canonical
        .to_str()
        .with_context(|| format!("target path is not valid UTF-8: {}", canonical.display()))?;
    Ok(match path.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(path).to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str) -> Record {
        Record {
            coding_agent: "claude-code".to_string(),
            kind: Kind::Agent,
            name: name.to_string(),
            alias: "cc-agents".to_string(),
            path: format!("agents/{name}.md"),
            commit: "3f2a9c1".to_string(),
            active: true,
            mismatch: false,
        }
    }

    #[test]
    fn unknown_config_version_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cadep.json");
        fs::write(&path, r#"{ "version": 2, "sources": {} }"#).unwrap();
        let error = Config::load(&path).unwrap_err().to_string();
        assert!(error.contains("unsupported config version 2"), "{error}");
    }

    #[test]
    fn save_drops_targets_with_no_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("cadep.json");
        let mut config = Config::default();
        config.targets.push(Target {
            path: "/empty".to_string(),
            records: Vec::new(),
            picks: BTreeMap::new(),
        });
        config.targets.push(Target {
            path: "/used".to_string(),
            records: vec![record("task-builder")],
            picks: BTreeMap::new(),
        });
        config.save(&path).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded, config);
        assert_eq!(loaded.targets.len(), 1);
        assert_eq!(loaded.targets[0].path, "/used");
        // the rename replaces an existing file
        config.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), config);
    }

    #[test]
    fn save_drops_picks_of_aliases_with_no_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cadep.json");
        let mut config = Config::default();
        let patterns = || vec!["task-*".to_string()];
        config.targets.push(Target {
            path: "/used".to_string(),
            records: vec![record("task-builder")],
            picks: BTreeMap::from([
                ("cc-agents".to_string(), patterns()),
                ("gone".to_string(), patterns()),
            ]),
        });
        config.save(&path).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert_eq!(
            loaded.targets[0].picks,
            BTreeMap::from([("cc-agents".to_string(), patterns())])
        );
    }

    #[cfg(unix)]
    #[test]
    fn saved_config_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("cadep.json");
        // the temp file of an interrupted save, with the default mode
        fs::write(dir.path().join("cadep.json.tmp"), "stale").expect("write stale temp file");

        Config::default().save(&path).expect("save config");
        let mode = fs::metadata(&path)
            .expect("config metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn cache_key_replaces_unsafe_characters() {
        assert_eq!(
            cache_key("https://github.com/owner/repo.git"),
            "https___github.com_owner_repo.git-0cc2fca933af9799"
        );
        assert_eq!(
            cache_key("git@github.com:owner/repo.git"),
            "git_github.com_owner_repo.git-c09d889686960493"
        );
        assert_eq!(
            cache_key(r"C:\Repos\my source"),
            "C__Repos_my_source-60ebbbb137934f2a"
        );
        // credentials are not part of the key
        assert_eq!(
            cache_key("https://user:TOKEN@github.com/owner/repo.git"),
            cache_key("https://github.com/owner/repo.git")
        );
    }

    #[test]
    fn target_key_strips_verbatim_prefix_only() {
        let key = |path: &str| target_key(Path::new(path)).unwrap();
        assert_eq!(key(r"\\?\C:\MyRepos\project"), r"C:\MyRepos\project");
        assert_eq!(
            key(r"\\?\UNC\server\share\project"),
            r"\\server\share\project"
        );
        assert_eq!(key("/home/user/project"), "/home/user/project");
        // a plain drive path and a plain UNC path stay as they are
        assert_eq!(key(r"C:\MyRepos\project"), r"C:\MyRepos\project");
        assert_eq!(key(r"\\server\share\dir"), r"\\server\share\dir");
    }

    fn assert_not_utf8_rejected(path: &Path) {
        let error = target_key(path).expect_err("non-UTF-8");
        assert!(
            error
                .to_string()
                .starts_with("target path is not valid UTF-8"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn target_key_rejects_a_path_that_is_not_utf8() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        assert_not_utf8_rejected(Path::new(OsStr::from_bytes(b"/tmp/\xff")));
    }

    #[cfg(windows)]
    #[test]
    fn target_key_rejects_a_path_that_is_not_utf8() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        // an unpaired surrogate is valid in a Windows name and has no UTF-8 form
        let wide: Vec<u16> = r"C:\x".encode_utf16().chain([0xD800]).collect();
        assert_not_utf8_rejected(Path::new(&OsString::from_wide(&wide)));
    }

    #[test]
    fn scan_cache_without_asset_fields_is_stale() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("source.scan.json");
        let load = |extra: &str| {
            let text = format!(
                r#"{{ "commit": "3f2a9c1", "cadep_version": "1.0.0", "assets": [
                    {{ "kind": "skill", "name": "foo", "path": "skills/foo"{extra} }}
                ] }}"#
            );
            fs::write(&path, text).expect("write scan cache");
            load_scan(&path).expect("load scan cache")
        };
        assert_eq!(load(""), None);
        assert!(load(r#", "fields": []"#).is_some());
    }

    #[test]
    fn record_mismatch_is_stored_only_when_true() {
        let mut record = record("foo");
        let json = serde_json::to_value(&record).expect("serialize");
        assert_eq!(json.get("mismatch"), None);
        assert_eq!(
            serde_json::from_value::<Record>(json).expect("parse"),
            record
        );

        record.mismatch = true;
        let json = serde_json::to_value(&record).expect("serialize");
        assert_eq!(json["mismatch"], true);
        assert_eq!(
            serde_json::from_value::<Record>(json).expect("parse"),
            record
        );
    }

    #[test]
    fn deployable_to_and_mismatches_by_kind_and_tags() {
        // (kind, tags, invalid, deployable to grok-build, mismatches grok-build)
        let cases: [(Kind, &[&str], bool, bool, bool); 7] = [
            (Kind::Skill, &["grok-build"], false, true, false),
            (Kind::Skill, &["claude-code"], false, true, true),
            (Kind::Skill, &[], false, true, true),
            (Kind::Skill, &[], true, false, false),
            (Kind::Agent, &["grok-build"], false, true, false),
            (Kind::Agent, &["claude-code"], false, false, false),
            (Kind::Agent, &[], true, false, false),
        ];
        for (kind, tags, invalid, deployable, mismatch) in cases {
            let asset = Asset {
                kind,
                name: "foo".to_string(),
                path: "foo".to_string(),
                tags: tags.iter().map(|tag| tag.to_string()).collect(),
                fields: Vec::new(),
                invalid: invalid.then(|| "reason".to_string()),
            };
            let actual = (
                asset.deployable_to("grok-build"),
                asset.mismatches("grok-build"),
            );
            assert_eq!(actual, (deployable, mismatch), "{asset:?}");
        }
    }

    #[test]
    fn quote_uses_double_quotes_only_for_a_single_quote() {
        assert_eq!(quote("review-*"), "'review-*'");
        assert_eq!(quote("team's/*"), "\"team's/*\"");
    }
}
