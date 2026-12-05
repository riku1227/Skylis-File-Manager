use super::JobKind;
use std::path::{Component, Path, PathBuf};

#[derive(Default)]
pub(super) struct PathLease {
    reads: Vec<PathBuf>,
    writes: Vec<PathBuf>,
}

impl PathLease {
    pub(super) fn archive(sources: &[PathBuf], destination: Option<&Path>) -> Self {
        Self {
            reads: sources.iter().map(|path| key(path)).collect(),
            writes: destination.into_iter().map(key).collect(),
        }
    }

    pub(super) fn transfer(kind: JobKind, sources: &[PathBuf], destination: Option<&Path>) -> Self {
        let mut lease = Self::archive(sources, destination);
        if matches!(
            kind,
            JobKind::Move
                | JobKind::CopyOrMove
                | JobKind::CopyAndMove
                | JobKind::Trash
                | JobKind::PermanentDelete
        ) {
            lease.writes.append(&mut lease.reads);
        }
        lease
    }

    pub(super) fn conflicts(&self, other: &Self) -> bool {
        fn overlaps(writes: &[PathBuf], paths: impl Iterator<Item = impl AsRef<Path>>) -> bool {
            paths.into_iter().any(|path| {
                writes.iter().any(|write| {
                    let path = path.as_ref();
                    write.starts_with(path) || path.starts_with(write)
                })
            })
        }
        overlaps(&self.writes, other.writes.iter().chain(&other.reads))
            || overlaps(&other.writes, self.reads.iter())
    }
}

// Lexical keys only. Resolving filesystem aliases here would block job admission on I/O.
fn key(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => continue,
            Component::ParentDir if normalized.file_name().is_some() => {
                normalized.pop();
            }
            _ => normalized.push(component.as_os_str()),
        }
    }
    #[cfg(windows)]
    {
        use std::{ffi::OsString, path::Prefix};
        let mut parts = normalized.components();
        if let Some(Component::Prefix(prefix)) = parts.next() {
            // Compare the ordinary and extended spellings of drive and UNC paths alike.
            let mut ordinary = match prefix.kind() {
                Prefix::VerbatimDisk(letter) => PathBuf::from(format!("{}:", char::from(letter))),
                Prefix::VerbatimUNC(server, share) => {
                    let mut unc = OsString::from(r"\\");
                    unc.push(server);
                    unc.push(r"\");
                    unc.push(share);
                    if matches!(parts.clone().next(), Some(Component::RootDir)) {
                        parts.next();
                        unc.push(r"\");
                    }
                    PathBuf::from(unc)
                }
                _ => PathBuf::from(prefix.as_os_str()),
            };
            for part in parts {
                ordinary.push(part.as_os_str());
            }
            normalized = ordinary;
        }
        normalized = PathBuf::from(normalized.to_string_lossy().to_uppercase());
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_normalizes_curdir_and_parentdir_components() {
        let with_dots = PathBuf::from("a").join(".").join("b").join(".").join("c");
        let clean = PathBuf::from("a").join("b").join("c");
        assert_eq!(key(&with_dots), key(&clean));

        let with_parent = PathBuf::from("a").join(".").join("b").join("..").join("c");
        let resolved = PathBuf::from("a").join("c");
        assert_eq!(key(&with_parent), key(&resolved));

        let lease_a = PathLease::transfer(JobKind::Move, &[with_dots], None);
        let lease_b = PathLease::transfer(JobKind::Copy, &[clean], None);
        assert!(lease_a.conflicts(&lease_b));
    }

    #[cfg(windows)]
    #[test]
    fn key_normalizes_verbatim_unc_paths() {
        let verbatim = Path::new(r"\\?\UNC\server\share\dir\.\sub\..\file.txt");
        let ordinary = Path::new(r"\\SERVER\share\dir\file.txt");
        assert_eq!(key(verbatim), key(ordinary));

        let verbatim_root = Path::new(r"\\?\UNC\server\share\");
        let ordinary_root = Path::new(r"\\server\share\");
        assert_eq!(key(verbatim_root), key(ordinary_root));

        let lease_a = PathLease::transfer(JobKind::Move, &[verbatim.to_path_buf()], None);
        let lease_b = PathLease::transfer(JobKind::Copy, &[ordinary.to_path_buf()], None);
        assert!(lease_a.conflicts(&lease_b));
    }
}
