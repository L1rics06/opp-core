//! Public OPP mappool v1 documents. DNS is validated and pinned for each request.
use crate::domain::{public_ip, source_url};

use super::models::*;
use crate::{
    error::{CommandError, CommandResult},
    infrastructure::logging::{finish_span, global},
};
use futures_util::StreamExt;
use serde::Deserialize;
use std::{collections::HashSet, net::SocketAddr, time::Duration};

fn invalid(message: &str) -> CommandError {
    CommandError::new("INVALID_OPP_POOL", message)
}

/// OPP 标准 mappool v1 文档结构；`deny_unknown_fields` 使未知字段直接解析失败。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    title: String,
    #[serde(default)]
    ruleset: Option<String>,
    #[serde(default)]
    tournament: Option<String>,
    #[serde(default)]
    season: Option<String>,
    #[serde(default)]
    category: Option<String>,
    entries: Vec<Entry>,
}

/// 文档中的单个图位；除 `beatmap_id`/`selection_type`/`position` 外的字段均可省略。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    beatmap_id: i32,
    selection_type: String,
    position: u32,
    #[serde(default)]
    selected_by: Option<String>,
    #[serde(default)]
    selected_by_name: Option<String>,
    #[serde(default)]
    comment: Option<String>,
    #[serde(default)]
    is_custom: bool,
    #[serde(default)]
    is_original: bool,
}

/// 解析并严格校验 OPP 标准 v1 文档：仅接受版本 1 与 osu!standard；标题与比赛信息
/// 有长度上限，条目不超过 500，`selection_type` 不得有首尾空白且 (类型, 序号) 不得重复。
pub(super) fn decode(bytes: &[u8], reference: &TournamentPoolRef) -> CommandResult<TournamentPool> {
    reference.validate()?;
    let doc: Document = serde_json::from_slice(bytes)
        .map_err(|e| CommandError::from_error("INVALID_OPP_POOL", e))?;
    if doc.version != 1 || doc.ruleset.as_deref().is_some_and(|r| r != "osu") {
        return Err(invalid("仅支持 OPP URI 标准 v1 和 osu!standard"));
    }
    if doc.title.trim().is_empty()
        || doc.title.chars().count() > 120
        || doc.entries.len() > 500
        || [&doc.tournament, &doc.season, &doc.category]
            .iter()
            .any(|s| s.as_ref().is_some_and(|s| s.chars().count() > 120))
    {
        return Err(invalid("图池标题、比赛信息或条目数量无效"));
    }
    let mut slots = HashSet::new();
    let mut entries = Vec::new();
    for entry in doc.entries {
        if entry.beatmap_id <= 0
            || entry.position == 0
            || entry.selection_type.trim().is_empty()
            || entry.selection_type.len() > 32
            || entry.selection_type.trim() != entry.selection_type
            || !slots.insert((entry.selection_type.clone(), entry.position))
            || entry
                .comment
                .as_ref()
                .is_some_and(|c| c.chars().count() > 30_000)
            || [&entry.selected_by, &entry.selected_by_name]
                .iter()
                .any(|s| s.as_ref().is_some_and(|s| s.chars().count() > 120))
        {
            return Err(invalid("图池包含非法谱面、重复图位或过长文本"));
        }
        entries.push(TournamentPoolEntry {
            beatmap_id: entry.beatmap_id,
            selection_type: entry.selection_type,
            position: entry.position,
            mods: None,
            selected_by: entry.selected_by,
            selected_by_name: entry.selected_by_name,
            comment: entry.comment.unwrap_or_default(),
            is_custom: entry.is_custom,
            is_original: entry.is_original,
            beatmap: None,
            resolution_error: None,
        });
    }
    Ok(TournamentPool {
        reference: reference.clone(),
        title: doc.title.trim().into(),
        info: TournamentInfo {
            tournament: doc.tournament,
            season: doc.season,
            category: doc.category,
        },
        entries,
    })
}

/// 拉取标准图池文档：先自行解析 DNS 并要求全部结果为公开地址，再用
/// `resolve_to_addrs` 把连接钉死到这些地址（防 DNS rebinding / 解析结果被调包）；
/// 全程不走代理、不跟随重定向，流式读取上限 2 MiB。
pub(super) async fn fetch(reference: &TournamentPoolRef) -> CommandResult<TournamentPool> {
    let span = global().map(|log| log.operation("tournament_pools", "fetch_standard"));
    let result = async {
        reference.validate()?;
        let url = source_url(reference.url.as_deref().unwrap_or(""))?;
        let host = url.host_str().unwrap_or_default();
        let addresses: Vec<SocketAddr> = match url.host() {
            Some(url::Host::Ipv4(ip)) => vec![SocketAddr::new(ip.into(), 443)],
            Some(url::Host::Ipv6(ip)) => vec![SocketAddr::new(ip.into(), 443)],
            _ => tokio::time::timeout(
                Duration::from_secs(10),
                tokio::net::lookup_host((host, 443)),
            )
            .await
            .map_err(|_| invalid("来源域名解析超时"))??
            .collect(),
        };
        if addresses.is_empty() || addresses.iter().any(|a| !public_ip(a.ip())) {
            return Err(invalid("来源域名必须仅解析到公开地址"));
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .resolve_to_addrs(host, &addresses)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .user_agent(concat!("OPP/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| CommandError::from_error("TOURNAMENT_NETWORK_ERROR", e))?;
        let response = client.get(url.clone()).send().await;
        if let Some(span) = &span {
            span.http_request(
                "GET",
                &format!("{}{}", url.origin().ascii_serialization(), url.path()),
                response.as_ref().ok().map(|r| r.status().as_u16()),
            );
        }
        let response = response
            .map_err(|e| CommandError::from_error("TOURNAMENT_NETWORK_ERROR", e.without_url()))?;
        if !response.status().is_success() {
            return Err(invalid("图池请求失败或发生重定向"));
        }
        let mut stream = response.bytes_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| {
                CommandError::from_error("TOURNAMENT_NETWORK_ERROR", e.without_url())
            })?;
            if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
                return Err(invalid("图池响应超过 2 MiB"));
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
            provider: "opp".into(),
            season: String::new(),
            category: String::new(),
            url: Some("https://pool.example.com/pool.json".into()),
            pool_id: None,
        }
    }

    fn document(entries: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "version": 1,
            "title": "Sample Cup Finals",
            "ruleset": "osu",
            "tournament": "Sample Cup",
            "season": "2026",
            "category": "finals",
            "entries": entries,
        })
    }

    fn entry(beatmap_id: i32, selection_type: &str, position: u32) -> serde_json::Value {
        serde_json::json!({
            "beatmap_id": beatmap_id,
            "selection_type": selection_type,
            "position": position,
        })
    }

    #[test]
    fn decodes_v1_documents_with_optional_fields() {
        let doc = document(vec![
            entry(3299389, "NM", 1),
            serde_json::json!({
                "beatmap_id": 546514,
                "selection_type": "DT",
                "position": 1,
                "selected_by": "42",
                "selected_by_name": "Rians",
                "comment": "tie breaker",
                "is_custom": true,
                "is_original": true,
            }),
        ]);
        let pool = decode(&serde_json::to_vec(&doc).unwrap(), &reference()).unwrap();
        assert_eq!(pool.title, "Sample Cup Finals");
        assert_eq!(pool.info.tournament.as_deref(), Some("Sample Cup"));
        assert_eq!(pool.entries.len(), 2);
        let dt = &pool.entries[1];
        assert_eq!(dt.selection_type, "DT");
        assert_eq!(dt.comment, "tie breaker");
        assert_eq!(dt.selected_by_name.as_deref(), Some("Rians"));
        assert!(dt.is_custom && dt.is_original);
        // 缺省的可选字段回填为默认值。
        let nm = &pool.entries[0];
        assert_eq!(nm.comment, "");
        assert!(!nm.is_custom);
        assert!(nm.mods.is_none() && nm.beatmap.is_none() && nm.resolution_error.is_none());
        // ruleset 字段可省略，省略时不作规则集限制。
        let mut no_ruleset = document(vec![entry(1, "NM", 1)]);
        no_ruleset.as_object_mut().unwrap().remove("ruleset");
        assert!(
            decode(&serde_json::to_vec(&no_ruleset).unwrap(), &reference()).is_ok(),
            "missing ruleset is allowed"
        );
    }

    #[test]
    fn rejects_unknown_fields_versions_and_rulesets() {
        let reference = reference();
        let error = decode(b"{ not json }", &reference).unwrap_err();
        assert_eq!(error.code, "INVALID_OPP_POOL");
        let mut unknown_field = document(vec![entry(1, "NM", 1)]);
        unknown_field["extra"] = serde_json::json!(true);
        let error = decode(&serde_json::to_vec(&unknown_field).unwrap(), &reference).unwrap_err();
        assert_eq!(error.code, "INVALID_OPP_POOL");
        let mut wrong_version = document(vec![entry(1, "NM", 1)]);
        wrong_version["version"] = serde_json::json!(2);
        let mut wrong_ruleset = document(vec![entry(1, "NM", 1)]);
        wrong_ruleset["ruleset"] = serde_json::json!("taiko");
        for (name, doc) in [("version", wrong_version), ("ruleset", wrong_ruleset)] {
            let error = decode(&serde_json::to_vec(&doc).unwrap(), &reference).unwrap_err();
            assert_eq!(error.code, "INVALID_OPP_POOL", "{name}");
        }
    }

    #[test]
    fn rejects_invalid_titles_overlong_text_and_bad_entries() {
        let reference = reference();
        let mut doc = document(vec![entry(1, "NM", 1)]);
        doc["title"] = serde_json::json!("   ");
        let mut long_title = document(vec![entry(1, "NM", 1)]);
        long_title["title"] = serde_json::json!("标".repeat(121));
        let long_comment = document(vec![serde_json::json!({
            "beatmap_id": 1, "selection_type": "NM", "position": 1,
            "comment": "x".repeat(30_001),
        })]);
        for (name, doc) in [
            ("title", doc),
            ("long_title", long_title),
            ("long_comment", long_comment),
        ] {
            let error = decode(&serde_json::to_vec(&doc).unwrap(), &reference).unwrap_err();
            assert_eq!(error.code, "INVALID_OPP_POOL", "{name}");
        }
        for item in [
            entry(0, "NM", 1),
            entry(1, "NM", 0),
            entry(1, " NM ", 1),
            entry(1, "", 1),
        ] {
            let doc = document(vec![item]);
            let error = decode(&serde_json::to_vec(&doc).unwrap(), &reference).unwrap_err();
            assert_eq!(error.code, "INVALID_OPP_POOL");
        }
    }

    #[test]
    fn rejects_duplicate_slots_and_oversized_documents() {
        let reference = reference();
        let error = decode(
            &serde_json::to_vec(&document(vec![entry(1, "NM", 1), entry(2, "NM", 1)])).unwrap(),
            &reference,
        )
        .unwrap_err();
        assert_eq!(error.code, "INVALID_OPP_POOL");
        let entries: Vec<_> = (1..=501)
            .map(|position| entry(position, "NM", position as u32))
            .collect();
        let error =
            decode(&serde_json::to_vec(&document(entries)).unwrap(), &reference).unwrap_err();
        assert_eq!(error.code, "INVALID_OPP_POOL");
    }

    #[test]
    fn requires_a_valid_public_source_reference() {
        let mut invalid = reference();
        invalid.url = Some("http://pool.example.com/pool.json".into());
        let doc = document(vec![entry(1, "NM", 1)]);
        let error = decode(&serde_json::to_vec(&doc).unwrap(), &invalid).unwrap_err();
        assert_eq!(error.code, "INVALID_OPP_POOL");
    }
}
