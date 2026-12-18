//! 收藏夹：OPP 收藏夹的读写与分页浏览、条目笔记与图池快照，
//! 以及 osu!stable `collection.db` / osu!lazer Realm 收藏的读取、预览与写回。

mod downloads;
mod lazer_export;
pub use downloads::collection_download_items;
pub use lazer_export::{LazerExportDownloadOptions, export_lazer_bundle};
mod lazer;
mod models;
mod notebook;
mod paging;
mod service;
mod stable;
mod task;

pub use models::{
    CollectionBackupStatus, CollectionCandidate, CollectionDeleteResult, CollectionDownloadItem,
    CollectionEntry, CollectionFolder, CollectionInstallResult, CollectionRefreshItem,
    CollectionRefreshPreview, CollectionSharePreview, CollectionSnapshot, CollectionSource,
    CollectionSourceStatus, CollectionSyncStatus, CollectionTaskProgress, CollectionWriteResult,
    LazerExportResult,
};
pub use notebook::{CollectionTag, NotebookStore, PersonalRecord, PoolSlot, PoolSnapshot};
pub use paging::{
    CollectionClientPresence, CollectionEntryPage, CollectionFolderSummary, CollectionPresence,
    CollectionSummaries, list_collection_summaries, move_collection_entry,
    query_collection_entries, refresh_collection_summaries,
};
pub use service::CollectionService;
pub use stable::{
    add_collection_entries, create_collection, create_collection_backup, delete_collection,
    enable_collection_stable_sync, get_collection_backup_status, get_collection_sync_status,
    list_collections, preview_collection_refresh, refresh_collections, remove_collection_entry,
    rename_collection, restore_collection_backup, write_stable_collections,
};
pub use task::{begin_collection_task, cancel_collection_task};
#[cfg(test)]
mod tests;
