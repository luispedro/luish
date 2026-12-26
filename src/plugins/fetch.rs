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

/// Pure-Rust SHA-256 (FIPS 180-4), used for collision-resistant cache keys
/// without adding external dependencies.
fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
        0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
        0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
        0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
        0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
        0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9 + 63) & !63);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, b) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*b);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (acc, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *acc = acc.wrapping_add(v);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// `REPO-HASH`, which names the directories of a repository: the last part
/// of its URL, and the SHA-256 hash of the URL.
fn repo_key(url: &str) -> String {
    let base = url.trim_end_matches('/');
    let base = base.strip_suffix(".git").unwrap_or(base);
    let base: String = base
        .rsplit(['/', ':'])
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c))
        .take(64)
        .collect();
    let digest = sha256(url.as_bytes());
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    let base = if base.is_empty() || base.starts_with('.') {
        "repo"
    } else {
        &base
    };
    format!("{base}-{hex}")
}

/// The pre-0.9.0 `REPO-HASH` directory name (64-bit FNV-1a, uncapped basename),
/// kept so existing v0.8.0 checkouts and bare caches migrate in place.
fn legacy_repo_key(url: &str) -> String {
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
///
/// If the SHA-256 directory does not exist yet but a pre-0.9.0 FNV-1a checkout
/// does, migrates it in place with `rename(2)` (or falls back to the legacy
/// path if renaming fails, e.g. on a read-only filesystem).
pub fn checkout(data: &[u8], url: &str, commit: &str) -> Vec<u8> {
    let new_repo = [data, b"/src/", repo_key(url).as_bytes()].concat();
    let new_dir = [new_repo.as_slice(), b"/", commit.as_bytes()].concat();
    if sys::is_dir(&new_dir) {
        return new_dir;
    }
    let old_repo = [data, b"/src/", legacy_repo_key(url).as_bytes()].concat();
    let old_dir = [old_repo.as_slice(), b"/", commit.as_bytes()].concat();
    if !sys::is_dir(&old_dir) {
        return new_dir;
    }
    if !sys::is_dir(&new_repo) && std::fs::rename(to_path(&old_repo), to_path(&new_repo)).is_ok() {
        return new_dir;
    }
    if sys::is_dir(&new_dir) {
        return new_dir;
    }
    if sys::is_dir(&new_repo) && std::fs::rename(to_path(&old_dir), to_path(&new_dir)).is_ok() {
        let _ = std::fs::remove_dir(to_path(&old_repo));
        return new_dir;
    }
    if sys::is_dir(&new_dir) { new_dir } else { old_dir }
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

/// Whether `url` is a remote git URL (not a local filesystem path or `file:`
/// URL). Used when `allow_local` is false (git plugin manifests).
pub fn is_remote_url(url: &str) -> bool {
    if !valid_url(url) {
        return false;
    }
    if let Some((scheme, rest)) = url.split_once("://") {
        return !rest.is_empty() && matches!(scheme.to_ascii_lowercase().as_str(), "https" | "http" | "ssh" | "git");
    }
    // SCP-like syntax: `[user@]host:path` (colon before any slash, not `file:` or `helper::`).
    if let Some((host, path)) = url.split_once(':') {
        return !host.is_empty()
            && !path.is_empty()
            && !path.starts_with(':')
            && !host.contains('/')
            && !host.eq_ignore_ascii_case("file");
    }
    false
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

/// Migrates a pre-0.9.0 FNV-1a bare repository cache directory in `base` to
/// its SHA-256 name if the new directory does not exist yet.
fn migrate_repo_cache(base: &[u8], url: &str, new_dir: &[u8]) {
    if sys::is_dir(new_dir) {
        return;
    }
    let old = [base, b"/", legacy_repo_key(url).as_bytes()].concat();
    let head = [old.as_slice(), b"/HEAD"].concat();
    if sys::is_dir(&old) && to_path(&head).is_file() {
        let _ = std::fs::rename(to_path(&old), to_path(new_dir));
    }
}

/// The bare repository for `url` (held under its exclusive lock), created
/// and initialized if it doesn't exist yet.
fn repository(sh: &mut Shell, url: &str) -> Result<(Vec<u8>, Option<RepoLock>), String> {
    let base = git_dir(sh)?;
    let dir = [base.as_slice(), b"/", repo_key(url).as_bytes()].concat();
    migrate_repo_cache(&base, url, &dir);
    if !sys::is_dir(&dir) {
        std::fs::create_dir_all(to_path(&dir)).map_err(|e| format!("cannot create {}: {e}", show(&dir)))?;
        if let Some(cache) = crate::startcache::cache_dir(sh) {
            crate::startcache::mark_cache_dir(&to_path(&cache));
        }
    }
    let lock = RepoLock::acquire(&dir);
    let head = [dir.as_slice(), b"/HEAD"].concat();
    if !to_path(&head).is_file() {
        git(sh, &dir, &["init", "-q", "--bare"])?;
    }
    Ok((dir, lock))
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
    let (dir, _lock) = repository(sh, url)?;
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
    let (dir, _lock) = repository(sh, url)?;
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
    let tar = [tmp.as_slice(), b".tar"].concat();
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
        check_symlinks(&tmp).map_err(|bad| format!("{commit} of {url}: symlink outside repository: {bad}"))?;
        // Another shell may have got there first, which is as good.
        match std::fs::rename(to_path(&tmp), to_path(&dest)) {
            Err(_) if sys::is_dir(&dest) => {
                let _ = std::fs::remove_dir_all(to_path(&tmp));
                Ok(())
            }
            r => r.map_err(|e| format!("cannot create {}: {e}", show(&dest))),
        }
    });
    let _ = std::fs::remove_file(to_path(&tar));
    if r.is_err() {
        let _ = std::fs::remove_dir_all(to_path(&tmp));
    }
    r
}

/// Resolves `target` component-by-component starting from `start_dir` (which
/// must lie inside `canon_root`), following every intermediate symlink while
/// ensuring no component ever steps outside `canon_root`, even when the final
/// target does not exist.
fn resolve_confined(canon_root: &std::path::Path, start_dir: &std::path::Path, target: &[u8]) -> bool {
    use std::collections::VecDeque;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    if target.starts_with(b"/") {
        return false;
    }
    let Ok(rel_start) = start_dir.strip_prefix(canon_root) else {
        return false;
    };
    let mut rel: Vec<Vec<u8>> = rel_start
        .components()
        .map(|c| c.as_os_str().as_bytes().to_vec())
        .collect();
    let mut pending: VecDeque<Vec<u8>> = target.split(|&b| b == b'/').map(<[u8]>::to_vec).collect();
    let mut hops: usize = 0;

    while let Some(comp) = pending.pop_front() {
        if comp.is_empty() || comp == b"." {
            continue;
        }
        if comp == b".." {
            if rel.pop().is_none() {
                return false;
            }
            continue;
        }
        rel.push(comp);
        let mut cur = canon_root.to_path_buf();
        for c in &rel {
            cur.push(OsStr::from_bytes(c));
        }
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => {
                hops += 1;
                if hops > 40 {
                    return false;
                }
                let Ok(link) = std::fs::read_link(&cur) else {
                    return false;
                };
                let lb = link.as_os_str().as_bytes();
                if lb.starts_with(b"/") {
                    return false;
                }
                rel.pop();
                for part in lb.split(|&b| b == b'/').rev() {
                    pending.push_front(part.to_vec());
                }
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
    }
    true
}

/// Rejects any symbolic link under `root` whose target escapes `root`
/// (either lexically or after resolving intermediate symlinks, including
/// dangling targets and symlink loops).
fn check_symlinks(root: &[u8]) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let canon_root = std::fs::canonicalize(to_path(root)).map_err(|e| e.to_string())?;
    let mut stack = vec![canon_root.clone()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| e.to_string())?;
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            let path = entry.path();
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_symlink() {
                let target = std::fs::read_link(&path).map_err(|e| e.to_string())?;
                let parent = path.parent().unwrap_or(&canon_root);
                if !resolve_confined(&canon_root, parent, target.as_os_str().as_bytes()) {
                    let rel = path.strip_prefix(&canon_root).unwrap_or(&path);
                    return Err(rel.to_string_lossy().into_owned());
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
    use super::{
        check_symlinks, checkout, is_hash, is_remote_url, legacy_repo_key, migrate_repo_cache, newest_release,
        repo_key, sha256, valid_ref, valid_subdir, valid_url,
    };

    #[test]
    fn sha256_vectors() {
        let hex = |d: &[u8]| sha256(d).iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(
            hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn keys() {
        let k = repo_key("https://github.com/luispedro/luish.git");
        assert!(k.starts_with("luish-") && k.len() == "luish-".len() + 64, "{k}");
        assert_ne!(k, repo_key("https://github.com/other/luish.git"));
        assert!(repo_key("file:///tmp/x/").starts_with("x-"));
        assert!(repo_key("git@host:a/b.git").starts_with("b-"));
        assert!(repo_key("/").starts_with("repo-"));
        assert!(repo_key("file:///tmp/..").starts_with("repo-"));
        let long = format!("https://example.com/{}.git", "a".repeat(200));
        assert!(repo_key(&long).len() <= 129);
        let old = legacy_repo_key("https://github.com/luispedro/luish.git");
        assert!(old.starts_with("luish-") && old.len() == "luish-".len() + 16, "{old}");
        assert_ne!(k, old);
    }

    #[test]
    fn legacy_checkout_and_cache_migration() {
        use std::os::unix::ffi::OsStrExt;
        let base = std::env::temp_dir().join(format!("luish-migrate-test-{}", crate::sys::getpid()));
        let _ = std::fs::remove_dir_all(&base);
        let url = "https://github.com/luispedro/luish-extra.git";
        let old_key = legacy_repo_key(url);
        let new_key = repo_key(url);
        let c1 = "1".repeat(40);
        let c2 = "2".repeat(40);

        // Case 1: migrating an entire legacy repo directory with multiple commits.
        let data1 = base.join("case1");
        std::fs::create_dir_all(data1.join("src").join(&old_key).join(&c1)).unwrap();
        std::fs::create_dir_all(data1.join("src").join(&old_key).join(&c2)).unwrap();
        std::fs::write(data1.join("src").join(&old_key).join(&c1).join("a.rhai"), b"ok").unwrap();
        let got = checkout(data1.as_os_str().as_bytes(), url, &c1);
        let expected = data1.join("src").join(&new_key).join(&c1);
        assert_eq!(got, expected.as_os_str().as_bytes());
        assert!(expected.join("a.rhai").is_file());
        assert!(data1.join("src").join(&new_key).join(&c2).is_dir());
        assert!(!data1.join("src").join(&old_key).exists());

        // Case 2: migrating a legacy commit when the new repo directory already exists.
        let data2 = base.join("case2");
        std::fs::create_dir_all(data2.join("src").join(&new_key).join(&c2)).unwrap();
        std::fs::create_dir_all(data2.join("src").join(&old_key).join(&c1)).unwrap();
        std::fs::write(data2.join("src").join(&old_key).join(&c1).join("b.rhai"), b"ok").unwrap();
        let got = checkout(data2.as_os_str().as_bytes(), url, &c1);
        let expected = data2.join("src").join(&new_key).join(&c1);
        assert_eq!(got, expected.as_os_str().as_bytes());
        assert!(expected.join("b.rhai").is_file());
        assert!(data2.join("src").join(&new_key).join(&c2).is_dir());
        assert!(!data2.join("src").join(&old_key).exists());

        // Case 3: bare git cache migration (requires HEAD).
        let git_base = base.join("git");
        std::fs::create_dir_all(git_base.join(&old_key)).unwrap();
        let new_git = git_base.join(&new_key);
        // Empty dir without HEAD is not migrated.
        migrate_repo_cache(git_base.as_os_str().as_bytes(), url, new_git.as_os_str().as_bytes());
        assert!(!new_git.exists());
        // With HEAD, the bare repo is renamed in place.
        std::fs::write(git_base.join(&old_key).join("HEAD"), b"ref: refs/heads/main\n").unwrap();
        migrate_repo_cache(git_base.as_os_str().as_bytes(), url, new_git.as_os_str().as_bytes());
        assert!(new_git.join("HEAD").is_file());
        assert!(!git_base.join(&old_key).exists());

        let _ = std::fs::remove_dir_all(&base);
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

        assert!(is_remote_url("https://github.com/luispedro/luish.git"));
        assert!(is_remote_url("http://example.com/repo.git"));
        assert!(is_remote_url("ssh://git@example.com/repo.git"));
        assert!(is_remote_url("git://example.com/repo.git"));
        assert!(is_remote_url("git@github.com:luispedro/luish.git"));
        assert!(is_remote_url("https://[::1]/repo.git"));
        assert!(!is_remote_url("file:///tmp/repo"));
        assert!(!is_remote_url("FILE:///tmp/repo"));
        assert!(!is_remote_url("file:/tmp/repo"));
        assert!(!is_remote_url("/tmp/repo"));
        assert!(!is_remote_url("../repo"));
        assert!(!is_remote_url("repo"));
        assert!(!is_remote_url("remote::helper"));
        assert!(!is_remote_url("ftp://example.com/repo"));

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
        let _ = std::fs::remove_file(base.join("abs"));
        // Chained dangling symlink escaping through an in-repo symlink is rejected.
        std::fs::create_dir_all(base.join("a/b")).unwrap();
        symlink("../..", base.join("a/b/up")).unwrap();
        assert!(check_symlinks(base.as_os_str().as_bytes()).is_ok());
        symlink("up/../../nonexistent", base.join("a/b/escape")).unwrap();
        assert!(check_symlinks(base.as_os_str().as_bytes()).is_err());
        let _ = std::fs::remove_file(base.join("a/b/escape"));
        // Symlink loop is rejected.
        symlink("loop", base.join("a/b/loop")).unwrap();
        assert!(check_symlinks(base.as_os_str().as_bytes()).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
