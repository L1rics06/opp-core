//! `build_queue` 目录合并逻辑与 `MusicQueue` 队列导航的单元测试。
use super::{
    MusicQueue,
    catalog::build_queue,
    models::{PlayMode, QueueRequest},
};
use crate::features::{
    collections::CollectionEntry,
    local_analysis::{LocalClient, MusicAsset, MusicCandidate},
};

fn request() -> QueueRequest {
    serde_json::from_str("{}").unwrap()
}
fn candidate(
    client: LocalClient,
    set: &str,
    online: Option<i32>,
    map: &str,
    checksum: &str,
) -> MusicCandidate {
    MusicCandidate {
        client,
        resource_id: map.into(),
        set_key: set.into(),
        set_id: online,
        beatmap_id: None,
        checksum: Some(checksum.into()),
        title: "same title".into(),
        artist: "same artist".into(),
        matches: true,
        asset: Some(MusicAsset {
            client,
            resource_id: map.into(),
            root: "root".into(),
            audio: format!("root/{map}.mp3").into(),
            artwork: None,
            beatmap: format!("root/{map}.osu").into(),
        }),
    }
}
// 相同线上谱集 ID 跨客户端合并为一曲，不同谱集即使同名也不合并。
#[test]
fn merges_online_sets_across_clients_but_not_different_mappers() {
    let (tracks, _) = build_queue(
        vec![
            candidate(LocalClient::Stable, "a", Some(1), "easy", "1"),
            candidate(LocalClient::Lazer, "realm:a", Some(1), "hard", "2"),
            candidate(LocalClient::Stable, "b", Some(2), "same-song", "3"),
        ],
        &request(),
        None,
    );
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0].assets.len(), 2);
    assert_eq!(tracks[0].info.clients.len(), 2);
}
// 未提交谱集凭相同 .osu 校验和合并，且合并关系可传递。
#[test]
fn unsubmitted_sets_require_checksum_evidence_and_merge_transitively() {
    let (tracks, _) = build_queue(
        vec![
            candidate(LocalClient::Stable, "a", None, "a", "proof-a"),
            candidate(LocalClient::Lazer, "b", None, "b1", "proof-a"),
            candidate(LocalClient::Lazer, "b", None, "b2", "proof-b"),
            candidate(LocalClient::Stable, "c", None, "c", "proof-b"),
            candidate(LocalClient::Stable, "different", None, "d", "different"),
        ],
        &request(),
        None,
    );
    assert_eq!(tracks.len(), 2);
    assert!(tracks.iter().any(|t| t.assets.len() == 4));
}
// 请求指定的难度与客户端排在播放源最前，另一客户端作为后备。
#[test]
fn selected_difficulty_is_first_and_other_client_is_a_fallback() {
    let mut req = request();
    req.resource_id = Some("chosen".into());
    req.client = Some(LocalClient::Lazer);
    let (tracks, _) = build_queue(
        vec![
            candidate(LocalClient::Stable, "a", Some(1), "other", "1"),
            candidate(LocalClient::Lazer, "a", Some(1), "chosen", "2"),
        ],
        &req,
        None,
    );
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].assets[0].resource_id, "chosen");
    assert_eq!(tracks[0].assets[1].client, LocalClient::Stable);
}
// 过滤条件只决定曲目去留，未匹配的备用客户端源仍随曲目保留。
#[test]
fn filtered_snapshot_keeps_unmatched_alternate_sources() {
    let a = candidate(LocalClient::Stable, "a", Some(1), "match", "1");
    let mut b = candidate(LocalClient::Lazer, "b", Some(1), "backup", "2");
    b.matches = false;
    let mut c = candidate(LocalClient::Stable, "c", Some(2), "excluded", "3");
    c.matches = false;
    let (tracks, _) = build_queue(vec![a, b, c], &request(), None);
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].assets.len(), 2);
}
// 收藏夹条目按校验和（忽略大小写）解析，未命中的计入 missing。
#[test]
fn collection_resolves_checksum_and_reports_unavailable_entries() {
    let entry = |hash: &str| CollectionEntry {
        id: hash.into(),
        beatmap_id: None,
        beatmapset_id: None,
        checksum: Some(hash.into()),
        ruleset: None,
        difficulty_name: "".into(),
        title: "".into(),
        artist: "".into(),
        creator: "".into(),
        resolved: false,
    };
    let (tracks, missing) = build_queue(
        vec![candidate(LocalClient::Stable, "a", Some(1), "a", "abcd")],
        &request(),
        Some(&[entry("ABCD"), entry("missing")]),
    );
    assert_eq!(tracks.len(), 1);
    assert_eq!(missing, 1);
}
// 资源路径每次访问都重新校验：不得逃逸根目录，文件被删后立即失效。
#[test]
fn source_path_is_rechecked_and_cannot_escape_root() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::NamedTempFile::new().unwrap();
    let mut asset = candidate(LocalClient::Stable, "a", None, "a", "a")
        .asset
        .unwrap();
    asset.root = root.path().into();
    assert!(asset.checked_path(outside.path()).is_err());
    let inside = root.path().join("audio.wav");
    std::fs::write(&inside, b"wave").unwrap();
    assert!(asset.checked_path(&inside).is_ok());
    std::fs::remove_file(&inside).unwrap();
    assert!(asset.checked_path(&inside).is_err());
}

// 同一谱集内指向同一音频文件的多个难度只留一个源，不同谱集各自保留。
#[test]
fn same_audio_within_a_set_is_only_one_source_but_distinct_sets_survive() {
    let a = candidate(LocalClient::Stable, "a", Some(1), "audio", "a");
    let mut b = a.clone();
    b.resource_id = "another-difficulty".into();
    let mut c = a.clone();
    c.set_id = Some(2);
    let (tracks, _) = build_queue(vec![a, b, c], &request(), None);
    assert_eq!(tracks.len(), 2);
    assert!(tracks.iter().all(|t| t.assets.len() == 1));
}

// 仅含谱集 ID 的收藏夹条目按谱集匹配；校验和未命中时报告缺失且不产出曲目。
#[test]
fn set_only_collection_entry_matches_without_hiding_missing_difficulties() {
    let mut entry: CollectionEntry = serde_json::from_value(serde_json::json!({
        "id": "set", "beatmap_id": null, "beatmapset_id": 1, "checksum": null,
        "ruleset": null, "difficulty_name": "", "title": "", "artist": "",
        "creator": "", "resolved": false
    }))
    .unwrap();
    let maps = vec![candidate(LocalClient::Stable, "a", Some(1), "a", "a")];
    assert_eq!(
        build_queue(maps.clone(), &request(), Some(&[entry.clone()])).1,
        0
    );
    entry.checksum = Some("missing-difficulty".into());
    let (tracks, missing) = build_queue(maps, &request(), Some(&[entry]));
    assert!(tracks.is_empty());
    assert_eq!(missing, 1);
}

// 空队列上的导航与修改均为惰性操作，不 panic 也不产生当前曲。
#[test]
fn empty_queue_operations_are_inert() {
    let mut queue = MusicQueue::default();
    assert_eq!(queue.total(), 0);
    assert!(queue.next(true).is_none());
    assert!(queue.previous().is_none());
    assert!(queue.select("missing").is_none());
    assert!(!queue.remove("missing"));
    assert!(queue.current().is_none());
    assert!(queue.current_source().is_none());
    assert!(queue.current_sources().is_empty());
    assert!(!queue.fallback_source());
    queue.clear();
    assert!(queue.tracks().is_empty());
}

// 顺序模式到队尾停止、循环回绕、单曲循环重播当前曲、手动选曲与未知 ID。
#[test]
fn queue_navigation_follows_play_mode() {
    let mut queue = MusicQueue::build(three_tracks(), &request(), None);
    queue.set_mode(PlayMode::Sequential);
    assert_eq!(queue.next(true).unwrap().info.id, "online:1");
    assert_eq!(queue.next(true).unwrap().info.id, "online:2");
    assert_eq!(queue.next(true).unwrap().info.id, "online:3");
    assert!(queue.next(true).is_none());
    assert_eq!(queue.current().unwrap().info.id, "online:3");
    queue.set_mode(PlayMode::RepeatAll);
    assert_eq!(queue.next(true).unwrap().info.id, "online:1");
    assert_eq!(queue.previous().unwrap().info.id, "online:3");
    queue.set_mode(PlayMode::RepeatOne);
    assert!(queue.select("online:2").is_some());
    assert_eq!(queue.next(true).unwrap().info.id, "online:2");
    assert_eq!(queue.next(false).unwrap().info.id, "online:3");
    assert!(queue.select("missing").is_none());
}

// 播放源回退沿曲目内的来源列表前进，切歌后回到第一个来源。
#[test]
fn source_fallback_walks_assets_and_resets_on_track_switch() {
    let mut queue = MusicQueue::build(
        vec![
            candidate(LocalClient::Stable, "a", Some(1), "a", "1"),
            candidate(LocalClient::Lazer, "realm:a", Some(1), "hard", "2"),
        ],
        &request(),
        None,
    );
    assert!(queue.next(true).is_some());
    assert_eq!(queue.current_source().unwrap().client, LocalClient::Stable);
    assert!(queue.fallback_source());
    assert_eq!(queue.current_source().unwrap().client, LocalClient::Lazer);
    assert!(!queue.fallback_source());
    assert!(queue.previous().is_some());
    assert_eq!(queue.current_source().unwrap().client, LocalClient::Stable);
}

// 移除当前曲后停在原位置的下一首，导航历史已重置（按队列位置回退而非旧历史）。
#[test]
fn removing_current_track_keeps_position_and_resets_history() {
    let mut queue = MusicQueue::build(three_tracks(), &request(), None);
    assert!(queue.select("online:1").is_some());
    assert!(queue.next(false).is_some());
    assert!(queue.next(false).is_some());
    assert_eq!(queue.current().unwrap().info.id, "online:3");
    assert!(queue.remove("online:3"));
    assert_eq!(queue.current().unwrap().info.id, "online:2");
    assert_eq!(queue.previous().unwrap().info.id, "online:1");
    assert!(!queue.remove("online:3"));
    assert!(queue.remove("online:1"));
    assert!(queue.remove("online:2"));
    assert!(queue.current().is_none());
    assert!(queue.next(false).is_none());
}

// 追加模式按曲目 ID 原位合并并保持播放位置；替换模式清空队列并停止播放。
#[test]
fn append_rebuild_merges_in_place_and_replace_clears_queue() {
    let mut queue = MusicQueue::build(
        vec![
            candidate(LocalClient::Stable, "a", Some(1), "a", "1"),
            candidate(LocalClient::Stable, "b", Some(2), "b", "2"),
        ],
        &request(),
        None,
    );
    assert!(queue.select("online:2").is_some());
    let scan = vec![
        candidate(LocalClient::Stable, "b", Some(2), "b", "2"),
        candidate(LocalClient::Lazer, "realm:b", Some(2), "hard", "3"),
        candidate(LocalClient::Stable, "c", Some(3), "c", "4"),
    ];
    let mut append = request();
    append.append = true;
    queue.rebuild(scan, &append, None);
    assert_eq!(queue.total(), 3);
    let ids: Vec<_> = queue.tracks().iter().map(|t| t.info.id.as_str()).collect();
    assert_eq!(ids, ["online:1", "online:2", "online:3"]);
    assert_eq!(queue.current().unwrap().info.id, "online:2");
    assert_eq!(queue.tracks()[1].assets.len(), 2);
    queue.rebuild(
        vec![candidate(LocalClient::Stable, "c", Some(3), "c", "4")],
        &request(),
        None,
    );
    assert_eq!(queue.total(), 1);
    assert!(queue.current().is_none());
}

// 公开队列保留收藏夹未命中条目数的统计。
#[test]
fn queue_reports_missing_collection_entries() {
    let entry = CollectionEntry {
        id: "e".into(),
        beatmap_id: None,
        beatmapset_id: None,
        checksum: Some("missing".into()),
        ruleset: None,
        difficulty_name: "".into(),
        title: "".into(),
        artist: "".into(),
        creator: "".into(),
        resolved: false,
    };
    let queue = MusicQueue::build(
        vec![candidate(LocalClient::Stable, "a", Some(1), "a", "abcd")],
        &request(),
        Some(&[entry]),
    );
    assert_eq!(queue.total(), 0);
    assert_eq!(queue.missing(), 1);
}

fn three_tracks() -> Vec<MusicCandidate> {
    vec![
        candidate(LocalClient::Stable, "a", Some(1), "a", "1"),
        candidate(LocalClient::Stable, "b", Some(2), "b", "2"),
        candidate(LocalClient::Stable, "c", Some(3), "c", "3"),
    ]
}
