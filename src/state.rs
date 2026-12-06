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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid: Option<String>,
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

/// Bare repo cache of a source URL.
pub fn source_cache_path(url: &str) -> Result<PathBuf> {
    Ok(repos_cache_dir()?.join(format!("{}.git", cache_key(url))))
}

pub fn scan_cache_path(url: &str) -> Result<PathBuf> {
    Ok(repos_cache_dir()?.join(format!("{}.scan.json", cache_key(url))))
}

fn repos_cache_dir() -> Result<PathBuf> {
    let dir = std::env::var_os("CADEP_CACHE_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::cache_dir().map(|dir| dir.join("cadep")))
        .context("cannot find the cache directory")?;
    Ok(dir.join("repos"))
}

/// Source URL with each character outside `[A-Za-z0-9._-]` replaced by `_`.
pub fn cache_key(url: &str) -> String {
    url.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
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
    use serde_json::json;

    fn record(name: &str) -> Record {
        Record {
            coding_agent: "claude-code".to_string(),
            kind: Kind::Agent,
            name: name.to_string(),
            alias: "cc-agents".to_string(),
            path: format!("agents/{name}.md"),
            commit: "3f2a9c1".to_string(),
            active: true,
        }
    }

    #[test]
    fn config_json_round_trip() {
        let original = json!({
            "version": 1,
            "repos": [
                { "alias": "cc-agents", "url": "https://github.com/owner/repo.git", "ref": "main", "commit": "3f2a9c1" },
                { "alias": "other", "url": "git@github.com:owner/other.git", "commit": "9b8c7d6" }
            ],
            "targets": [
                {
                    "path": "C:\\MyRepos\\my-project",
                    "records": [
                        {
                            "coding_agent": "claude-code", "kind": "agent", "name": "task-builder", "alias": "cc-agents",
                            "path": "agents/implement/task-builder.md", "commit": "3f2a9c1", "active": true
                        },
                        {
                            "coding_agent": "claude-code", "kind": "skill", "name": "review", "alias": "other",
                            "path": "skills/review", "commit": "9b8c7d6", "active": false
                        }
                    ],
                    "picks": { "other": ["review", "task-*"] }
                }
            ]
        });
        let config: Config = serde_json::from_value(original.clone()).unwrap();
        assert_eq!(config.repos[0].git_ref.as_deref(), Some("main"));
        assert_eq!(config.repos[1].git_ref, None);
        assert_eq!(config.targets[0].records[1].kind, Kind::Skill);
        assert_eq!(config.targets[0].picks["other"], ["review", "task-*"]);
        assert_eq!(serde_json::to_value(&config).unwrap(), original);
    }

    #[test]
    fn scan_json_round_trip() {
        let original = json!({
            "commit": "3f2a9c1",
            "cadep_version": "0.1.0",
            "assets": [
                { "kind": "agent", "name": "task-builder", "path": "agents/task-builder.md", "tags": ["claude-code"] },
                { "kind": "skill", "name": "Bad Name", "path": "skills/bad", "tags": [], "invalid": "invalid name" }
            ]
        });
        let scan: Scan = serde_json::from_value(original.clone()).unwrap();
        assert_eq!(scan.assets[1].invalid.as_deref(), Some("invalid name"));
        assert_eq!(serde_json::to_value(&scan).unwrap(), original);
    }

    #[test]
    fn missing_config_file_is_empty_config() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load(&dir.path().join("cadep.json")).unwrap();
        assert_eq!(config, Config::default());
        assert_eq!(config.version, 1);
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

    #[test]
    fn config_without_picks_loads_and_saves_without_picks() {
        let original = json!({
            "version": 1,
            "repos": [],
            "targets": [{ "path": "/used", "records": [] }]
        });
        let config: Config = serde_json::from_value(original.clone()).unwrap();
        assert!(config.targets[0].picks.is_empty());
        assert_eq!(serde_json::to_value(&config).unwrap(), original);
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
    fn missing_scan_cache_is_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_scan(&dir.path().join("x.scan.json")).unwrap(), None);
    }

    #[test]
    fn cache_key_replaces_unsafe_characters() {
        assert_eq!(
            cache_key("https://github.com/owner/repo.git"),
            "https___github.com_owner_repo.git"
        );
        assert_eq!(
            cache_key("git@github.com:owner/repo.git"),
            "git_github.com_owner_repo.git"
        );
        assert_eq!(cache_key(r"C:\Repos\my source"), "C__Repos_my_source");
    }

    #[test]
    fn target_key_strips_verbatim_prefix() {
        let key = |path: &str| target_key(Path::new(path)).unwrap();
        assert_eq!(key(r"\\?\C:\MyRepos\project"), r"C:\MyRepos\project");
        assert_eq!(
            key(r"\\?\UNC\server\share\project"),
            r"\\server\share\project"
        );
        assert_eq!(key("/home/user/project"), "/home/user/project");
    }

    #[test]
    fn target_key_strips_verbatim_unc_prefix_at_share_root() {
        // the doc comment example: a share root has no directory after the share name
        assert_eq!(
            target_key(Path::new(r"\\?\UNC\server\share")).unwrap(),
            r"\\server\share"
        );
    }

    #[cfg(unix)]
    #[test]
    fn target_key_rejects_a_path_that_is_not_utf8() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let error = target_key(Path::new(OsStr::from_bytes(b"/tmp/\xff"))).expect_err("non-UTF-8");
        assert!(
            error
                .to_string()
                .starts_with("target path is not valid UTF-8"),
            "{error}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn target_key_rejects_a_path_that_is_not_utf8() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        // an unpaired surrogate is valid in a Windows name and has no UTF-8 form
        let wide: Vec<u16> = r"C:\x".encode_utf16().chain([0xD800]).collect();
        let error = target_key(Path::new(&OsString::from_wide(&wide))).expect_err("non-UTF-8");
        assert!(
            error
                .to_string()
                .starts_with("target path is not valid UTF-8"),
            "{error}"
        );
    }

    #[test]
    fn target_key_keeps_unc_path_without_verbatim_prefix() {
        assert_eq!(
            target_key(Path::new(r"\\server\share\dir")).unwrap(),
            r"\\server\share\dir"
        );
    }

    #[test]
    fn target_key_keeps_drive_path_without_verbatim_prefix() {
        assert_eq!(
            target_key(Path::new(r"C:\MyRepos\project")).unwrap(),
            r"C:\MyRepos\project"
        );
    }
}
