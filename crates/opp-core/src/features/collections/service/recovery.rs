//! 多文件提交的撤销日志。先保存旧值，最后删除日志才视为提交。
//! 回滚可重复执行，日志只存文件夹 ID，不能指定任意路径。
use super::*;

#[derive(Serialize, Deserialize)]
struct Undo {
    version: u8,
    // 首次创建时还没有主文件，以空字符串表示。缺失字段视为日志损坏。
    manifest: String,
    folders: Vec<(String, Option<String>)>,
}

pub(super) fn invalid() -> CommandError {
    CommandError::new(
        "COLLECTION_DATA_INVALID",
        "收藏索引、分片或恢复日志不完整，已保留原文件，请恢复备份后重试",
    )
}

fn original(path: &Path) -> CommandResult<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn restore(path: &Path, bytes: Option<&str>) -> CommandResult<()> {
    if original(path)?.as_deref() == bytes {
        return Ok(());
    }
    if let Some(text) = bytes {
        atomic_write(path, text.as_bytes())?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

pub(super) fn rollback(path: &Path) -> CommandResult<()> {
    let journal = path.with_file_name("collections-undo.json");
    let Some(text) = original(&journal)? else {
        return Ok(());
    };
    let undo: Undo = serde_json::from_str(&text).map_err(|_| invalid())?;
    if undo.version != 1 {
        return Err(invalid());
    }
    if !undo.manifest.is_empty() {
        serde_json::from_str::<CollectionFile>(&undo.manifest).map_err(|_| invalid())?;
    }
    let mut seen = HashSet::new();
    for (id, old) in &undo.folders {
        if !seen.insert(id) {
            return Err(invalid());
        }
        if let Some(old) = old {
            let folder: CollectionFolder = serde_json::from_str(old).map_err(|_| invalid())?;
            if folder.id != *id {
                return Err(invalid());
            }
        }
    }
    for (id, old) in &undo.folders {
        let shard = path
            .with_file_name("collections-data")
            .join(format!("{}.json", folder_storage_key(id)));
        restore(&shard, old.as_deref())?;
    }
    restore(
        path,
        (!undo.manifest.is_empty()).then_some(undo.manifest.as_str()),
    )?;
    fs::remove_file(journal)?;
    Ok(())
}

pub(super) fn commit(
    path: &Path,
    staged: &[(PathBuf, String, Vec<u8>)],
    manifest: Option<&[u8]>,
) -> CommandResult<()> {
    let journal = path.with_file_name("collections-undo.json");
    let multiple = staged.len() + usize::from(manifest.is_some()) > 1;
    if multiple {
        let mut undo = Undo {
            version: 1,
            manifest: original(path)?.unwrap_or_default(),
            folders: Vec::with_capacity(staged.len()),
        };
        for (target, id, _) in staged {
            undo.folders.push((id.clone(), original(target)?));
        }
        atomic_write(&journal, &serde_json::to_vec(&undo)?)?;
    }
    let result = (|| {
        for (target, _, bytes) in staged {
            atomic_write(target, bytes)?;
            #[cfg(test)]
            crash_point(path, "shard");
        }
        if let Some(bytes) = manifest {
            atomic_write(path, bytes)?;
        }
        #[cfg(test)]
        crash_point(path, "manifest");
        if multiple {
            fs::remove_file(&journal)?;
        }
        #[cfg(test)]
        crash_point(path, "committed");
        Ok(())
    })();
    if multiple && result.is_err() {
        rollback(path)?;
    }
    result
}

#[cfg(test)]
fn crash_point(path: &Path, point: &str) {
    if std::env::var_os("OPP_CRASH_FIXTURE").as_deref() == path.parent().map(Path::as_os_str)
        && std::env::var("OPP_CRASH_STEP").as_deref() == Ok(point)
    {
        std::process::exit(73);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interrupt_update_child() {
        let Some(dir) = std::env::var_os("OPP_CRASH_FIXTURE") else {
            return;
        };
        let service = CollectionService::new(Path::new(&dir)).unwrap();
        service
            .update(|state| {
                state.folders.reverse();
                for folder in &mut state.folders {
                    folder.name.push_str("-new");
                }
                Ok(())
            })
            .unwrap();
        panic!("未到达中断点");
    }

    #[test]
    fn interrupted_multifile_commit_recovers_one_complete_version() {
        for step in ["shard", "manifest", "committed"] {
            let dir = tempfile::tempdir().unwrap();
            let service = CollectionService::new(dir.path()).unwrap();
            let a = service.create("a", "tester").unwrap();
            let b = service.create("b", "tester").unwrap();
            let map = super::super::tests::sample_entry("keep");
            service
                .update(|file| {
                    file.folders[0].entries.push(map.clone());
                    Ok(())
                })
                .unwrap();
            service
                .notebooks
                .save(
                    &a.id,
                    &map,
                    crate::features::collections::PersonalRecord {
                        note: "练习笔记".into(),
                        ..Default::default()
                    },
                )
                .unwrap();
            service
                .notebooks
                .save_pool(
                    &a.id,
                    crate::features::collections::PoolSnapshot {
                        title: "比赛".into(),
                        info: Default::default(),
                        slots: Vec::new(),
                        reference: crate::domain::TournamentPoolRef {
                            provider: "rino".into(),
                            season: "s1".into(),
                            category: "finals".into(),
                            url: None,
                            pool_id: None,
                        },
                    },
                )
                .unwrap();
            drop(service);
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "features::collections::service::recovery::tests::interrupt_update_child",
                ])
                .env("OPP_CRASH_FIXTURE", dir.path())
                .env("OPP_CRASH_STEP", step)
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(73));
            // 将未做清理的冷备份恢复到另一目录，故意不复制任何可再生缓存。
            let backup = tempfile::tempdir().unwrap();
            for file in ["collections.json", "collections-undo.json"] {
                if dir.path().join(file).is_file() {
                    fs::copy(dir.path().join(file), backup.path().join(file)).unwrap();
                }
            }
            for folder in ["collections-data", "collection-notes", "collection-pools"] {
                let target = backup.path().join(folder);
                fs::create_dir(&target).unwrap();
                for entry in fs::read_dir(dir.path().join(folder)).unwrap() {
                    let entry = entry.unwrap();
                    fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
                }
            }
            for root in [dir.path(), dir.path(), backup.path()] {
                let reopened = CollectionService::new(root).unwrap();
                let snapshot = reopened.snapshot(vec![]).unwrap();
                let actual: Vec<_> = snapshot
                    .folders
                    .iter()
                    .map(|folder| (&folder.id, folder.name.as_str()))
                    .collect();
                if step == "committed" {
                    assert_eq!(actual, vec![(&b.id, "b-new"), (&a.id, "a-new")]);
                } else {
                    assert_eq!(actual, vec![(&a.id, "a"), (&b.id, "b")]);
                }
                let note = reopened.notebooks.get(&a.id).unwrap();
                assert_eq!(note.record(&map).note, "练习笔记");
                assert_eq!(note.pool.unwrap().title, "比赛");
                assert_eq!(reopened.folder(&a.id).unwrap().entries, vec![map.clone()]);
                assert!(!root.join("collections-undo.json").exists());
            }
        }
    }

    #[test]
    fn orphan_shards_are_not_resurrected_and_missing_members_block_writes() {
        let dir = tempfile::tempdir().unwrap();
        let service = CollectionService::new(dir.path()).unwrap();
        let folder = service.create("original", "tester").unwrap();
        let shard = dir
            .path()
            .join("collections-data")
            .join(format!("{}.json", folder_storage_key(&folder.id)));
        let bytes = fs::read(&shard).unwrap();
        fs::remove_file(&shard).unwrap();
        let missing = CollectionService::new(dir.path()).unwrap();
        assert_eq!(
            missing.create("other", "tester").unwrap_err().code,
            "COLLECTION_DATA_INVALID"
        );
        fs::write(&shard, &bytes).unwrap();
        service.delete(&folder.id).unwrap();
        fs::write(&shard, &bytes).unwrap();
        let reopened = CollectionService::new(dir.path()).unwrap();
        assert!(reopened.snapshot(vec![]).unwrap().folders.is_empty());
    }

    #[test]
    fn invalid_files_never_turn_into_an_empty_collection() {
        for file in ["collections.json", "collections-undo.json", "shard"] {
            let dir = tempfile::tempdir().unwrap();
            let folder = CollectionService::new(dir.path())
                .unwrap()
                .create("original", "tester")
                .unwrap();
            let path = if file == "shard" {
                dir.path()
                    .join("collections-data")
                    .join(format!("{}.json", folder_storage_key(&folder.id)))
            } else {
                dir.path().join(file)
            };
            let before = fs::read(&path).unwrap_or_default();
            fs::write(&path, b"{").unwrap();
            let service = CollectionService::new(dir.path()).unwrap();
            assert_eq!(
                service.create("other", "tester").unwrap_err().code,
                "COLLECTION_DATA_INVALID"
            );
            assert_eq!(fs::read(&path).unwrap(), b"{");
            if before.is_empty() {
                fs::remove_file(path).unwrap();
            } else {
                fs::write(path, before).unwrap();
            }
            assert_eq!(service.folder(&folder.id).unwrap().name, "original");
        }
    }
}
