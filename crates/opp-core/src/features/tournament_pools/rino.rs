//! rino 图池来源：请求 ASC 星域杯官方 `map-selections` 接口的 v2 数据，
//! 按 `season`/`category` 过滤，仅接受 `approved` 与 `padding` 均为 true 的记录。
use std::{collections::HashSet, time::Duration};

use futures_util::StreamExt;
use serde::Deserialize;

use super::models::{TournamentMod, TournamentPool, TournamentPoolEntry, TournamentPoolRef};
use crate::{
    error::{CommandError, CommandResult},
    infrastructure::logging::{finish_span, global},
};

const ENDPOINT: &str = "https://rino.ink/api/map-selections";
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Deserialize)]
struct Response {
    success: bool,
    data: Vec<Selection>,
}

/// 接口返回的单条选图记录（wire 格式为 camelCase）；
/// `is_custome`/`is_origin` 是上游接口的既有拼写，必须原样映射、不能“修正”。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Selection {
    beatmap_id: i32,
    mod_group: String,
    mod_position: u32,
    mod_raw_json: Vec<TournamentMod>,
    season: String,
    category: String,
    approved: bool,
    padding: bool,
    selected_by: Option<String>,
    selected_by_username: Option<String>,
    comment: Option<String>,
    #[serde(default)]
    is_custome: bool,
    #[serde(default)]
    is_origin: bool,
}

/// 校验 rino 接口响应并转换为图池：响应不超过 500 条，逐条要求 `approved` 与
/// `padding` 为 true、赛季/阶段与引用一致且 (组别, 序号) 不重复；
/// 条目按 NM、HD、HR、DT、FM、LZ、TB 的固定顺序排序（未知类型排在最后）。
pub(super) fn decode(bytes: &[u8], reference: &TournamentPoolRef) -> CommandResult<TournamentPool> {
    reference.validate()?;
    let response: Response = serde_json::from_slice(bytes)
        .map_err(|e| CommandError::from_error("INVALID_TOURNAMENT_RESPONSE", e))?;
    if !response.success || response.data.len() > 500 {
        return Err(CommandError::new(
            "INVALID_TOURNAMENT_RESPONSE",
            "比赛接口返回失败或图池过大",
        ));
    }
    let mut slots = HashSet::new();
    let mut entries = Vec::new();
    for item in response.data {
        if item.beatmap_id <= 0
            || item.mod_position == 0
            || item.mod_group.is_empty()
            || item.mod_group.trim() != item.mod_group
            || item.mod_group.len() > 32
            || !item.approved
            || !item.padding
            || item.season != reference.season
            || item.category != reference.category
            || !slots.insert((item.mod_group.clone(), item.mod_position))
        {
            return Err(CommandError::new(
                "INVALID_TOURNAMENT_RESPONSE",
                "图池包含无效谱面、重复图位或不匹配的阶段",
            ));
        }
        entries.push(TournamentPoolEntry {
            beatmap_id: item.beatmap_id,
            selection_type: item.mod_group,
            position: item.mod_position,
            mods: Some(item.mod_raw_json),
            selected_by: item.selected_by,
            selected_by_name: item.selected_by_username,
            comment: item.comment.unwrap_or_default(),
            is_custom: item.is_custome,
            is_original: item.is_origin,
            beatmap: None,
            resolution_error: None,
        });
    }
    let rank = |label: &str| {
        ["NM", "HD", "HR", "DT", "FM", "LZ", "TB"]
            .iter()
            .position(|item| *item == label)
            .unwrap_or(7)
    };
    entries.sort_by(|a, b| {
        (rank(&a.selection_type), &a.selection_type, a.position).cmp(&(
            rank(&b.selection_type),
            &b.selection_type,
            b.position,
        ))
    });
    Ok(TournamentPool {
        reference: reference.clone(),
        title: reference.title(),
        info: super::models::TournamentInfo {
            tournament: Some("ASC 星域杯".into()),
            season: Some(reference.season.clone()),
            category: Some(reference.category.clone()),
        },
        entries,
    })
}

/// 请求 rino 接口：固定端点附加 `season`/`category` 查询参数（`approved`、`padding`
/// 恒为 true），不跟随重定向，流式读取上限 2 MiB，成功后交由 `decode` 校验。
pub(super) async fn fetch(reference: &TournamentPoolRef) -> CommandResult<TournamentPool> {
    let span = global().map(|logger| logger.operation("tournament_pools", "fetch_rino"));
    let result = async {
        reference.validate()?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("OPP/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| CommandError::from_error("TOURNAMENT_NETWORK_ERROR", e))?;
        let response = client
            .get(ENDPOINT)
            .query(&[
                ("season", reference.season.as_str()),
                ("category", reference.category.as_str()),
                ("approved", "true"),
                ("padding", "true"),
            ])
            .send()
            .await;
        if let Some(span) = &span {
            span.http_request(
                "GET",
                ENDPOINT,
                response.as_ref().ok().map(|r| r.status().as_u16()),
            );
        }
        let response =
            response.map_err(|e| CommandError::from_error("TOURNAMENT_NETWORK_ERROR", e))?;
        if !response.status().is_success() {
            return Err(CommandError::new(
                "TOURNAMENT_NETWORK_ERROR",
                format!("比赛接口请求失败：{}", response.status()),
            ));
        }
        let mut stream = response.bytes_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk =
                chunk.map_err(|e| CommandError::from_error("TOURNAMENT_NETWORK_ERROR", e))?;
            if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(CommandError::new(
                    "INVALID_TOURNAMENT_RESPONSE",
                    "比赛接口响应过大",
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        decode(&bytes, reference)
    }
    .await;
    finish_span(span, result)
}

// 离线解析回归：只覆盖 decode 的校验与转换，不发网络请求。
#[cfg(test)]
mod tests {
    use super::*;

    fn reference() -> TournamentPoolRef {
        TournamentPoolRef {
            provider: "rino".into(),
            season: "s2".into(),
            category: "finals".into(),
            url: None,
            pool_id: None,
        }
    }

    /// 一条通过全部校验的最小选图记录，字段名与 wire 格式一致。
    fn selection() -> serde_json::Value {
        serde_json::json!({
            "beatmapId": 3299389,
            "modGroup": "NM",
            "modPosition": 1,
            "modRawJson": [{ "acronym": "NM" }],
            "season": "s2",
            "category": "finals",
            "approved": true,
            "padding": true,
            "selectedBy": null,
            "selectedByUsername": null,
            "comment": null,
            "isCustome": false,
            "isOrigin": false
        })
    }

    fn encode(data: Vec<serde_json::Value>, success: bool) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({ "success": success, "data": data })).unwrap()
    }

    #[test]
    fn decodes_entries_with_wire_spelling_and_fixed_order() {
        let mut nm2 = selection();
        nm2["beatmapId"] = serde_json::json!(3299406);
        nm2["modPosition"] = serde_json::json!(2);
        nm2["isCustome"] = serde_json::json!(true);
        nm2["isOrigin"] = serde_json::json!(true);
        nm2["selectedBy"] = serde_json::json!("42");
        nm2["selectedByUsername"] = serde_json::json!("Rians");
        let dt = serde_json::json!({
            "beatmapId": 546514, "modGroup": "DT", "modPosition": 1,
            "modRawJson": [{ "acronym": "DT", "settings": { "speed": 1.5 } }],
            "season": "s2", "category": "finals", "approved": true, "padding": true,
            "comment": "tie"
        });
        let tb = serde_json::json!({
            "beatmapId": 3299464, "modGroup": "TB", "modPosition": 1,
            "modRawJson": [], "season": "s2", "category": "finals",
            "approved": true, "padding": true
        });
        // 刻意乱序：解码后必须按 NM、HD、HR、DT、FM、LZ、TB 排序。
        let pool = decode(&encode(vec![dt, tb, nm2, selection()], true), &reference()).unwrap();
        assert_eq!(pool.title, "ASC 星域杯 S2 决赛");
        assert_eq!(pool.info.tournament.as_deref(), Some("ASC 星域杯"));
        let labels: Vec<String> = pool
            .entries
            .iter()
            .map(|entry| format!("{}{}", entry.selection_type, entry.position))
            .collect();
        assert_eq!(labels, vec!["NM1", "NM2", "DT1", "TB1"]);
        let custom = &pool.entries[1];
        assert!(custom.is_custom && custom.is_original);
        assert_eq!(custom.selected_by.as_deref(), Some("42"));
        assert_eq!(custom.selected_by_name.as_deref(), Some("Rians"));
        assert_eq!(custom.mods.as_ref().unwrap()[0].acronym, "NM");
        // comment 缺省时为空字符串。
        assert_eq!(pool.entries[0].comment, "");
        assert_eq!(pool.entries[2].comment, "tie");
        assert!(pool.entries.iter().all(|entry| entry.beatmap.is_none()));
    }

    #[test]
    fn rejects_malformed_failed_or_oversized_responses() {
        let reference = reference();
        let error = decode(b"not json", &reference).unwrap_err();
        assert_eq!(error.code, "INVALID_TOURNAMENT_RESPONSE");
        let error = decode(&encode(vec![selection()], false), &reference).unwrap_err();
        assert_eq!(error.code, "INVALID_TOURNAMENT_RESPONSE");
        let data: Vec<_> = (1..=501)
            .map(|position| {
                let mut item = selection();
                item["beatmapId"] = serde_json::json!(position);
                item["modPosition"] = serde_json::json!(position);
                item
            })
            .collect();
        let error = decode(&encode(data, true), &reference).unwrap_err();
        assert_eq!(error.code, "INVALID_TOURNAMENT_RESPONSE");
    }

    #[test]
    fn rejects_invalid_entries_mismatches_and_duplicate_slots() {
        let reference = reference();
        let mut mismatch = selection();
        mismatch["category"] = serde_json::json!("semifinals");
        let mut season = selection();
        season["season"] = serde_json::json!("s1");
        let mut unapproved = selection();
        unapproved["approved"] = serde_json::json!(false);
        let mut unpadded = selection();
        unpadded["padding"] = serde_json::json!(false);
        let mut zero_id = selection();
        zero_id["beatmapId"] = serde_json::json!(0);
        let mut zero_position = selection();
        zero_position["modPosition"] = serde_json::json!(0);
        let mut blank_group = selection();
        blank_group["modGroup"] = serde_json::json!(" ");
        for (name, item) in [
            ("category", mismatch),
            ("season", season),
            ("approved", unapproved),
            ("padding", unpadded),
            ("beatmapId", zero_id),
            ("modPosition", zero_position),
            ("modGroup", blank_group),
        ] {
            let error = decode(&encode(vec![item], true), &reference).unwrap_err();
            assert_eq!(error.code, "INVALID_TOURNAMENT_RESPONSE", "{name}");
        }
        let duplicate = selection();
        let error = decode(
            &encode(vec![duplicate.clone(), duplicate], true),
            &reference,
        )
        .unwrap_err();
        assert_eq!(error.code, "INVALID_TOURNAMENT_RESPONSE");
    }

    #[test]
    fn rejects_invalid_references() {
        let mut invalid = reference();
        invalid.category = "playoffs".into();
        let error = decode(&encode(vec![selection()], true), &invalid).unwrap_err();
        assert_eq!(error.code, "INVALID_TOURNAMENT_POOL");
    }
}
