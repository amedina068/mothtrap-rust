//! Reads the commit of `HEAD` from the git files. It starts no program.

use std::fs::File;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

/// The first 7 characters of the commit, or `None` when the folder has no git data.
pub(crate) fn short_commit(root: &Path) -> Option<String> {
    let sha = commit(root)?;
    sha.get(..7).map(str::to_owned)
}

fn commit(root: &Path) -> Option<String> {
    let folder = git_folder(root)?;
    let head = read(&folder.join("HEAD"), 4096)?;
    if is_sha(&head) {
        return Some(head);
    }
    let reference = head.strip_prefix("ref: ")?.trim();
    let is_inside = Path::new(reference)
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    if !is_inside {
        return None;
    }
    // A worktree has its own HEAD, and its branches are in the common folder.
    let common = read(&folder.join("commondir"), 4096).map_or_else(|| folder.clone(), |path| folder.join(path));
    [&folder, &common]
        .into_iter()
        .filter_map(|folder| read(&folder.join(reference), 4096))
        .find(|text| is_sha(text))
        .or_else(|| packed(&common, reference))
}

fn git_folder(root: &Path) -> Option<PathBuf> {
    let path = root.join(".git");
    if path.is_dir() {
        return Some(path);
    }
    // A worktree or a submodule has a file with `gitdir: <path>`.
    let text = read(&path, 4096)?;
    Some(root.join(text.strip_prefix("gitdir:")?.trim()))
}

fn packed(folder: &Path, reference: &str) -> Option<String> {
    let text = read(&folder.join("packed-refs"), 4 * 1024 * 1024)?;
    text.lines()
        .filter_map(|line| line.trim().split_once(' '))
        .find(|(sha, name)| *name == reference && is_sha(sha))
        .map(|(sha, _)| sha.to_owned())
}

fn is_sha(text: &str) -> bool {
    let is_digit = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
    text.len() == 40 && text.bytes().all(is_digit)
}

fn read(path: &Path, limit: u64) -> Option<String> {
    let mut text = String::new();
    File::open(path).ok()?.take(limit).read_to_string(&mut text).ok()?;
    Some(text.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Folder;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn reads_a_branch_a_packed_branch_and_a_detached_head() {
        let folder = Folder::new();
        assert_eq!(short_commit(folder.path()), None);
        folder.write(".git/HEAD", "ref: refs/heads/main\n");
        assert_eq!(short_commit(folder.path()), None);
        folder.write(".git/packed-refs", &format!("# pack-refs\n{SHA} refs/heads/main\n"));
        assert_eq!(short_commit(folder.path()).as_deref(), Some("0123456"));
        folder.write(".git/refs/heads/main", &format!("f{}\n", &SHA[..39]));
        assert_eq!(short_commit(folder.path()).as_deref(), Some("f012345"));
        folder.write(".git/HEAD", SHA);
        assert_eq!(short_commit(folder.path()).as_deref(), Some("0123456"));
    }

    #[test]
    fn reads_a_worktree() {
        let folder = Folder::new();
        folder.write("main/.git/worktrees/a/HEAD", "ref: refs/heads/a");
        folder.write("main/.git/worktrees/a/commondir", "../..");
        folder.write("main/.git/refs/heads/a", SHA);
        folder.write("a/.git", "gitdir: ../main/.git/worktrees/a");
        assert_eq!(short_commit(&folder.path().join("a")).as_deref(), Some("0123456"));
    }

    #[test]
    fn a_reference_does_not_leave_the_folder() {
        let folder = Folder::new();
        folder.write("secret", SHA);
        folder.write(".git/HEAD", "ref: ../secret");
        assert_eq!(short_commit(folder.path()), None);
    }
}
