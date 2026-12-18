//! 比赛图池来源适配：rino 赛事接口、OPP 标准文档与 RomAI 图池库的获取、解析、导入与修复。

mod models;
mod rino;
mod romai;
mod service;
mod standard;

pub use models::{
    PoolOpenResult, ROMAI_TIERS, TournamentBeatmap, TournamentPool, TournamentPoolEntry,
    TournamentPoolSyncResult, romai_tier,
};
pub use romai::{RomaiModCounts, RomaiPoolIndex, RomaiPoolSummary, RomaiPoolsClient};
pub use service::{load, open_or_import, repair_metadata, save};

use crate::{
    domain::TournamentPoolRef,
    error::{CommandError, CommandResult},
};

/// 按引用获取并解析图池：`rino` 请求星域杯赛事接口，`opp` 拉取标准 JSON 文档；
/// `romai` 图池需要本地缓存与条件请求，须通过 [`RomaiPoolsClient`] 获取，不在此分发。
pub async fn fetch_pool(reference: &TournamentPoolRef) -> CommandResult<TournamentPool> {
    match reference.provider.as_str() {
        "rino" => rino::fetch(reference).await,
        "opp" => standard::fetch(reference).await,
        other => Err(CommandError::new(
            "INVALID_TOURNAMENT_POOL",
            format!("不支持的比赛图池来源：{other}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    // 未知来源在分发处直接拒绝，不发起任何网络请求。
    #[tokio::test]
    async fn rejects_unknown_providers_without_network() {
        for provider in ["unknown", "romai", ""] {
            let reference = TournamentPoolRef {
                provider: provider.into(),
                season: String::new(),
                category: String::new(),
                url: None,
                pool_id: None,
            };
            let error = fetch_pool(&reference).await.unwrap_err();
            assert_eq!(error.code, "INVALID_TOURNAMENT_POOL", "{provider:?}");
        }
    }

    fn rino_reference() -> TournamentPoolRef {
        TournamentPoolRef {
            url: None,
            pool_id: None,
            provider: "rino".into(),
            season: "s1".into(),
            category: "qualification".into(),
        }
    }

    fn selection(id: i32, group: &str, position: u32) -> Value {
        json!({ "beatmapId": id, "modGroup": group, "modPosition": position, "modRawJson": [],
            "season": "s1", "category": "qualification", "approved": true, "padding": true,
            "selectedBy": "123", "comment": "", "isCustome": true, "isOrigin": false })
    }

    fn standard_reference() -> TournamentPoolRef {
        TournamentPoolRef {
            provider: "opp".into(),
            url: Some("https://example.com/pool.json".into()),
            season: String::new(),
            category: String::new(),
            pool_id: None,
        }
    }

    fn standard_document() -> serde_json::Value {
        json!({"version":1,"title":"通用图池","entries":[{"beatmap_id":10,"selection_type":"NM","position":1}]})
    }

    fn standard_pool(document: serde_json::Value) -> TournamentPool {
        super::standard::decode(
            &serde_json::to_vec(&document).unwrap(),
            &standard_reference(),
        )
        .unwrap()
    }

    /// 谱面元数据必须与请求 ID、osu!standard 模式严格匹配。
    #[test]
    fn decode_beatmap_requires_matching_id_and_standard_mode() {
        let value = json!({"id":10,"mode":"osu","beatmapset_id":20,"version":"Expert","checksum":"abc",
            "beatmapset":{"id":20,"title":"Song","artist":"Artist","creator":"Mapper"}});
        assert_eq!(
            service::decode_beatmap(10, value.clone())
                .unwrap()
                .beatmapset_id,
            20
        );
        assert!(service::decode_beatmap(11, value.clone()).is_err());
        let mut mania = value;
        mania["mode"] = json!("mania");
        assert!(service::decode_beatmap(10, mania).is_err());
    }

    /// 单条元数据解析失败被隔离，重复 `beatmap_id` 只解析一次。
    #[tokio::test]
    async fn enrich_isolates_failures_and_deduplicates_by_beatmap_id() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = AtomicUsize::new(0);
        let bytes = serde_json::to_vec(&json!({"success":true,"data":[
            selection(10,"NM",1), selection(10,"HD",1), selection(11,"TB",1)]}))
        .unwrap();
        let pool = service::enrich(rino::decode(&bytes, &rino_reference()).unwrap(), |id| {
            calls.fetch_add(1, Ordering::Relaxed);
            async move {
                if id == 11 {
                    return Err(crate::error::CommandError::new("LOOKUP_FAILED", "offline"));
                }
                service::decode_beatmap(
                    id,
                    json!({"id":id,"mode":"osu","beatmapset_id":20,"version":"Expert",
                    "beatmapset":{"id":20,"title":"Song","artist":"Artist","creator":"Mapper"}}),
                )
            }
        })
        .await;
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert!(pool.entries[0].beatmap.is_some());
        assert!(pool.entries[1].beatmap.is_some());
        assert_eq!(pool.entries[2].resolution_error.as_deref(), Some("offline"));
        let imported = service::candidates(&pool);
        assert_eq!(imported[2].beatmap_id, Some(11));
        assert_eq!(imported[2].beatmapset_id, None);
    }

    /// 导入的线上谱面资料随快照持久化，重启后仍可用，且不误标记本地文件状态。
    #[tokio::test]
    async fn save_persists_snapshot_and_survives_reload() {
        let directory = tempfile::tempdir().unwrap();
        let state = crate::Core::new(directory.path()).unwrap();
        let metadata = json!({"id":10,"mode":"osu","beatmapset_id":20,"version":"Expert",
            "difficulty_rating":6.25,"bpm":175,"total_length":164,"ar":9.5,"accuracy":9,"cs":3.8,"drain":5,
            "count_circles":300,"count_sliders":150,"count_spinners":1,"max_combo":1000,
            "beatmapset":{"id":20,"title":"Song","artist":"Artist","creator":"Mapper"}});
        let pool = service::enrich(standard_pool(standard_document()), |id| {
            let value = metadata.clone();
            async move { service::decode_beatmap(id, value) }
        })
        .await;
        let saved = service::save(pool, &state).unwrap();
        assert_eq!(saved.entry_count, 1);
        drop(state);
        let state = crate::Core::new(directory.path()).unwrap();
        let folder = state.collections.folder(&saved.folder_id).unwrap();
        assert_eq!(
            folder.pool.unwrap().slots[0].metadata.as_ref(),
            Some(&metadata)
        );
        assert!(!folder.entries[0].resolved);
        assert!(!folder.pending_write);
        assert!(!folder.stable_sync);
    }

    /// 打开本地优先：重启后直接复用文件夹，绝不重新请求远端数据。
    #[tokio::test]
    async fn open_or_import_reuses_the_linked_folder_without_network() {
        let directory = tempfile::tempdir().unwrap();
        let state = crate::Core::new(directory.path()).unwrap();
        let opened = service::open_or_import(&standard_reference(), &state, || async {
            Ok(standard_pool(standard_document()))
        })
        .await
        .unwrap();
        assert!(!opened.existing);
        let folder = state.collections.folder(&opened.folder_id).unwrap();
        assert!(!folder.stable_sync);
        assert!(!folder.pending_write);
        assert_eq!(folder.pool.as_ref().unwrap().title, "通用图池");
        drop(state);
        let state = crate::Core::new(directory.path()).unwrap();
        let reopened = service::open_or_import(&standard_reference(), &state, || async {
            panic!("reopening must not call the network")
        })
        .await
        .unwrap();
        assert!(reopened.existing);
        assert_eq!(reopened.folder_id, opened.folder_id);
        assert_eq!(state.collections.folder(&opened.folder_id).unwrap(), folder);
    }
}
