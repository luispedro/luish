//! Git plugins (DEVELOPING.md): fetching with `git`, and the files of each
//! commit:
//!
//! - `$XDG_CACHE_HOME/luish/plugins/git/REPO-HASH/` (by default in
//!   `~/.cache`): a bare repository per URL, fetched into shallowly. Only
//!   `plugin sync`, `plugin update` and `plugin fetch` use it, so it can be
//!   removed;
//! - `$XDG_DATA_HOME/luish/plugins/src/REPO-HASH/COMMIT/` (by default in
//!   `~/.local/share`): the files of one commit, from `git archive`,
//!   renamed into place once complete, so a directory that exists is
//!   complete. Startup needs these (`plugin fetch` puts the newest commits
//!   here before `plugin update` locks them).
//!
//! Only `plugin sync`, `plugin update`, `plugin fetch` and `plugin check` (which only runs
//! `git ls-remote`) come here. Startup only looks for the directories of the
//! locked commits, and never runs git.

use super::package::GitRef;
use crate::interactive::to_path;
use crate::shell::Shell;
use crate::sys;

/// Where plugins fetched with git are kept.
pub fn data_dir(sh: &Shell) -> Option<Vec<u8>> {
    let mut d = crate::startcache::xdg_dir(sh, b"XDG_DATA_HOME", b"/.local/share")?;
    d.extend_from_slice(b"/luish/plugins");
    Some(d)
}

/// Where the bare repositories are kept (they can be fetched again).
fn git_dir(sh: &Shell) -> Result<Vec<u8>, String> {
    let mut d = crate::startcache::cache_dir(sh).ok_or("cannot find the cache directory (HOME is not set)")?;
    d.extend_from_slice(b"/plugins/git");
    Ok(d)
}

const DATA_README: &[u8] = b"This directory holds the plugins that luish, the shell, fetched with git:
src/REPO-HASH/COMMIT/ has the files of one commit of a repository.

luish loads plugins from here when it starts, without fetching. If this
directory is removed, run `plugin sync` in luish to fetch them again.
";

/// `REPO-HASH`, which names the directories of a repository: the last part
/// of its URL, and a hash of the URL (FNV-1a, which doesn't change with the
/// version of Rust).
fn repo_key(url: &str) -> String {
    let base = url.trim_end_matches('/');
    let base = base.strip_suffix(".git").unwrap_or(base);
    let base: String = base
        .rsplit(['/', ':'])
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c))
        .collect();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in url.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let base = if base.is_empty() || base.starts_with('.') {
        "repo"
    } else {
        &base
    };
    format!("{base}-{h:016x}")
}

/// The directory with the files of `commit` of the repository at `url`.
pub fn checkout(data: &[u8], url: &str, commit: &str) -> Vec<u8> {
    [data, b"/src/", repo_key(url).as_bytes(), b"/", commit.as_bytes()].concat()
}

/// Whether `url` is a safe git repository URL (no leading `-`, control
/// characters, or dangerous git helper transports).
pub fn valid_url(url: &str) -> bool {
    !url.is_empty()
        && !url.starts_with('-')
        && !url.chars().any(|c| c.is_control())
        && !url.starts_with("ext::")
        && !url.starts_with("fd::")
}

/// Whether `r` is a safe git branch or tag name (no leading `-`, refspec
/// separator `:`, whitespace, control characters, `..`, or `@{`).
pub fn valid_ref(r: &str) -> bool {
    !r.is_empty()
        && !r.starts_with('-')
        && !r.chars().any(|c| c.is_control() || c.is_ascii_whitespace())
        && !r.contains(':')
        && !r.contains("..")
        && !r.contains("@{")
}

/// Whether `s` is a safe relative subdirectory inside a source checkout.
pub fn valid_subdir(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('/')
        && !s.contains('\0')
        && !s.split('/').any(|c| c == ".." || c == "." || c.is_empty())
}

/// Runs git in the repository `dir`, and gives its output. Its errors go to
/// the shell's standard error. Executed directly without shell parsing so
/// user aliases cannot interfere and non-UTF-8 paths are preserved.
fn git_bytes(sh: &mut Shell, dir: &[u8], args: &[&[u8]]) -> Result<Vec<u8>, String> {
    let mut argv: Vec<Vec<u8>> = Vec::with_capacity(args.len() + 3);
    argv.push(b"git".to_vec());
    argv.push(b"-C".to_vec());
    argv.push(dir.to_vec());
    argv.extend(args.iter().map(|a| a.to_vec()));
    // No prompt for a password: a mistyped repository on GitHub asks for
    // one. Credential helpers still work.
    match super::capture_argv_env(sh, &argv, &[(b"GIT_TERMINAL_PROMPT", b"0")], super::Stderr::Inherit) {
        Ok((0, out, _)) => Ok(out),
        Ok((s, _, _)) if s == 128 + libc::SIGINT => Err("interrupted".into()),
        Ok((s, _, _)) => Err(format!("git {} failed (status {s})", String::from_utf8_lossy(args[0]))),
        Err(e) => Err(e.into()),
    }
}

fn git(sh: &mut Shell, dir: &[u8], args: &[&str]) -> Result<Vec<u8>, String> {
    let bytes: Vec<&[u8]> = args.iter().map(|a| a.as_bytes()).collect();
    git_bytes(sh, dir, &bytes)
}

/// Exclusive `flock` on a bare repo's lock file so concurrent `plugin sync`,
/// `plugin fetch` and `auto-fetch` cannot race on `FETCH_HEAD`.
struct RepoLock(i32);

impl RepoLock {
    fn acquire(dir: &[u8]) -> Option<RepoLock> {
        let lock = [dir, b"/.luish.lock"].concat();
        let fd = sys::open(&lock, libc::O_RDWR | libc::O_CREAT | libc::O_CLOEXEC, 0o600).ok()?;
        loop {
            // SAFETY: blocking flock on an fd we own.
            if unsafe { libc::flock(fd, libc::LOCK_EX) } == 0 {
                return Some(RepoLock(fd));
            }
            if sys::errno() != libc::EINTR {
                sys::close(fd);
                return None;
            }
        }
    }
}

impl Drop for RepoLock {
    fn drop(&mut self) {
        sys::close(self.0);
    }
}

/// The bare repository for `url`, created if it doesn't exist.
fn repository(sh: &mut Shell, url: &str) -> Result<Vec<u8>, String> {
    let dir = [git_dir(sh)?.as_slice(), b"/", repo_key(url).as_bytes()].concat();
    if !sys::is_dir(&dir) {
        std::fs::create_dir_all(to_path(&dir)).map_err(|e| format!("cannot create {}: {e}", show(&dir)))?;
        if let Some(cache) = crate::startcache::cache_dir(sh) {
            crate::startcache::mark_cache_dir(&to_path(&cache));
        }
        git(sh, &dir, &["init", "-q", "--bare"])?;
    }
    Ok(dir)
}

/// What to fetch for `at`.
fn refspec(at: &GitRef) -> String {
    match at {
        GitRef::Head => "HEAD".into(),
        GitRef::Branch(b) => format!("refs/heads/{b}"),
        GitRef::Tag(t) => format!("refs/tags/{t}"),
        GitRef::Rev(r) => r.clone(),
        // (Turned into its tag by `concrete` first.)
        GitRef::Release(_) => "HEAD".into(),
    }
}

/// The tag that `release = "luish"` takes at `url` for luish `minor`
/// (`X.Y`), with its commit: of the tags `vX.Y` and `vX.Y.N` (only digits),
/// the newest whose `X.Y` isn't newer than `minor`.
pub fn release_tag(sh: &mut Shell, url: &str, minor: &str) -> Result<(String, String), String> {
    if !valid_url(url) {
        return Err(format!("bad git URL {url:?}"));
    }
    let out = git(sh, b"/", &["ls-remote", "--tags", "--", url, "refs/tags/v*"])?;
    newest_release(&String::from_utf8_lossy(&out), minor).ok_or_else(|| {
        format!("no release for luish {minor} at {url} (a tag v{minor} or v{minor}.N, or for an older luish)")
    })
}

/// [`release_tag`] on the output of `git ls-remote --tags`.
fn newest_release(out: &str, minor: &str) -> Option<(String, String)> {
    let version = |v: &str| match v.split('.').count() {
        2 | 3 if !v.contains('-') => super::package::parse_version(v),
        _ => None,
    };
    let max = version(minor)?;
    let mut best: Option<([u64; 3], &str, &str)> = None;
    for line in out.lines() {
        let Some((commit, r)) = line.split_once('\t') else {
            continue;
        };
        let (tag, peeled) = match r.strip_suffix("^{}") {
            Some(t) => (t, true),
            None => (r, false),
        };
        let Some(v) = tag.strip_prefix("refs/tags/v").and_then(version) else {
            continue;
        };
        if !is_hash(commit) || v[..2] > max[..2] {
            continue;
        }
        let tag = &tag["refs/tags/".len()..];
        match &mut best {
            // An annotated tag's commit is on its peeled line.
            Some((bv, bt, bc)) if *bv == v && *bt == tag => {
                if peeled {
                    *bc = commit;
                }
            }
            Some((bv, _, _)) if *bv >= v => {}
            _ => best = Some((v, tag, commit)),
        }
    }
    best.map(|(_, t, c)| (t.to_string(), c.to_string()))
}

/// `at`, with `release` turned into its tag.
fn concrete(sh: &mut Shell, url: &str, at: &GitRef) -> Result<GitRef, String> {
    match at {
        GitRef::Release(minor) => Ok(GitRef::Tag(release_tag(sh, url, minor)?.0)),
        at => Ok(at.clone()),
    }
}

/// Fetches the newest commit of `at` (a branch, a tag, a release, `HEAD`) from `url`,
/// and gives its hash.
pub fn resolve(sh: &mut Shell, url: &str, at: &GitRef) -> Result<String, String> {
    if !valid_url(url) {
        return Err(format!("bad git URL {url:?}"));
    }
    let at = &concrete(sh, url, at)?;
    let dir = repository(sh, url)?;
    let _lock = RepoLock::acquire(&dir);
    git(
        sh,
        &dir,
        &["fetch", "-q", "--no-tags", "--depth", "1", "--", url, &refspec(at)],
    )?;
    let out = git(sh, &dir, &["rev-parse", "--verify", "-q", "FETCH_HEAD^{commit}"])?;
    let commit = String::from_utf8_lossy(&out).trim().to_string();
    match is_hash(&commit) {
        true => Ok(commit),
        false => Err(format!("git rev-parse gave {commit:?}")),
    }
}

/// The newest commit of `at` (a branch, a tag, a release, `HEAD`) at `url`, from `git
/// ls-remote`, which neither fetches nor needs the bare repository.
pub fn remote_commit(sh: &mut Shell, url: &str, at: &GitRef) -> Result<String, String> {
    if !valid_url(url) {
        return Err(format!("bad git URL {url:?}"));
    }
    if let GitRef::Release(minor) = at {
        return Ok(release_tag(sh, url, minor)?.1);
    }
    let name = refspec(at);
    let peeled = format!("{name}^{{}}");
    let out = git(sh, b"/", &["ls-remote", "--", url, &name, &peeled])?;
    let out = String::from_utf8_lossy(&out);
    let find = |want: &str| {
        out.lines().find_map(|l| match l.split_once('\t') {
            Some((commit, r)) if r == want && is_hash(commit) => Some(commit.to_string()),
            _ => None,
        })
    };
    // An annotated tag's commit is on the peeled line.
    find(&peeled)
        .or_else(|| find(&name))
        .ok_or_else(|| format!("no {name} at {url}"))
}

/// Whether `s` is a full commit hash.
pub fn is_hash(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

/// Makes sure the files of `commit` are in [`checkout`], fetching the
/// commit if the repository doesn't have it: the commit itself (which not
/// all servers allow), else all of `at`.
pub fn extract(sh: &mut Shell, data: &[u8], url: &str, at: &GitRef, commit: &str) -> Result<(), String> {
    let dest = checkout(data, url, commit);
    if sys::is_dir(&dest) {
        return Ok(());
    }
    if !valid_url(url) {
        return Err(format!("bad git URL {url:?}"));
    }
    let dir = repository(sh, url)?;
    let _lock = RepoLock::acquire(&dir);
    let object = format!("{commit}^{{commit}}");
    // Not `cat-file -e`, which prints an error for a missing commit.
    let have = |sh: &mut Shell| git(sh, &dir, &["rev-parse", "-q", "--verify", &object]).is_ok();
    if !have(sh) {
        let fetched = git(
            sh,
            &dir,
            &["fetch", "-q", "--no-tags", "--depth", "1", "--", url, commit],
        );
        if fetched.is_err() || !have(sh) {
            let at = concrete(sh, url, at)?;
            git(sh, &dir, &["fetch", "-q", "--no-tags", "--", url, &refspec(&at)])?;
        }
        if !have(sh) {
            return Err(format!("{url} has no commit {commit}"));
        }
    }
    let parent = &dest[..dest.iter().rposition(|&c| c == b'/').unwrap_or(0)];
    let tmp = [
        parent,
        b"/.",
        commit.as_bytes(),
        b".",
        sys::getpid().to_string().as_bytes(),
    ]
    .concat();
    let _ = std::fs::remove_dir_all(to_path(&tmp));
    std::fs::create_dir_all(to_path(&tmp)).map_err(|e| format!("cannot create {}: {e}", show(&tmp)))?;
    let readme = [data, b"/README"].concat();
    if !to_path(&readme).exists() {
        let _ = std::fs::write(to_path(&readme), DATA_README);
    }
    let tar = [tmp.as_slice(), b"/.archive.tar"].concat();
    let r = git_bytes(
        sh,
        &dir,
        &[b"archive", b"--format=tar", b"-o", &tar, commit.as_bytes(), b"--"],
    )
    .and_then(|_| {
        let argv = [
            b"tar".to_vec(),
            b"-x".to_vec(),
            b"-f".to_vec(),
            tar.clone(),
            b"-C".to_vec(),
            tmp.clone(),
        ];
        match super::capture_argv_env(sh, &argv, &[], super::Stderr::Inherit) {
            Ok((0, _, _)) => Ok(()),
            _ => Err(format!("cannot extract {commit} of {url}")),
        }
    })
    .and_then(|_| {
        let _ = std::fs::remove_file(to_path(&tar));
        check_symlinks(&tmp).map_err(|bad| format!("{commit} of {url}: symlink outside repository: {bad}"))?;
        // Another shell may have got there first, which is as good.
        match std::fs::rename(to_path(&tmp), to_path(&dest)) {
            Err(_) if sys::is_dir(&dest) => Ok(()),
            r => r.map_err(|e| format!("cannot create {}: {e}", show(&dest))),
        }
    });
    if r.is_err() {
        let _ = std::fs::remove_dir_all(to_path(&tmp));
    }
    r
}

/// Rejects any symbolic link under `root` whose target escapes `root`
/// (either lexically or after resolving intermediate symlinks).
fn check_symlinks(root: &[u8]) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let canon_root = std::fs::canonicalize(to_path(root)).map_err(|e| e.to_string())?;
    let canon_bytes = canon_root.as_os_str().as_bytes().to_vec();
    let mut stack = vec![canon_root.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            let path = entry.path();
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_symlink() {
                let target = std::fs::read_link(&path).map_err(|e| e.to_string())?;
                let tb = target.as_os_str().as_bytes();
                let rel = path.strip_prefix(&canon_root).unwrap_or(&path);
                let bad = || rel.to_string_lossy().into_owned();
                if tb.starts_with(b"/") {
                    return Err(bad());
                }
                let parent = path.parent().unwrap_or(&canon_root).as_os_str().as_bytes();
                let joined = [parent, b"/", tb].concat();
                let lex = crate::builtins::cd::canonicalize(&joined);
                let inside = |p: &[u8]| {
                    p == canon_bytes.as_slice()
                        || (p.starts_with(&canon_bytes) && p.get(canon_bytes.len()) == Some(&b'/'))
                };
                if !inside(&lex) {
                    return Err(bad());
                }
                if let Ok(real) = std::fs::canonicalize(&path)
                    && !inside(real.as_os_str().as_bytes())
                {
                    return Err(bad());
                }
            }
        }
    }
    Ok(())
}

fn show(p: &[u8]) -> String {
    String::from_utf8_lossy(p).into_owned()
}

#[cfg(test)]
mod tests {
    use super::{check_symlinks, is_hash, newest_release, repo_key, valid_ref, valid_subdir, valid_url};

    #[test]
    fn keys() {
        let k = repo_key("https://github.com/luispedro/luish.git");
        assert!(k.starts_with("luish-") && k.len() == "luish-".len() + 16, "{k}");
        assert_ne!(k, repo_key("https://github.com/other/luish.git"));
        assert!(repo_key("file:///tmp/x/").starts_with("x-"));
        assert!(repo_key("git@host:a/b.git").starts_with("b-"));
        assert!(repo_key("/").starts_with("repo-"));
        assert!(repo_key("file:///tmp/..").starts_with("repo-"));
    }

    #[test]
    fn releases() {
        let (a, b, c, d) = ("a".repeat(40), "b".repeat(40), "c".repeat(40), "d".repeat(40));
        let out = format!(
            "{a}\trefs/tags/v0.6.2\n{b}\trefs/tags/v0.7\n{c}\trefs/tags/v0.7.1\n{d}\trefs/tags/v0.7.1^{{}}\n\
             {a}\trefs/tags/v0.8.0\n{a}\trefs/tags/v0.7.9-rc1\n{a}\trefs/tags/v0.7.x\n{a}\trefs/tags/v1\n"
        );
        let got = |minor| newest_release(&out, minor);
        // The newest for 0.7, with an annotated tag's commit.
        assert_eq!(got("0.7"), Some(("v0.7.1".into(), d.clone())));
        // An older one when there is none for this version.
        assert_eq!(got("0.6"), Some(("v0.6.2".into(), a.clone())));
        assert_eq!(got("0.9"), Some(("v0.8.0".into(), a.clone())));
        assert_eq!(got("0.5"), None);
        assert_eq!(
            newest_release(&format!("{b}\trefs/tags/v0.7\n"), "0.7"),
            Some(("v0.7".into(), b))
        );
    }

    #[test]
    fn hashes() {
        assert!(is_hash("0123456789abcdef0123456789abcdef01234567"));
        assert!(!is_hash("0123456789ABCDEF0123456789abcdef01234567"));
        assert!(!is_hash("abc"));
    }

    #[test]
    fn validation() {
        assert!(valid_url("https://github.com/luispedro/luish.git"));
        assert!(valid_url("git@github.com:luispedro/luish.git"));
        assert!(valid_url("file:///tmp/repo"));
        assert!(!valid_url(""));
        assert!(!valid_url("--upload-pack=sh://x"));
        assert!(!valid_url("ext::sh -c id"));
        assert!(!valid_url("fd::3"));
        assert!(!valid_url("https://a\nb"));

        assert!(valid_ref("main"));
        assert!(valid_ref("v0.8.0"));
        assert!(valid_ref("feature/foo-1"));
        assert!(!valid_ref(""));
        assert!(!valid_ref("-flag"));
        assert!(!valid_ref("a:refs/heads/b"));
        assert!(!valid_ref("a..b"));
        assert!(!valid_ref("a@{0}"));

        assert!(valid_subdir("plugins/git"));
        assert!(!valid_subdir(""));
        assert!(!valid_subdir("/etc"));
        assert!(!valid_subdir("../escape"));
        assert!(!valid_subdir("a/../b"));
        assert!(!valid_subdir("a//b"));
    }

    #[test]
    fn symlink_confinement() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::symlink;
        let base = std::env::temp_dir().join(format!("luish-sym-test-{}", crate::sys::getpid()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("sub")).unwrap();
        std::fs::write(base.join("file"), b"ok").unwrap();
        // Relative symlink inside the repo is allowed.
        symlink("../file", base.join("sub/good")).unwrap();
        assert!(check_symlinks(base.as_os_str().as_bytes()).is_ok());
        // Escaping relative symlink is rejected.
        symlink("../../etc/passwd", base.join("sub/escape")).unwrap();
        assert!(check_symlinks(base.as_os_str().as_bytes()).is_err());
        let _ = std::fs::remove_file(base.join("sub/escape"));
        // Absolute symlink is rejected.
        symlink("/etc/passwd", base.join("abs")).unwrap();
        assert!(check_symlinks(base.as_os_str().as_bytes()).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
