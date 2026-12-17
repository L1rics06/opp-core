//! 赛事图池的共享数据模型与来源地址校验。
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::error::{CommandError, CommandResult};
use url::Url;

/// rino 图池支持的阶段 ID 与中文标签对照，既用于引用校验，也用于标题展示。
pub const CATEGORIES: [(&str, &str); 6] = [
    ("qualification", "资格赛"),
    ("ro16", "十六强"),
    ("quarterfinals", "四分之一决赛"),
    ("semifinals", "半决赛"),
    ("finals", "决赛"),
    ("grandfinals", "总决赛"),
];

/// RomAI 图池 ID 必须形如 Mongo ObjectId（24 位十六进制）。
pub fn is_romai_pool_id(id: &str) -> bool {
    id.len() == 24 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 唯一确定一个图池来源的引用，同时充当收藏夹与图池之间的关联键。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TournamentPoolRef {
    /// 来源类型：`opp`（标准 JSON 文档导入）、`rino`（赛事接口）或 `romai`（RomAI 图池库）。
    pub provider: String,
    /// rino 赛季，仅允许 `s1`/`s2`；其余来源必须留空。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub season: String,
    /// rino 阶段，取值必须是 `CATEGORIES` 中的 ID；其余来源必须留空。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category: String,
    /// `opp` 来源的图池文档地址（须为公开 HTTPS）；其余来源必须为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// `romai` 来源的图池 ID（RomAI 数据集中的 Mongo ObjectId，24 位十六进制）；
    /// 其余来源必须为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool_id: Option<String>,
}

impl TournamentPoolRef {
    /// 校验引用自身的合法组合：`opp` 只校验公开 HTTPS 来源地址，
    /// `rino` 强制限定赛季与阶段枚举，`romai` 只要求 24 位十六进制图池 ID；
    /// 三种来源都不允许携带其余来源的字段。
    pub fn validate(&self) -> CommandResult<()> {
        // `opp` 分支：赛季与阶段留空，仅要求来源地址本身合法可访问。
        if self.provider == "opp" && self.season.is_empty() && self.category.is_empty() {
            return source_url(self.url.as_deref().unwrap_or("")).map(|_| ());
        }
        // `romai` 分支：仅要求图池 ID 形如 Mongo ObjectId（24 位十六进制）。
        if self.provider == "romai"
            && self.season.is_empty()
            && self.category.is_empty()
            && self.url.is_none()
            && self.pool_id.as_deref().is_some_and(is_romai_pool_id)
        {
            return Ok(());
        }
        // 其余输入一律按 rino 的严格枚举校验，任一条件不满足即整体拒绝。
        if self.provider != "rino"
            || self.url.is_some()
            || self.pool_id.is_some()
            || !matches!(self.season.as_str(), "s1" | "s2")
            || !CATEGORIES.iter().any(|(id, _)| *id == self.category)
        {
            return Err(CommandError::new(
                "INVALID_TOURNAMENT_POOL",
                "不支持的比赛、赛季或阶段",
            ));
        }
        Ok(())
    }

    /// 生成稳定的来源标识：收藏夹据此识别同一图池、避免重复建夹；
    /// `opp` 把规范化后的 URL 拼入标识，`romai` 使用图池 ID，
    /// `rino` 使用“提供方:赛季:阶段”三元组。
    pub fn source_id(&self) -> String {
        if self.provider == "opp" {
            let url = source_url(self.url.as_deref().unwrap_or(""));
            return format!(
                "tournament:opp:{}",
                url.map(|u| u.to_string()).unwrap_or_default()
            );
        }
        if self.provider == "romai" {
            return format!(
                "tournament:romai:{}",
                self.pool_id.clone().unwrap_or_default()
            );
        }
        format!(
            "tournament:{}:{}:{}",
            self.provider, self.season, self.category
        )
    }

    /// rino 图池的展示标题（固定“ASC 星域杯”前缀，阶段转中文标签）；
    /// 标准文档图池不用此方法，标题取自文档自身 `title` 字段。
    pub fn title(&self) -> String {
        let category = CATEGORIES
            .iter()
            .find(|(id, _)| *id == self.category)
            .map(|(_, label)| *label)
            .unwrap_or(&self.category);
        format!("ASC 星域杯 {} {category}", self.season.to_uppercase())
    }
}

/// 星域杯图位指定的 lazer Mod 及可选设置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TournamentMod {
    pub acronym: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<serde_json::Map<String, serde_json::Value>>,
}

/// 图池自述的比赛信息（均可选），来自标准文档字段或 rino 接口回填。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TournamentInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tournament: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

fn invalid(message: &str) -> CommandError {
    CommandError::new("INVALID_OPP_POOL", message)
}

/// 判断 IPv4 是否为可公开访问地址：排除私网、回环、链路本地、广播、文档段、
/// 0.0.0.0/8、组播及以上、CGNAT（100.64/10）、192.0.0.0/24 与 198.18/15 基准测试段。
fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || a == 0
        || a >= 224
        || (a == 100 && (64..=127).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (b == 18 || b == 19)))
}

/// 仅接受 2000::/3 全局单播地址；额外排除 6to4（2002::/16）、文档段
/// （2001:db8::/32、3fff::/20）以及 2001:0000-01ff 特殊用途段。
fn public_v6(ip: Ipv6Addr) -> bool {
    // Only global unicast; exclude documentation and transition/special-use ranges.
    let s = ip.segments();
    (s[0] & 0xe000) == 0x2000
        && s[0] != 0x2002
        && !(s[0] == 0x2001 && (s[1] < 0x200 || s[1] == 0xdb8))
        && !(s[0] == 0x3fff && s[1] < 0x1000)
}

/// IP 是否公开可访问，供来源 URL 与 DNS 解析结果统一校验。
pub fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip),
    }
}

/// 校验并接受图池来源 URL（SSRF 防线）：长度不超过 1800、无凭据、无片段、
/// 仅 443 端口的 HTTPS 地址；IP 直连须为公开地址，域名须含点且排除
/// `localhost`/`.localhost`/`.local` 等本地域名。
pub fn source_url(raw: &str) -> CommandResult<Url> {
    let url = Url::parse(raw).map_err(|_| invalid("图池来源必须是公开 HTTPS 地址"))?;
    if raw.len() > 1800
        || url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port().is_some_and(|p| p != 443)
    {
        return Err(invalid(
            "图池来源必须是无凭据、无片段的公开 HTTPS 地址（443 端口）",
        ));
    }
    match url.host() {
        Some(url::Host::Ipv4(ip)) if !public_v4(ip) => return Err(invalid("不能访问非公开地址")),
        Some(url::Host::Ipv6(ip)) if !public_v6(ip) => return Err(invalid("不能访问非公开地址")),
        Some(url::Host::Domain(host))
            if host == "localhost"
                || host.ends_with(".localhost")
                || host.ends_with(".local")
                || !host.contains('.') =>
        {
            return Err(invalid("不能访问本地地址"));
        }
        _ => {}
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::{TournamentPoolRef, public_ip, source_url};

    /// RomAI 引用：24 位十六进制图池 ID 合法，携带其余来源字段或格式错误均拒绝；
    /// 来源标识形如 `tournament:romai:<pool_id>`。
    #[test]
    fn romai_reference_requires_a_object_id_and_exclusive_fields() {
        let reference = TournamentPoolRef {
            url: None,
            pool_id: Some("6649b30ad5efb507e7b8d7b5".into()),
            provider: "romai".into(),
            season: String::new(),
            category: String::new(),
        };
        assert!(reference.validate().is_ok());
        assert_eq!(
            reference.source_id(),
            "tournament:romai:6649b30ad5efb507e7b8d7b5"
        );
        // ID 非法（长度不足 / 非十六进制）或混入 rino/opp 字段一律拒绝。
        for bad in [
            TournamentPoolRef {
                pool_id: Some("short".into()),
                ..reference.clone()
            },
            TournamentPoolRef {
                pool_id: Some("zz49b30ad5efb507e7b8d7zz".into()),
                ..reference.clone()
            },
            TournamentPoolRef {
                season: "s1".into(),
                ..reference.clone()
            },
            TournamentPoolRef {
                url: Some("https://example.com".into()),
                ..reference.clone()
            },
            TournamentPoolRef {
                pool_id: None,
                ..reference
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }

    /// 序列化兼容：旧持久化引用（无 pool_id 字段）可反序列化；romai 引用序列化
    /// 后只携带 provider 与 pool_id，且能往返。
    #[test]
    fn romai_references_serialize_compactly_and_old_refs_still_parse() {
        let legacy: TournamentPoolRef =
            serde_json::from_str(r#"{"provider":"rino","season":"s1","category":"finals"}"#)
                .unwrap();
        assert_eq!(legacy.provider, "rino");
        assert_eq!(legacy.pool_id, None);
        let romai = TournamentPoolRef {
            url: None,
            pool_id: Some("6649b30ad5efb507e7b8d7b5".into()),
            provider: "romai".into(),
            season: String::new(),
            category: String::new(),
        };
        let encoded = serde_json::to_string(&romai).unwrap();
        assert_eq!(
            encoded,
            r#"{"provider":"romai","pool_id":"6649b30ad5efb507e7b8d7b5"}"#
        );
        assert_eq!(
            serde_json::from_str::<TournamentPoolRef>(&encoded).unwrap(),
            romai
        );
    }

    /// 私有、特殊与映射地址（含 IPv4-mapped IPv6、6to4 内嵌地址）不得作为公开来源。
    #[test]
    fn public_sources_exclude_private_special_and_mapped_addresses() {
        for address in [
            "0.0.0.0",
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "198.18.0.1",
            "192.0.2.1",
            "224.0.0.1",
            "::1",
            "::",
            "fc00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "2001:db8::1",
            "2002:7f00:1::1",
        ] {
            assert!(!public_ip(address.parse().unwrap()), "{address}");
        }
        for address in ["1.1.1.1", "8.8.8.8", "2606:4700:4700::1111"] {
            assert!(public_ip(address.parse().unwrap()));
        }
        for source in [
            "https://localhost/pool",
            "https://host.local/pool",
            "https://example.com:8443/pool",
            "https://[::1]/pool",
            "file:///pool.json",
        ] {
            assert!(source_url(source).is_err());
        }
    }
}
