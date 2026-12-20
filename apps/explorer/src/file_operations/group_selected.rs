//! Grouping is always a same-directory move. Never fall back to recursive
//! copy/delete or conflict resolution when an exclusive rename fails.
use super::*;
use explorer_core::transfer::platform::{FileIdentity, rename_exclusive};
use std::fs;

#[cfg(test)]
mod tests;

pub(crate) struct GroupSelection {
    parent: PathBuf,
    parent_id: FileIdentity,
    paths: Vec<PathBuf>,
    identities: Vec<FileIdentity>,
}

fn identity(path: &Path) -> std::io::Result<FileIdentity> {
    let metadata = fs::symlink_metadata(path)?;
    FileIdentity::from_path(path, &metadata)
        .ok_or_else(|| std::io::Error::other("項目を識別できません"))
}

impl GroupSelection {
    /// Read-only snapshot made on a worker while the name dialog is open.
    pub fn capture(
        parent: PathBuf,
        paths: Vec<PathBuf>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self, String> {
        if cancelled() {
            return Err("確認を中止しました".into());
        }
        validate_arguments(&paths, &parent).map_err(|error| error.to_string())?;
        let mut seen = std::collections::HashSet::with_capacity(paths.len());
        if paths.len() < 2
            || paths.iter().any(|path| {
                path.parent() != Some(&parent) || path.file_name().is_none() || !seen.insert(path)
            })
        {
            return Err("同じフォルダーから複数の項目を選択してください".into());
        }
        let resolved = parent
            .canonicalize()
            .map_err(|error| format!("元のフォルダーを確認できませんでした: {error}"))?;
        if crate::directory_watch::validate_path(&resolved).is_err()
            || crate::directory_watch::check_local_drive(&resolved).is_err()
        {
            return Err("ローカルのフォルダーで項目を選択してください".into());
        }
        let parent_id = identity(&resolved)
            .map_err(|error| format!("元のフォルダーを確認できませんでした: {error}"))?;
        let mut identities = Vec::with_capacity(paths.len());
        for path in &paths {
            if cancelled() {
                return Err("確認を中止しました".into());
            }
            identities.push(identity(path).map_err(|error| {
                format!("項目を確認できませんでした: {}: {error}", path.display())
            })?);
        }
        Ok(Self {
            parent,
            parent_id,
            paths,
            identities,
        })
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    pub fn destination(&self, name: &str) -> Result<PathBuf, String> {
        crate::naming::validate_name(name)?;
        Ok(self.parent.join(name))
    }

    pub(crate) fn move_into_new_folder(
        &self,
        destination: &Path,
        worker: &JobWorker,
    ) -> TransferResult {
        if !worker.control_gate().check_or_wait() {
            return Ok(TransferOutcome::Aborted);
        }
        if !self
            .parent
            .canonicalize()
            .and_then(|path| identity(&path))
            .is_ok_and(|id| self.parent_id.same_object(&id))
        {
            return Err("元のフォルダーが変更されたため、移動を中止しました".into());
        }
        if !worker.control_gate().check_or_wait() {
            return Ok(TransferOutcome::Aborted);
        }
        fs::create_dir(destination).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                "同じ名前の項目があります。別のフォルダー名を指定してください".to_owned()
            } else {
                format!("フォルダーを作成できませんでした: {error}")
            }
        })?;
        let folder = identity(destination)
            .map_err(|error| format!("作成したフォルダーを確認できませんでした: {error}"))?;
        let total = self.paths.len();
        for (index, (path, expected)) in self.paths.iter().zip(&self.identities).enumerate() {
            if !worker.control_gate().check_or_wait() {
                return Ok(TransferOutcome::Aborted);
            }
            report_items(worker, total, index, Some(path));
            if !identity(destination)
                .is_ok_and(|id| !id.is_symlink && id.is_dir && folder.same_object(&id))
            {
                return Err(format!(
                    "移動先が変更されたため「{}」以降の移動を中止しました",
                    path.display()
                ));
            }
            let result = identity(path).and_then(|id| {
                if !expected.same_object(&id) {
                    return Err(std::io::Error::other("選択時と異なる項目です"));
                }
                let name = path.file_name().expect("validated child");
                rename_exclusive(path, &destination.join(name))
            });
            if let Err(error) = result {
                worker.issue(JobIssue {
                    item: Some(path.to_string_lossy().into_owned()),
                    message: format!("移動できませんでした: {error}"),
                });
            }
        }
        report_items(worker, total, total, None);
        // OperationCenter promotes this to CompletedWithIssues for any failed item.
        Ok(TransferOutcome::Completed)
    }
}
