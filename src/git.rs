use std::borrow::Cow;
use std::cell::RefCell;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{self, Path, PathBuf};
use std::process::{Command, Output, Stdio};

use anyhow::{Context, Result, anyhow, bail};

use crate::state::{short, target_key};

/// Directory names that are never asset names; a snapshot skips them at any depth
const IGNORED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "__pycache__",
    ".venv",
    ".tox",
    ".mypy_cache",
    ".pytest_cache",
    ".gradle",
    ".next",
    ".idea",
    ".vs",
    ".vscode",
];

/// Error text for a ref on a folder source
pub const NO_REF_ERROR: &str =
    "a folder source has no ref; run git checkout in the folder to change the branch";

/// Scratch files of a snapshot, in the cache dir
const SNAPSHOT_INDEX: &str = "cadep-snapshot.index";
const SNAPSHOT_INDEX_INFO: &str = "cadep-snapshot.index-info";

/// Fixed identity and date: the same folder contents always give the same commit SHA
const SNAPSHOT_IDENTITY: [(&str, &str); 6] = [
    ("GIT_AUTHOR_NAME", "cadep"),
    ("GIT_AUTHOR_EMAIL", "cadep@localhost"),
    ("GIT_AUTHOR_DATE", "@0 +0000"),
    ("GIT_COMMITTER_NAME", "cadep"),
    ("GIT_COMMITTER_EMAIL", "cadep@localhost"),
    ("GIT_COMMITTER_DATE", "@0 +0000"),
];

thread_local! {
    /// (cache, folder URL, snapshot commit) of the folders that `ensure_commit` snapshotted again
    // ponytail: linear scan, one entry per source; folder edits during a run are not seen; use a
    // map if a run can use many folder sources
    static RESNAPSHOTS: RefCell<Vec<(PathBuf, String, String)>> = const { RefCell::new(Vec::new()) };
}

/// True when the stored source URL is an absolute filesystem path: a folder source, read as a
/// working tree and never as git history
pub fn is_dir_source(url: &str) -> bool {
    Path::new(url).is_absolute()
}

/// True when `path` is `folder` or inside it; both are canonical paths, compared by path
/// components (`/proj2` is not inside `/proj`), without case on Windows
pub fn is_inside(path: &Path, folder: &Path) -> bool {
    if cfg!(windows) {
        return Path::new(&path.to_string_lossy().to_lowercase())
            .starts_with(folder.to_string_lossy().to_lowercase());
    }
    path.starts_with(folder)
}

/// Expands `owner/repo` (one `/`, no `:`, not an existing local path) to its GitHub HTTPS URL;
/// makes an existing local directory its canonical absolute path (no `\\?\` prefix), because
/// `git -C <cache>` resolves a relative path from the cache dir; an existing local path that is
/// not a directory is an error; returns any other value unchanged
pub fn expand_shorthand(url: &str) -> Result<String> {
    let path = Path::new(url);
    if path.exists() {
        if !path.is_dir() {
            bail!("source path is not a directory: {url}");
        }
        let canonical =
            fs::canonicalize(path).with_context(|| format!("cannot resolve source path {url}"))?;
        let text = canonical
            .to_str()
            .with_context(|| format!("source path is not valid UTF-8: {}", canonical.display()))?;
        return target_key(Path::new(text));
    }
    let shorthand = matches!(url.split_once('/'),
        Some((owner, repo)) if !owner.is_empty() && !repo.is_empty() && !repo.contains('/'))
        && !url.contains(':');
    Ok(if shorthand {
        format!("https://github.com/{url}.git")
    } else {
        url.to_owned()
    })
}

/// True when the URLs name the same source: folder paths are equal ignoring trailing separators
/// (and the case on Windows); other URLs are equal after removing one trailing `/`, then a `.git`
/// suffix
pub fn same_url(a: &str, b: &str) -> bool {
    if is_dir_source(a) && is_dir_source(b) {
        let (a, b) = (
            a.trim_end_matches(path::is_separator),
            b.trim_end_matches(path::is_separator),
        );
        return if cfg!(windows) {
            a.to_lowercase() == b.to_lowercase()
        } else {
            a == b
        };
    }
    fn base(url: &str) -> &str {
        let url = url.strip_suffix('/').unwrap_or(url);
        url.strip_suffix(".git").unwrap_or(url)
    }
    base(a) == base(b)
}

/// Creates the bare cache repo with `gc.auto 0` (keeps old pinned commits) when it does not exist
pub fn ensure_cache(cache: &Path) -> Result<()> {
    // HEAD, not the dir: a dir left by a failed init is not a cache
    if cache.join("HEAD").is_file() {
        return Ok(());
    }
    fs::create_dir_all(cache)
        .with_context(|| format!("cannot create cache dir {}", cache.display()))?;
    git(cache, &["init", "--bare"])?;
    git(cache, &["config", "gc.auto", "0"])?;
    Ok(())
}

/// Fetches `git_ref` (remote HEAD when absent) into the cache and returns its commit SHA; a
/// folder source is snapshotted and has no ref
pub fn fetch(cache: &Path, url: &str, git_ref: Option<&str>) -> Result<String> {
    if is_dir_source(url) {
        if git_ref.is_some() {
            bail!(NO_REF_ERROR);
        }
        return snapshot(cache, Path::new(url));
    }
    git(
        cache,
        &[
            "fetch",
            "--depth",
            "1",
            "--",
            url,
            git_ref.unwrap_or("HEAD"),
        ],
    )?;
    // `^{commit}`: an annotated tag is an object of its own, which `FETCH_HEAD` names as it is
    let commit = git(cache, &["rev-parse", "FETCH_HEAD^{commit}"])?;
    Ok(object_name(&commit))
}

/// Makes `commit` present in the cache; fetches it from `url` only when absent; a folder source
/// is snapshotted again, once per run, which restores `commit` only when the folder is unchanged
pub fn ensure_commit(cache: &Path, url: &str, commit: &str) -> Result<()> {
    let object = format!("{commit}^{{commit}}");
    if run(cache, &["cat-file", "-e", &object])?.status.success() {
        return Ok(());
    }
    if is_dir_source(url) {
        if !resnapshot_matches(cache, url, commit)? {
            bail!(
                "snapshot {} of {url} is gone and the folder changed; run cadep repo fetch, then run cadep update --force or deploy again",
                short(commit)
            );
        }
        return Ok(());
    }
    git(cache, &["fetch", "--depth", "1", "--", url, commit])?;
    Ok(())
}

/// True when the snapshot of folder `url` is `commit`; the folder is walked only the first time
/// per cache in this process, a failed snapshot is not kept
fn resnapshot_matches(cache: &Path, url: &str, commit: &str) -> Result<bool> {
    let known = RESNAPSHOTS.with_borrow(|memo| {
        memo.iter()
            .find(|(memo_cache, memo_url, _)| memo_cache == cache && memo_url == url)
            .map(|(_, _, snapshot)| snapshot == commit)
    });
    if let Some(matches) = known {
        return Ok(matches);
    }
    let taken = snapshot(cache, Path::new(url))?;
    let matches = taken == commit;
    RESNAPSHOTS.with_borrow_mut(|memo| memo.push((cache.to_path_buf(), url.to_owned(), taken)));
    Ok(matches)
}

/// Commits the files of folder `dir` (a working tree, never git history) into the cache and
/// returns the full commit SHA; the commit has no parent, a fixed identity and a fixed date, so
/// equal contents give equal SHAs; symlinks and `IGNORED_DIRS` are skipped, bytes are stored
/// as they are, and `dir` is never written; fails when `dir` contains the cache, which the walk
/// would read
// ponytail: one git process per file (hash-object); batch with `hash-object --stdin-paths` if a
// large folder is slow
pub fn snapshot(cache: &Path, dir: &Path) -> Result<String> {
    let canonical_dir =
        fs::canonicalize(dir).with_context(|| format!("cannot read folder {}", dir.display()))?;
    let canonical_cache = fs::canonicalize(cache)
        .with_context(|| format!("cannot read cache {}", cache.display()))?;
    if is_inside(&canonical_cache, &canonical_dir) {
        bail!(
            "cannot snapshot {}: the source folder contains the cadep cache {}; use a source folder that does not contain it",
            dir.display(),
            cache.display()
        );
    }
    let mut index_info = Vec::new();
    add_files(cache, dir, "", &mut index_info)?;
    let index = cache.join(SNAPSHOT_INDEX);
    let index_info_file = cache.join(SNAPSHOT_INDEX_INFO);
    // a stale index would add its entries to this snapshot
    if index.exists() {
        fs::remove_file(&index).with_context(|| format!("cannot remove {}", index.display()))?;
    }
    fs::write(&index_info_file, &index_info)
        .with_context(|| format!("cannot write {}", index_info_file.display()))?;
    let commit = commit_index_info(cache, &index_info_file);
    // tidiness only: the next snapshot rewrites both files
    let _ = fs::remove_file(&index_info_file);
    let _ = fs::remove_file(&index);
    commit
}

/// Appends one index entry per regular file under `dir`; `prefix` is the `/`-terminated path of
/// `dir` in the snapshot
fn add_files(cache: &Path, dir: &Path, prefix: &str, index_info: &mut Vec<u8>) -> Result<()> {
    let entries =
        fs::read_dir(dir).with_context(|| format!("cannot read folder {}", dir.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| format!("cannot read folder {}", dir.display()))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .with_context(|| format!("cannot read {}", path.display()))?;
        if file_type.is_symlink() {
            continue;
        }
        let file_name = entry.file_name();
        let name = file_name
            .to_str()
            .with_context(|| format!("file name is not valid UTF-8: {}", path.to_string_lossy()))?;
        // a `.git` file (submodule or worktree marker) is skipped like the `.git` directory
        if file_type.is_dir() {
            if !IGNORED_DIRS.contains(&name) {
                add_files(cache, &path, &format!("{prefix}{name}/"), index_info)?;
            }
        } else if file_type.is_file() && name != ".git" {
            let metadata = entry
                .metadata()
                .with_context(|| format!("cannot read {}", path.display()))?;
            let blob = hash_file(cache, &path)?;
            write!(
                index_info,
                "{} {blob}\t{prefix}{name}\0",
                file_mode(&metadata)
            )?;
        }
    }
    Ok(())
}

/// Stores the bytes of `file` as a blob in the cache, without filters or line-ending conversion
fn hash_file(cache: &Path, file: &Path) -> Result<String> {
    let input = File::open(file).with_context(|| format!("cannot read {}", file.display()))?;
    let blob = git_with(
        cache,
        &["hash-object", "-w", "--no-filters", "--stdin"],
        |command| {
            command.stdin(Stdio::from(input));
        },
    )
    .with_context(|| format!("cannot snapshot {}", file.display()))?;
    Ok(object_name(&blob))
}

/// Commit of the tree that the entries in `index_info_file` describe; the temp index lives in the
/// cache dir, so the cache is the only place that is written
fn commit_index_info(cache: &Path, index_info_file: &Path) -> Result<String> {
    let input = File::open(index_info_file)
        .with_context(|| format!("cannot read {}", index_info_file.display()))?;
    // relative: `git -C <cache>` runs in the cache dir
    let use_index = |command: &mut Command| {
        command.env("GIT_INDEX_FILE", SNAPSHOT_INDEX);
    };
    git_with(cache, &["update-index", "-z", "--index-info"], |command| {
        use_index(command);
        command.stdin(Stdio::from(input));
    })?;
    let tree = object_name(&git_with(cache, &["write-tree"], use_index)?);
    let commit = git_with(
        cache,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit-tree",
            &tree,
            "-m",
            "cadep snapshot",
        ],
        |command| {
            command.envs(SNAPSHOT_IDENTITY);
        },
    )?;
    Ok(object_name(&commit))
}

/// Git mode of a file in the snapshot: executable when the owner execute bit is set
#[cfg(unix)]
fn file_mode(metadata: &fs::Metadata) -> &'static str {
    use std::os::unix::fs::PermissionsExt;
    if metadata.permissions().mode() & 0o100 != 0 {
        "100755"
    } else {
        "100644"
    }
}

/// Other platforms have no execute bit
#[cfg(not(unix))]
fn file_mode(_metadata: &fs::Metadata) -> &'static str {
    "100644"
}

/// Regular files (mode `100644` or `100755`) of one commit; other entries (symlinks,
/// submodules) are left out
#[derive(Debug, Default, PartialEq)]
pub struct Tree {
    /// (mode, path)
    pub files: Vec<(&'static str, String)>,
    /// Lossy form of the paths that are not valid UTF-8; such files cannot be read or written
    pub non_utf8: Vec<String>,
}

pub fn list_tree(cache: &Path, commit: &str) -> Result<Tree> {
    let listing = git(cache, &["ls-tree", "-r", "-z", commit])?;
    let mut tree = Tree::default();
    // entry: "<mode> <type> <object>\t<path>"; the record after the last NUL is empty
    for entry in listing.split(|&byte| byte == 0) {
        let Some(tab) = entry.iter().position(|&byte| byte == b'\t') else {
            continue;
        };
        let mode = match entry.get(..7) {
            Some(b"100644 ") => "100644",
            Some(b"100755 ") => "100755",
            _ => continue,
        };
        match String::from_utf8(entry[tab + 1..].to_vec()) {
            Ok(path) => tree.files.push((mode, path)),
            Err(e) => tree
                .non_utf8
                .push(String::from_utf8_lossy(e.as_bytes()).into_owned()),
        }
    }
    Ok(tree)
}

/// Returns the raw bytes of `path` at `commit`, without line-ending conversion
// ponytail: one git process per blob read (spec ceiling); use `cat-file --batch` if it is slow
pub fn read_blob(cache: &Path, commit: &str, path: &str) -> Result<Vec<u8>> {
    git(cache, &["cat-file", "blob", &format!("{commit}:{path}")])
}

/// Runs `git -C <cache> <args>` and returns stdout; a non-zero exit is an error with the stderr
/// text; the error leaves out `-C <cache>`, because the name of the cache holds the source URL
/// with its credentials
fn git(cache: &Path, args: &[&str]) -> Result<Vec<u8>> {
    git_with(cache, args, |_| ())
}

/// `git` where `setup` adds the environment or the stdin of the child
fn git_with(cache: &Path, args: &[&str], setup: impl FnOnce(&mut Command)) -> Result<Vec<u8>> {
    let output = run_with(cache, args, setup)?;
    if !output.status.success() {
        bail!(
            "git {} failed: {}",
            command_text(args),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

/// `args` joined for a message, without the credentials of URL arguments
fn command_text(args: &[&str]) -> String {
    args.iter()
        .map(|arg| redact(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `arg` without the `user[:password]@` part of its URL authority
fn redact(arg: &str) -> Cow<'_, str> {
    let Some((scheme, rest)) = arg.split_once("://") else {
        return Cow::Borrowed(arg);
    };
    let authority_end = rest.find('/').unwrap_or(rest.len());
    match rest[..authority_end].rfind('@') {
        Some(at) => Cow::Owned(format!("{scheme}://{}", &rest[at + 1..])),
        None => Cow::Borrowed(arg),
    }
}

/// Object name that git prints, without the line end
fn object_name(output: &[u8]) -> String {
    String::from_utf8_lossy(output).trim().to_owned()
}

fn run(cache: &Path, args: &[&str]) -> Result<Output> {
    run_with(cache, args, |_| ())
}

fn run_with(cache: &Path, args: &[&str], setup: impl FnOnce(&mut Command)) -> Result<Output> {
    let mut command = Command::new("git");
    command.arg("-C").arg(cache).args(args);
    setup(&mut command);
    command.output().map_err(|e| match e.kind() {
        ErrorKind::NotFound => anyhow!("git not found on PATH; install git and retry"),
        _ => anyhow!(e).context(format!("cannot run git {}", command_text(args))),
    })
}

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod fixture;

#[cfg(test)]
mod tests {
    use std::path::{MAIN_SEPARATOR, PathBuf};

    use tempfile::TempDir;

    use super::fixture::Source;
    use super::*;

    fn cache() -> (TempDir, PathBuf) {
        let dir = TempDir::new().expect("create cache temp dir");
        let cache = dir.path().join("source.git");
        ensure_cache(&cache).expect("ensure cache");
        (dir, cache)
    }

    #[test]
    fn fetch_list_and_read_match_the_source() {
        let source = Source::new();
        let files: &[(&str, &[u8])] = &[
            ("agents/a.md", b"line one\r\nline two\r\n"),
            ("skills/s/SKILL.md", b"lf only\n"),
            ("skills/s/run.sh", b"#!/bin/sh\n"),
        ];
        source.commit(files, &[]);
        source.git(&["update-index", "--chmod=+x", "skills/s/run.sh"]);
        let head = source.commit(&[], &[]);
        let (_dir, cache) = cache();
        ensure_cache(&cache).expect("second ensure_cache is a no-op");

        let commit = fetch(&cache, &source.url(), None).expect("fetch");
        assert_eq!(commit, head);
        let mut tree = list_tree(&cache, &commit).expect("list tree");
        tree.files.sort();
        assert_eq!(tree.non_utf8, Vec::<String>::new());
        assert_eq!(
            tree.files,
            [
                ("100644", "agents/a.md".to_owned()),
                ("100644", "skills/s/SKILL.md".to_owned()),
                ("100755", "skills/s/run.sh".to_owned()),
            ]
        );
        for (path, bytes) in files {
            assert_eq!(read_blob(&cache, &commit, path).expect("read blob"), *bytes);
        }
    }

    #[test]
    fn list_tree_leaves_out_symlinks() {
        let source = Source::new();
        source.commit(&[("a.md", b"text")], &[]);
        let blob = source.git(&["rev-parse", "HEAD:a.md"]);
        // an index entry only, so no symlink rights are needed on Windows
        let link = format!("120000,{},link", blob.trim());
        source.git(&["update-index", "--add", "--cacheinfo", &link]);
        source.git(&["commit", "-q", "-m", "link"]);
        let (_dir, cache) = cache();
        let commit = fetch(&cache, &source.url(), None).expect("fetch");
        let listing = git(&cache, &["ls-tree", &commit]).expect("ls-tree");
        assert!(String::from_utf8_lossy(&listing).contains("120000 blob"));

        let tree = list_tree(&cache, &commit).expect("list tree");
        assert_eq!(tree.files, [("100644", "a.md".to_owned())]);
    }

    #[test]
    fn ensure_commit_restores_an_old_commit_after_a_newer_fetch() {
        let source = Source::new();
        let old = source.commit(&[("a.md", b"old")], &[]);
        let new = source.commit(&[("b.md", b"new")], &["a.md"]);
        let (_dir, cache) = cache();
        assert_eq!(fetch(&cache, &source.url(), None).expect("fetch"), new);
        assert!(read_blob(&cache, &old, "a.md").is_err());

        ensure_commit(&cache, &source.url(), &old).expect("ensure old commit");
        assert_eq!(read_blob(&cache, &old, "a.md").expect("read old"), b"old");
        // present commit: no fetch, so a bad URL does not matter
        ensure_commit(&cache, "no-such-source", &new).expect("present commit is a no-op");
    }

    #[test]
    fn fetch_of_a_branch_ref_returns_the_branch_commit() {
        let source = Source::new();
        let branch_commit = source.commit(&[("a.md", b"1")], &[]);
        source.git(&["branch", "stable"]);
        let head = source.commit(&[("a.md", b"2")], &[]);
        let (_dir, cache) = cache();

        let fetched = fetch(&cache, &source.url(), Some("stable")).expect("fetch branch");
        assert_eq!(fetched, branch_commit);
        assert_eq!(
            fetch(&cache, &source.url(), None).expect("fetch head"),
            head
        );
    }

    #[test]
    fn failed_git_command_reports_stderr() {
        let (_dir, cache) = cache();
        // not a path of the cache dir or of a folder source: git gets the name as it is
        let missing = "no-such-source";
        let error = fetch(&cache, missing, None).expect_err("fetch of a missing source");
        let message = error.to_string();
        assert!(
            message.contains("fetch") && message.contains("failed: "),
            "{message}"
        );
        // the message ends with the stderr of the same command, whatever the language of git
        let output =
            run(&cache, &["fetch", "--depth", "1", "--", missing, "HEAD"]).expect("run git");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.trim().is_empty());
        assert!(message.ends_with(stderr.trim()), "{message}");
    }

    #[test]
    fn redact_removes_the_credentials_of_a_url() {
        for (arg, expected) in [
            ("https://user:TOKEN@host/o/r.git", "https://host/o/r.git"),
            ("https://TOKEN@host/o/r.git", "https://host/o/r.git"),
            ("https://user:p@ss@host/o/r.git", "https://host/o/r.git"),
            ("ssh://git@host:2222/o/r.git", "ssh://host:2222/o/r.git"),
            ("https://host", "https://host"),
            ("https://host/o/r@v1.git", "https://host/o/r@v1.git"),
            ("git@github.com:o/r.git", "git@github.com:o/r.git"),
            ("file:///srv/repo", "file:///srv/repo"),
            ("HEAD", "HEAD"),
        ] {
            assert_eq!(redact(arg), expected, "{arg}");
        }
    }

    #[test]
    fn shorthand_expands_only_owner_slash_repo() {
        for (url, expected) in [
            ("owner/repo", "https://github.com/owner/repo.git"),
            ("owner/repo/extra", "owner/repo/extra"),
            ("repo", "repo"),
            ("/repo", "/repo"),
            ("owner/", "owner/"),
            ("git@github.com:owner/repo", "git@github.com:owner/repo"),
            ("https://host/o/r.git", "https://host/o/r.git"),
        ] {
            assert_eq!(expand_shorthand(url).expect("expand"), expected, "{url}");
        }
    }

    #[test]
    fn same_url_ignores_a_trailing_slash_and_git_suffix() {
        let expanded = expand_shorthand("o/r").expect("expand");
        for url in [
            "https://github.com/o/r",
            "https://github.com/o/r/",
            "https://github.com/o/r.git",
        ] {
            assert!(same_url(&expanded, url), "{url}");
            assert!(same_url(url, &expanded), "{url}");
        }
        assert!(!same_url(&expanded, "https://github.com/o/other.git"));
        assert!(!same_url(&expanded, "https://github.com/o/r2"));
    }

    #[test]
    fn existing_local_directory_becomes_canonical_and_absolute() {
        // relative to the package root where cargo runs the tests
        let expanded = expand_shorthand("src").expect("expand local directory");
        assert!(Path::new(&expanded).is_absolute(), "{expanded}");
        assert!(!expanded.starts_with(r"\\?\"), "{expanded}");
        assert_eq!(
            fs::canonicalize(&expanded).expect("canonical expanded path"),
            fs::canonicalize("src").expect("canonical local path")
        );
    }

    #[test]
    fn is_inside_matches_the_folder_and_its_descendants() {
        let inside = |path: &str, folder: &str| is_inside(Path::new(path), Path::new(folder));
        assert!(inside("/proj", "/proj"));
        assert!(inside("/proj/x/y", "/proj"));
        assert!(inside("/proj", "/"));
        // a common string prefix is not a common folder
        assert!(!inside("/proj2/x", "/proj"));
        assert!(!inside("/proj", "/proj/x"));
        assert!(!inside("/other", "/proj"));
        // the case counts only on Windows
        assert_eq!(inside(r"C:\proj\X", r"c:\Proj"), cfg!(windows));
        assert!(!inside(r"c:\proj\x", r"C:\Proj2"));
    }

    #[cfg(windows)]
    #[test]
    fn same_url_and_is_inside_compare_unc_paths_without_case_and_trailing_separator() {
        let unc = r"\\server\share\dir";
        assert!(is_dir_source(unc));
        assert!(same_url(unc, r"\\SERVER\Share\Dir\"));
        assert!(!same_url(unc, r"\\server\share\dir2"));
        assert!(!same_url(unc, r"\\other\share\dir"));
        let inside = |path: &str, folder: &str| is_inside(Path::new(path), Path::new(folder));
        assert!(inside(r"\\server\share\dir", unc));
        assert!(inside(r"\\SERVER\share\Dir\x\y", unc));
        assert!(!inside(r"\\server\share\dir2\x", unc));
        assert!(!inside(r"\\other\share\dir\x", unc));
        // verbatim form: both sides are canonical paths
        let verbatim = r"\\?\UNC\server\share\dir";
        assert!(is_dir_source(verbatim));
        assert!(inside(r"\\?\UNC\server\share\Dir\x", verbatim));
        assert!(!inside(r"\\?\UNC\server\share\dir2", verbatim));
    }

    #[test]
    fn existing_local_file_is_not_a_source() {
        let error = expand_shorthand("src/git.rs").expect_err("expand local file");
        assert_eq!(
            error.to_string(),
            "source path is not a directory: src/git.rs"
        );
    }

    #[test]
    fn is_dir_source_is_true_only_for_an_absolute_path() {
        let absolute = if cfg!(windows) { r"C:\repo" } else { "/repo" };
        for (url, expected) in [
            (absolute, true),
            ("file:///tmp/repo", false),
            ("https://host/o/r.git", false),
            ("ssh://git@host/o/r.git", false),
            ("git@host:o/r.git", false),
            ("owner/repo", false),
            ("relative/dir", false),
        ] {
            assert_eq!(is_dir_source(url), expected, "{url}");
        }
    }

    #[test]
    fn same_url_compares_folder_paths_without_trailing_separators() {
        let dir = TempDir::new().expect("create folder temp dir");
        let folder = dir.path().to_str().expect("UTF-8 temp path");
        assert!(same_url(folder, folder));
        assert!(same_url(folder, &format!("{folder}{MAIN_SEPARATOR}")));
        assert!(same_url(&format!("{folder}{MAIN_SEPARATOR}"), folder));
        // no `.git` suffix rule: another folder
        assert!(!same_url(folder, &format!("{folder}.git")));
        assert!(!same_url(folder, &format!("{folder}2")));
        // the case counts only on Windows
        assert_eq!(same_url(folder, &folder.to_uppercase()), cfg!(windows));
        assert!(!same_url(folder, "https://host/o/r"));
    }

    /// Temp folder with `files` (path, bytes)
    fn folder(files: &[(&str, &[u8])]) -> TempDir {
        let dir = TempDir::new().expect("create folder temp dir");
        for (path, bytes) in files {
            write_file(dir.path(), path, bytes);
        }
        dir
    }

    fn write_file(root: &Path, path: &str, bytes: &[u8]) {
        let file = root.join(path);
        fs::create_dir_all(file.parent().expect("file has a parent")).expect("create dir");
        fs::write(file, bytes).expect("write file");
    }

    fn snapshot_tree(cache: &Path, folder: &Path) -> (String, Tree) {
        let commit = snapshot(cache, folder).expect("snapshot");
        let mut tree = list_tree(cache, &commit).expect("list tree");
        tree.files.sort();
        (commit, tree)
    }

    #[test]
    fn snapshot_is_deterministic_and_follows_the_contents() {
        let dir = folder(&[("agents/a.md", b"one"), ("skills/s/SKILL.md", b"two")]);
        let (_other_dir, other_cache) = cache();
        let (_cache_dir, cache) = cache();

        let first = snapshot(&cache, dir.path()).expect("snapshot");
        assert_eq!(first.len(), 40);
        assert_eq!(snapshot(&cache, dir.path()).expect("again"), first);
        assert_eq!(snapshot(&other_cache, dir.path()).expect("other"), first);
        assert_eq!(
            fetch(&cache, dir.path().to_str().expect("UTF-8"), None).expect("fetch"),
            first
        );
        let parents = git(&cache, &["rev-list", "--parents", "-n", "1", &first]).expect("rev-list");
        assert_eq!(String::from_utf8_lossy(&parents).trim(), first);

        write_file(dir.path(), "agents/a.md", b"edited");
        let second = snapshot(&cache, dir.path()).expect("snapshot after edit");
        assert_ne!(second, first);
        assert_eq!(
            read_blob(&cache, &second, "agents/a.md").expect("read"),
            b"edited"
        );
        assert_eq!(
            read_blob(&cache, &first, "agents/a.md").expect("read"),
            b"one"
        );
        // no scratch files are left in the cache
        assert!(!cache.join(SNAPSHOT_INDEX).exists());
        assert!(!cache.join(SNAPSHOT_INDEX_INFO).exists());
    }

    #[test]
    fn snapshot_keeps_the_bytes_of_every_file() {
        let bytes: &[u8] = b"line one\r\nline two\r\n\xff\x00";
        let dir = folder(&[("agents/a.md", bytes), ("skills/s/run.sh", b"#!/bin/sh\n")]);
        let (_cache_dir, cache) = cache();
        // a git config that converts line endings must not matter
        let config = cache.join("config");
        let mut text = fs::read_to_string(&config).expect("read cache config");
        text.push_str("[core]\n\tautocrlf = true\n");
        fs::write(&config, text).expect("write cache config");

        let (commit, tree) = snapshot_tree(&cache, dir.path());
        assert_eq!(
            tree.files,
            [
                ("100644", "agents/a.md".to_owned()),
                ("100644", "skills/s/run.sh".to_owned()),
            ]
        );
        assert_eq!(
            read_blob(&cache, &commit, "agents/a.md").expect("read"),
            bytes
        );
    }

    #[test]
    fn snapshot_skips_ignored_directories_at_any_depth() {
        let dir = folder(&[
            ("agents/a.md", b"a"),
            ("node_modules/pkg/x.md", b"x"),
            (".git/config", b"x"),
            ("skills/s/SKILL.md", b"s"),
            ("skills/s/node_modules/pkg/y.md", b"y"),
            ("skills/s/.git/HEAD", b"y"),
            ("skills/s/.vscode/settings.json", b"y"),
            // names that can be asset names are kept
            ("skills/s/build/z.md", b"z"),
        ]);
        let (_cache_dir, cache) = cache();

        let (_, tree) = snapshot_tree(&cache, dir.path());
        let paths: Vec<&str> = tree.files.iter().map(|(_, path)| path.as_str()).collect();
        assert_eq!(
            paths,
            ["agents/a.md", "skills/s/SKILL.md", "skills/s/build/z.md"]
        );
    }

    #[test]
    fn snapshot_reads_the_working_tree_of_a_git_repo() {
        let source = Source::new();
        source.commit(&[("a.md", b"committed")], &[]);
        write_file(Path::new(&source.path()), "a.md", b"edited, not committed");
        write_file(Path::new(&source.path()), "b.md", b"untracked");
        let (_dir, cache) = cache();

        let (commit, tree) = snapshot_tree(&cache, Path::new(&source.path()));
        assert_eq!(tree.files.len(), 2);
        assert_eq!(
            read_blob(&cache, &commit, "a.md").expect("read"),
            b"edited, not committed"
        );
    }

    #[test]
    fn snapshot_of_an_empty_folder_is_an_empty_tree() {
        let dir = folder(&[]);
        let (_cache_dir, cache) = cache();

        let (commit, tree) = snapshot_tree(&cache, dir.path());
        assert_eq!(tree, Tree::default());
        assert_eq!(commit.len(), 40);
    }

    #[test]
    fn snapshot_of_a_missing_folder_or_a_file_fails() {
        let dir = folder(&[("a.md", b"a")]);
        let (_cache_dir, cache) = cache();

        let missing = dir.path().join("missing");
        let error = snapshot(&cache, &missing).expect_err("missing folder");
        assert!(
            error
                .to_string()
                .starts_with(&format!("cannot read folder {}", missing.display())),
            "{error}"
        );
        assert!(snapshot(&cache, &dir.path().join("a.md")).is_err());
    }

    #[test]
    fn snapshot_skips_a_dot_git_file() {
        // a submodule or worktree marker is a file named `.git`
        let dir = folder(&[
            ("skills/s/SKILL.md", b"s"),
            ("skills/s/.git", b"gitdir: ../../.git/modules/s\n"),
        ]);
        let (_cache_dir, cache) = cache();

        let (_, tree) = snapshot_tree(&cache, dir.path());
        assert_eq!(tree.files, [("100644", "skills/s/SKILL.md".to_owned())]);
        // not even stored as a blob
        let marker = git(
            &cache,
            &[
                "hash-object",
                "--no-filters",
                &dir.path().join("skills/s/.git").to_string_lossy(),
            ],
        )
        .expect("hash marker");
        let missing = run(&cache, &["cat-file", "-e", &object_name(&marker)]).expect("cat-file");
        assert!(!missing.status.success());
    }

    #[test]
    fn snapshot_refuses_a_folder_that_contains_the_cache() {
        let dir = folder(&[("a.md", b"a")]);
        let cache = dir.path().join("cache").join("source.git");
        ensure_cache(&cache).expect("ensure cache");

        let error = snapshot(&cache, dir.path()).expect_err("cache inside the folder");
        assert_eq!(
            error.to_string(),
            format!(
                "cannot snapshot {}: the source folder contains the cadep cache {}; use a source folder that does not contain it",
                dir.path().display(),
                cache.display()
            )
        );
        // no object was written: a fresh cache holds only `info` and `pack`
        let mut objects: Vec<_> = fs::read_dir(cache.join("objects"))
            .expect("read objects")
            .map(|entry| entry.expect("dir entry").file_name())
            .collect();
        objects.sort();
        assert_eq!(objects, ["info", "pack"]);
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_skips_symlinks() {
        let dir = folder(&[("a.md", b"a"), ("real/b.md", b"b")]);
        std::os::unix::fs::symlink("a.md", dir.path().join("link.md")).expect("file symlink");
        std::os::unix::fs::symlink("real", dir.path().join("linked")).expect("dir symlink");
        let (_cache_dir, cache) = cache();

        let (_, tree) = snapshot_tree(&cache, dir.path());
        assert_eq!(
            tree.files,
            [
                ("100644", "a.md".to_owned()),
                ("100644", "real/b.md".to_owned()),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_keeps_the_exec_bit() {
        use std::os::unix::fs::PermissionsExt;
        let dir = folder(&[("run.sh", b"#!/bin/sh\n"), ("a.md", b"a")]);
        fs::set_permissions(dir.path().join("run.sh"), fs::Permissions::from_mode(0o755))
            .expect("set permissions");
        let (_cache_dir, cache) = cache();

        let (_, tree) = snapshot_tree(&cache, dir.path());
        assert_eq!(
            tree.files,
            [
                ("100644", "a.md".to_owned()),
                ("100755", "run.sh".to_owned()),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_fails_on_a_file_name_that_is_not_utf8() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let dir = folder(&[("a.md", b"a")]);
        let bad = dir.path().join(OsStr::from_bytes(b"bad\xff.md"));
        fs::write(&bad, b"x").expect("write file");
        let (_cache_dir, cache) = cache();

        let error = snapshot(&cache, dir.path()).expect_err("non-UTF-8 name");
        assert_eq!(
            error.to_string(),
            format!("file name is not valid UTF-8: {}", bad.to_string_lossy())
        );
    }

    #[test]
    fn ensure_commit_restores_an_identical_folder_snapshot() {
        let dir = folder(&[("a.md", b"old")]);
        let url = dir.path().to_str().expect("UTF-8 temp path");
        let (_first_dir, first_cache) = cache();
        let commit = fetch(&first_cache, url, None).expect("fetch folder");
        let (_second_dir, second_cache) = cache();
        assert!(read_blob(&second_cache, &commit, "a.md").is_err());

        ensure_commit(&second_cache, url, &commit).expect("restore snapshot");
        assert_eq!(
            read_blob(&second_cache, &commit, "a.md").expect("read"),
            b"old"
        );
        // present commit: the folder is not read again
        write_file(dir.path(), "a.md", b"new");
        ensure_commit(&second_cache, url, &commit).expect("present commit is a no-op");
    }

    #[test]
    fn ensure_commit_fails_when_the_folder_changed() {
        let dir = folder(&[("a.md", b"old")]);
        let url = dir.path().to_str().expect("UTF-8 temp path");
        let (_first_dir, first_cache) = cache();
        let commit = fetch(&first_cache, url, None).expect("fetch folder");
        write_file(dir.path(), "a.md", b"new");
        let (_second_dir, second_cache) = cache();

        let error = ensure_commit(&second_cache, url, &commit).expect_err("changed folder");
        assert_eq!(
            error.to_string(),
            format!(
                "snapshot {} of {url} is gone and the folder changed; run cadep repo fetch, then run cadep update --force or deploy again",
                &commit[..7]
            )
        );
    }

    #[test]
    fn ensure_commit_walks_a_folder_once_per_run_after_a_lost_cache() {
        let dir = folder(&[("a.md", b"old")]);
        let url = dir.path().to_str().expect("UTF-8 temp path");
        let (_first_dir, first_cache) = cache();
        let commit = fetch(&first_cache, url, None).expect("fetch folder");
        write_file(dir.path(), "a.md", b"new");
        let (_second_dir, second_cache) = cache();
        ensure_commit(&second_cache, url, &commit).expect_err("changed folder");

        // the folder is back to its old contents, but the walk of the first call is reused
        write_file(dir.path(), "a.md", b"old");
        ensure_commit(&second_cache, url, &commit).expect_err("memo of the first walk");
        // another cache has its own walk
        let (_third_dir, third_cache) = cache();
        ensure_commit(&third_cache, url, &commit).expect("fresh walk of the old contents");
    }

    #[test]
    fn ensure_commit_does_not_keep_a_failed_snapshot() {
        let dir = folder(&[("a.md", b"old")]);
        let url = dir.path().to_str().expect("UTF-8 temp path");
        let (_first_dir, first_cache) = cache();
        let commit = fetch(&first_cache, url, None).expect("fetch folder");
        fs::remove_file(dir.path().join("a.md")).expect("remove file");
        fs::remove_dir(dir.path()).expect("remove folder");
        let (_second_dir, second_cache) = cache();
        ensure_commit(&second_cache, url, &commit).expect_err("missing folder");

        fs::create_dir(dir.path()).expect("create folder");
        write_file(dir.path(), "a.md", b"old");
        ensure_commit(&second_cache, url, &commit).expect("folder is back");
    }

    #[test]
    fn fetch_of_a_folder_source_with_a_ref_fails() {
        let dir = folder(&[("a.md", b"a")]);
        let url = dir.path().to_str().expect("UTF-8 temp path");
        let (_cache_dir, cache) = cache();

        let error = fetch(&cache, url, Some("stable")).expect_err("ref on a folder source");
        assert_eq!(
            error.to_string(),
            "a folder source has no ref; run git checkout in the folder to change the branch"
        );
    }
}
