use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

use crate::git;
use crate::state::{self, Kind, Record, printable, short};

/// Change detection result of one record
#[derive(Default, Debug, PartialEq)]
pub struct FileState {
    pub changed: bool,
    pub missing: bool,
}

impl FileState {
    /// `changed`, `missing`, comma-joined; empty when none
    pub fn flags(&self) -> String {
        [("changed", self.changed), ("missing", self.missing)]
            .into_iter()
            .filter_map(|(flag, set)| set.then_some(flag))
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// One file of an asset at a commit
pub struct Blob {
    /// Blob mode `100755`
    executable: bool,
    bytes: Vec<u8>,
}

/// Files of an asset at a commit
pub enum AssetFiles {
    Agent(Blob),
    /// Keyed by path relative to the skill root, `/`-separated
    Skill(BTreeMap<String, Blob>),
}

/// Reads the files of `record` at its commit from the source cache; creates the cache and
/// fetches the commit when absent
pub fn read_asset(record: &Record, url: &str) -> Result<AssetFiles> {
    let cache = state::source_cache_path(url)?;
    git::ensure_cache(&cache)?;
    git::ensure_commit(&cache, url, &record.commit)?;
    let read = |mode: &str, path: &str| -> Result<Blob> {
        Ok(Blob {
            executable: mode == "100755",
            bytes: git::read_blob(&cache, &record.commit, path)?,
        })
    };
    let not_found = || {
        anyhow!(
            "{} not found at commit {}",
            printable(&record.path),
            short(&record.commit)
        )
    };
    // ponytail: one `ls-tree` per record, and `update` reads each active record twice (change
    // check at the old commit, write at the new one); list the tree once per alias commit if it
    // is slow
    let tree = git::list_tree(&cache, &record.commit)?;
    match record.kind {
        Kind::Agent => {
            let (mode, path) = tree
                .files
                .iter()
                .find(|(_, path)| *path == record.path)
                .ok_or_else(not_found)?;
            Ok(AssetFiles::Agent(read(mode, path)?))
        }
        Kind::Skill => {
            let root = format!("{}/", record.path);
            let mut files = BTreeMap::new();
            for (mode, path) in &tree.files {
                if let Some(relative) = path.strip_prefix(&root) {
                    files.insert(relative.to_owned(), read(mode, path)?);
                }
            }
            if files.is_empty() {
                return Err(not_found());
            }
            Ok(AssetFiles::Skill(files))
        }
    }
}

/// Spec "Change Detection" for the files at `location` (agent file or skill directory)
pub fn detect(location: &Path, files: &AssetFiles) -> Result<FileState> {
    let mut state = FileState::default();
    match files {
        AssetFiles::Agent(blob) => compare(location, blob, &mut state)?,
        AssetFiles::Skill(files) => {
            // a file in place of the folder is user data, not a missing skill
            if location.is_file() {
                state.changed = true;
                return Ok(state);
            }
            for (relative, blob) in files {
                compare(&join_relative(location, relative), blob, &mut state)?;
            }
            if location.is_dir() && has_extra_file(location, "", files)? {
                state.changed = true;
            }
        }
    }
    Ok(state)
}

fn compare(path: &Path, blob: &Blob, state: &mut FileState) -> Result<()> {
    match fs::read(path) {
        Ok(bytes) => state.changed |= bytes != blob.bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => state.missing = true,
        // a directory in place of the file, or a file in place of one of its directories
        Err(e) if e.kind() == ErrorKind::NotADirectory || path.is_dir() => state.changed = true,
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
    Ok(())
}

/// True when `dir` holds a file whose skill-relative path (`prefix` + name) is not in `files`
fn has_extra_file(dir: &Path, prefix: &str, files: &BTreeMap<String, Blob>) -> Result<bool> {
    let entries = fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| format!("cannot read {}", dir.display()))?;
        let file_name = entry.file_name();
        // a non-UTF-8 name cannot be a source file
        let Some(name) = file_name.to_str() else {
            return Ok(true);
        };
        let relative = format!("{prefix}{name}");
        let extra = if entry.file_type()?.is_dir() {
            has_extra_file(&entry.path(), &format!("{relative}/"), files)?
        } else {
            !files.contains_key(&relative)
        };
        if extra {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Joins a `/`-separated relative path component by component (Windows verbatim paths do
/// not accept `/` as a separator)
fn join_relative(dir: &Path, relative: &str) -> PathBuf {
    let mut path = dir.to_path_buf();
    path.extend(relative.split('/'));
    path
}

/// Spec "Writes": agent = temp file next to `location`, then rename; skill = full tree in
/// `.<name>.cadep-tmp` next to `location`, then swap it in. A failed write removes the temp
pub fn write_asset(folder: &Path, location: &Path, files: &AssetFiles) -> Result<()> {
    let (Some(dir), Some(name)) = (location.parent(), location.file_name()) else {
        bail!("invalid asset location {}", location.display());
    };
    let sibling = |suffix: &str| {
        let mut sibling_name = OsString::from(".");
        sibling_name.push(name);
        sibling_name.push(suffix);
        dir.join(sibling_name)
    };
    let temp = sibling(".cadep-tmp");
    let staged = match files {
        AssetFiles::Agent(blob) => write_file(folder, &temp, blob),
        AssetFiles::Skill(files) => {
            // left over by an interrupted run
            remove_path(folder, &temp)?;
            files.iter().try_for_each(|(relative, blob)| {
                write_file(folder, &join_relative(&temp, relative), blob)
            })
        }
    };
    let written =
        staged.and_then(|()| move_into_place(folder, &temp, location, &sibling(".cadep-old")));
    if written.is_err() {
        // best effort: the write error is the one to report
        let _ = remove_path(folder, &temp);
    }
    written
}

/// Renames `temp` to `location`. A file replaces a file in one rename; any other old entry moves
/// to `aside` first and is deleted last, so a failed rename leaves it at `location`
fn move_into_place(folder: &Path, temp: &Path, location: &Path, aside: &Path) -> Result<()> {
    check_entry_inside(folder, location)?;
    // left over by an interrupted run
    remove_path(folder, aside)?;
    let rename = || {
        fs::rename(temp, location).with_context(|| format!("cannot replace {}", location.display()))
    };
    match fs::symlink_metadata(location) {
        Ok(old) if old.is_dir() || temp.is_dir() => {}
        _ => return rename(),
    }
    fs::rename(location, aside)
        .with_context(|| format!("cannot replace {}", location.display()))?;
    if let Err(e) = rename() {
        // best effort: the rename error is the one to report
        let _ = fs::rename(aside, location);
        return Err(e);
    }
    // the new files are in place: a leftover is removed by the next write
    let _ = remove_path(folder, aside);
    Ok(())
}

/// Writes `blob` at `path`, creating missing parent directories
fn write_file(folder: &Path, path: &Path, blob: &Blob) -> Result<()> {
    if let Some(dir) = path.parent() {
        create_dir(folder, dir)?;
    }
    check_inside(folder, path)?;
    fs::write(path, &blob.bytes).with_context(|| format!("cannot write {}", path.display()))?;
    if blob.executable {
        set_executable(path)?;
    }
    Ok(())
}

/// Creates `dir` and its missing parents; the coding agent folder exists, so it is never created
fn create_dir(folder: &Path, dir: &Path) -> Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    if let Some(parent) = dir.parent() {
        create_dir(folder, parent)?;
    }
    check_inside(folder, dir)?;
    fs::create_dir(dir).with_context(|| format!("cannot create {}", dir.display()))
}

/// Deletes the file or directory at `path`; true when it existed; an absent path is not an error
pub fn remove_path(folder: &Path, path: &Path) -> Result<bool> {
    let Some(metadata) = check_removal(folder, path)? else {
        return Ok(false);
    };
    if metadata.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
    .with_context(|| format!("cannot delete {}", path.display()))?;
    Ok(true)
}

/// The checks of `remove_path` without the delete; `None` when `path` does not exist
pub fn check_removal(folder: &Path, path: &Path) -> Result<Option<fs::Metadata>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    check_entry_inside(folder, path)?;
    Ok(Some(metadata))
}

/// Path Safety guard before each write or delete: `path`, with links and `..` resolved, must be
/// inside the canonical coding agent `folder`, and not the folder itself
fn check_inside(folder: &Path, path: &Path) -> Result<()> {
    let resolved = match fs::canonicalize(path) {
        Ok(resolved) => resolved,
        // a path to create: resolve its parent; a dangling link is not a path to create
        Err(e) if e.kind() == ErrorKind::NotFound && fs::symlink_metadata(path).is_err() => {
            let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
                bail!("path safety: cannot resolve {}", path.display());
            };
            fs::canonicalize(dir)
                .with_context(|| format!("cannot resolve {}", dir.display()))?
                .join(name)
        }
        Err(e) => return Err(e).with_context(|| format!("cannot resolve {}", path.display())),
    };
    if resolved == folder || !resolved.starts_with(folder) {
        bail!(
            "path safety: {} is outside {}",
            path.display(),
            folder.display()
        );
    }
    Ok(())
}

/// Path Safety guard before the entry at `path` is deleted or renamed over: neither follows a
/// dangling link, which has no target to resolve, so only its parent is checked; a write still
/// uses `check_inside`, because it follows a dangling link
fn check_entry_inside(folder: &Path, path: &Path) -> Result<()> {
    match path.parent() {
        Some(dir) if is_dangling_link(path) => check_inside(folder, dir),
        _ => check_inside(folder, path),
    }
}

fn is_dangling_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_symlink()) && !path.exists()
}

#[cfg(unix)]
fn set_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .with_context(|| format!("cannot set permissions of {}", path.display()))
}

/// Other platforms: default permissions
#[cfg(not(unix))]
fn set_executable(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blob(bytes: &[u8]) -> Blob {
        Blob {
            executable: false,
            bytes: bytes.to_vec(),
        }
    }

    /// Skill with `files` (path, bytes)
    fn skill_files(files: &[(&str, &[u8])]) -> AssetFiles {
        AssetFiles::Skill(
            files
                .iter()
                .map(|(path, bytes)| ((*path).to_owned(), blob(bytes)))
                .collect(),
        )
    }

    fn assert_path_safety(error: anyhow::Error) {
        assert!(error.to_string().contains("path safety"), "{error}");
    }

    /// Temp target with a `.claude` folder; returns the dir guard and the canonical folder
    fn folder() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::create_dir(dir.path().join(".claude")).expect("create .claude");
        let folder = fs::canonicalize(dir.path().join(".claude")).expect("canonical folder");
        (dir, folder)
    }

    #[test]
    fn guard_rejects_paths_outside_the_coding_agent_folder() {
        let (dir, folder) = folder();
        let root = folder.parent().expect("target root").to_path_buf();
        assert!(check_inside(&folder, &folder.join("agents")).is_ok());
        assert!(check_inside(&folder, &folder).is_err());
        assert!(check_inside(&folder, &root.join("other.md")).is_err());
        assert!(check_inside(&folder, &folder.join("..").join("x.md")).is_err());
        let error = write_file(&folder, &root.join("x").join("y.md"), &blob(b"x"))
            .expect_err("write outside");
        assert_path_safety(error);
        assert!(!dir.path().join("x").exists());
    }

    #[cfg(unix)]
    #[test]
    fn guard_rejects_a_linked_skills_dir_that_points_outside_the_coding_agent_folder() {
        let (_dir, folder) = folder();
        let outside = tempfile::tempdir().expect("outside dir");
        let outside_skill = outside.path().join("s");
        fs::create_dir(&outside_skill).expect("create outside skill");
        std::os::unix::fs::symlink(outside.path(), folder.join("skills")).expect("link skills");
        let location = folder.join("skills").join("s");
        let files = skill_files(&[("SKILL.md", b"skill")]);

        let error = write_asset(&folder, &location, &files).expect_err("write through the link");
        assert_path_safety(error);
        let error = remove_path(&folder, &location).expect_err("delete through the link");
        assert_path_safety(error);
        let count = |dir: &Path| fs::read_dir(dir).expect("read outside dir").count();
        assert_eq!(count(outside.path()), 1);
        assert_eq!(count(&outside_skill), 0);
    }

    #[cfg(unix)]
    #[test]
    fn write_never_follows_a_dangling_link_at_a_temp_path() {
        let (dir, folder) = folder();
        let agents = folder.join("agents");
        fs::create_dir(&agents).expect("create agents dir");
        let outside = dir.path().join("outside.md");
        std::os::unix::fs::symlink(&outside, agents.join(".a.md.cadep-tmp")).expect("link temp");
        let files = AssetFiles::Agent(blob(b"agent"));

        assert!(write_asset(&folder, &agents.join("a.md"), &files).is_err());
        assert!(!outside.exists());
    }

    #[test]
    fn write_replaces_stale_temps_left_by_an_interrupted_run() {
        let (_dir, folder) = folder();
        let skills = folder.join("skills");
        let stale_skill = skills.join(".s.cadep-tmp");
        fs::create_dir_all(&stale_skill).expect("create stale skill temp");
        fs::write(stale_skill.join("stale.md"), b"stale").expect("write stale skill file");
        // a run stopped between the two renames: the old entry is aside and `location` is absent
        let stale_old = skills.join(".s.cadep-old");
        fs::create_dir(&stale_old).expect("create stale old skill");
        fs::write(stale_old.join("old.md"), b"old").expect("write stale old file");
        let location = skills.join("s");
        let files = skill_files(&[("SKILL.md", b"skill")]);
        write_asset(&folder, &location, &files).expect("write skill");
        assert!(!stale_skill.exists());
        assert!(!stale_old.exists());
        assert_eq!(
            detect(&location, &files).expect("detect"),
            FileState::default()
        );
    }

    #[test]
    fn failed_swap_leaves_the_old_entry_at_its_location() {
        let (_dir, folder) = folder();
        let skills = folder.join("skills");
        let location = skills.join("s");
        fs::create_dir_all(&location).expect("create old skill");
        fs::write(location.join("old.md"), b"old").expect("write old file");
        let aside = skills.join(".s.cadep-old");
        // the temp does not exist, so the rename to `location` fails after the old entry moved
        let temp = skills.join(".s.cadep-tmp");
        assert!(move_into_place(&folder, &temp, &location, &aside).is_err());
        assert_eq!(
            fs::read(location.join("old.md")).expect("read old file"),
            b"old"
        );
        assert!(!aside.exists());
    }

    #[test]
    fn failed_skill_write_removes_the_temp_folder() {
        let (_dir, folder) = folder();
        let skills = folder.join("skills");
        let location = skills.join("s");
        // "SKILL.md" is written as a file, so its child "SKILL.md/x.md" cannot create the parent dir
        let files = skill_files(&[("SKILL.md", b"skill"), ("SKILL.md/x.md", b"x")]);
        assert!(write_asset(&folder, &location, &files).is_err());
        assert!(!skills.join(".s.cadep-tmp").exists());
        assert!(!location.exists());
    }

    #[test]
    fn skill_write_leaves_a_clean_tree_that_later_edits_make_changed_and_missing() {
        let (_dir, folder) = folder();
        let location = folder.join("skills").join("s");
        let files = skill_files(&[("SKILL.md", b"skill"), ("ref/notes.md", b"notes")]);
        fs::create_dir_all(&location).expect("create old skill");
        fs::write(location.join("old.md"), b"old").expect("write old file");
        write_asset(&folder, &location, &files).expect("write skill");
        assert!(!location.join("old.md").exists());
        assert!(!folder.join("skills").join(".s.cadep-tmp").exists());
        assert_eq!(
            fs::read(location.join("ref").join("notes.md")).expect("read notes"),
            b"notes"
        );
        assert_eq!(
            detect(&location, &files).expect("detect"),
            FileState::default()
        );

        fs::write(location.join("ref").join("extra.md"), b"x").expect("write extra file");
        fs::remove_file(location.join("SKILL.md")).expect("remove SKILL.md");
        assert_eq!(
            detect(&location, &files).expect("detect").flags(),
            "changed,missing"
        );
    }
}
