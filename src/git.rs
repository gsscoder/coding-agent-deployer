use std::borrow::Cow;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Output};

use anyhow::{Context, Result, anyhow, bail};

/// Expands `owner/repo` (one `/`, no `:`, not an existing local path) to its GitHub HTTPS URL;
/// makes an existing local path absolute, because `git -C <cache>` resolves a relative path from
/// the cache dir; returns any other value unchanged
pub fn expand_shorthand(url: &str) -> Result<String> {
    let path = Path::new(url);
    if path.exists() {
        let absolute = std::path::absolute(path)
            .with_context(|| format!("cannot resolve source path {url}"))?;
        return absolute
            .to_str()
            .map(str::to_owned)
            .with_context(|| format!("source path is not valid UTF-8: {}", absolute.display()));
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

/// True when the URLs name the same repository: equal after removing one trailing `/`, then a
/// `.git` suffix
pub fn same_url(a: &str, b: &str) -> bool {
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

/// Fetches `git_ref` (remote HEAD when absent) into the cache and returns its commit SHA
pub fn fetch(cache: &Path, url: &str, git_ref: Option<&str>) -> Result<String> {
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
    Ok(String::from_utf8_lossy(&commit).trim().to_owned())
}

/// Makes `commit` present in the cache; fetches it from `url` only when absent
pub fn ensure_commit(cache: &Path, url: &str, commit: &str) -> Result<()> {
    let object = format!("{commit}^{{commit}}");
    if run(cache, &["cat-file", "-e", &object])?.status.success() {
        return Ok(());
    }
    git(cache, &["fetch", "--depth", "1", "--", url, commit])?;
    Ok(())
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
    let output = run(cache, args)?;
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

fn run(cache: &Path, args: &[&str]) -> Result<Output> {
    Command::new("git")
        .arg("-C")
        .arg(cache)
        .args(args)
        .output()
        .map_err(|e| match e.kind() {
            ErrorKind::NotFound => anyhow!("git not found on PATH; install git and retry"),
            _ => anyhow!(e).context(format!("cannot run git {}", command_text(args))),
        })
}

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod fixture;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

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
        let (dir, cache) = cache();
        let missing = dir.path().join("missing").to_string_lossy().into_owned();
        let error = fetch(&cache, &missing, None).expect_err("fetch of a missing source");
        let message = error.to_string();
        assert!(
            message.contains("fetch") && message.contains("failed: "),
            "{message}"
        );
        // the message ends with the stderr of the same command, whatever the language of git
        let output =
            run(&cache, &["fetch", "--depth", "1", "--", &missing, "HEAD"]).expect("run git");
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
    fn existing_local_path_becomes_absolute() {
        // relative to the package root where cargo runs the tests
        let expanded = expand_shorthand("src/git.rs").expect("expand local path");
        assert!(Path::new(&expanded).is_absolute(), "{expanded}");
        assert_eq!(
            fs::canonicalize(&expanded).expect("canonical expanded path"),
            fs::canonicalize("src/git.rs").expect("canonical local path")
        );
    }
}
