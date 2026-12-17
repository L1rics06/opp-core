//! 按校验和把本地谱面集复制到目标目录（lazer 导出打包使用），以及目录递归复制辅助。

use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::Path,
};

use md5::{Digest, Md5};
use tempfile::Builder;

use crate::{
    error::{CommandError, CommandResult},
    infrastructure::logging::global,
};

use super::{LocalAnalysisService, LocalClient};

/// 递归复制谱面集目录内容，保留原始文件名与相对布局。
pub fn copy_directory(source: &Path, target: &Path) -> CommandResult<()> {
    fs::create_dir_all(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let destination = target.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_directory(&entry.path(), &destination)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &destination)?;
        }
    }
    Ok(())
}

/// Copy sets from either client. The MD5s in the bundle come from the copied bytes.
pub fn copy_local_beatmaps(
    local_analysis: &LocalAnalysisService,
    songs_root: &Path,
    requested: &BTreeSet<String>,
) -> (usize, BTreeSet<String>) {
    let span = global().map(|logger| logger.operation("collections", "copy_lazer_export_beatmaps"));
    let mut available = BTreeSet::new();
    let mut count = 0;
    let requested = requested
        .iter()
        .map(|value| value.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let mut copied_directories = HashSet::new();
    for client in [LocalClient::Stable, LocalClient::Lazer] {
        let remaining = requested
            .difference(&available)
            .cloned()
            .collect::<BTreeSet<_>>();
        let matches = local_analysis
            .find_beatmaps_by_md5(client, &remaining)
            .unwrap_or_default();
        for (checksum, map) in matches {
            if available.contains(&checksum) {
                continue;
            }
            let copy = (|| {
                let file = local_analysis.beatmap_file_path(client, &map.resource.resource_id)?;
                let directory = Path::new(&file).parent().ok_or_else(|| {
                    CommandError::new("LOCAL_RESOURCE_NOT_FOUND", "谱面集目录不可用")
                })?;
                if !copied_directories.insert(directory.to_path_buf()) {
                    return Ok(None);
                }
                let destination = Builder::new().prefix("opp-set-").tempdir_in(songs_root)?;
                if destination
                    .path()
                    .canonicalize()?
                    .starts_with(directory.canonicalize()?)
                {
                    return Err(CommandError::new(
                        "INVALID_DIRECTORY",
                        "不能将谱面集复制到它自身的子目录",
                    ));
                }
                copy_directory(directory, destination.path())?;
                let hashes = walkdir::WalkDir::new(destination.path())
                    .into_iter()
                    .filter_map(Result::ok)
                    .filter(|entry| entry.file_type().is_file())
                    .filter(|entry| {
                        entry
                            .path()
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("osu"))
                    })
                    .map(|entry| {
                        let mut hash = Md5::new();
                        std::io::copy(&mut fs::File::open(entry.path())?, &mut hash)?;
                        Ok::<_, std::io::Error>(format!("{:x}", hash.finalize()))
                    })
                    .collect::<Result<BTreeSet<_>, _>>()?;
                if requested.intersection(&hashes).next().is_none() {
                    return Ok(None);
                }
                let _ = destination.keep();
                Ok::<_, CommandError>(Some(hashes))
            })();
            match copy {
                Ok(Some(hashes)) => {
                    count += 1;
                    available.extend(hashes);
                }
                Ok(None) => {}
                Err(error) => {
                    if let Some(span) = &span {
                        span.warn(error.message, Some(serde_json::json!({ "md5": checksum })));
                    }
                }
            }
        }
    }
    if let Some(mut span) = span {
        span.finish_ok(Some(serde_json::json!({ "copied_sets": count })));
    }
    (count, available)
}
