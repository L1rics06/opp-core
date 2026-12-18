//! 路径与查询参数解析的小工具：校验失败统一返回 `INVALID_ARGS`。

use crate::error::{CommandError, CommandResult};

/// 解析必须为 `u64` 的路径参数。
pub(super) fn parse_u64(value: &str, field: &'static str) -> CommandResult<u64> {
    value
        .parse::<u64>()
        .map_err(|_| CommandError::invalid_args(field, "必须是非负整数"))
}

/// 从原始查询串中取必填参数（做百分号解码）；缺失或为空白时报 `INVALID_ARGS`。
pub(super) fn required_query(
    raw_query: Option<String>,
    field: &'static str,
) -> CommandResult<String> {
    let value = raw_query
        .as_deref()
        .map(|raw| {
            url::form_urlencoded::parse(raw.as_bytes())
                .find(|(key, _)| key == field)
                .map(|(_, value)| value.into_owned())
        })
        .unwrap_or_default();
    match value {
        Some(value) if !value.trim().is_empty() => Ok(value),
        _ => Err(CommandError::invalid_args(field, "缺少必填参数")),
    }
}

/// 从原始查询串中取可选参数（做百分号解码）；缺失或为空白时返回 `None`。
pub(super) fn optional_query(
    raw_query: Option<String>,
    field: &'static str,
) -> CommandResult<Option<String>> {
    let value = raw_query
        .as_deref()
        .map(|raw| {
            url::form_urlencoded::parse(raw.as_bytes())
                .find(|(key, _)| key == field)
                .map(|(_, value)| value.into_owned())
        })
        .unwrap_or_default();
    Ok(value.filter(|value| !value.trim().is_empty()))
}

/// 解析可选布尔查询参数：只接受 `true`/`false`，其余值报 `INVALID_ARGS`。
pub(super) fn optional_bool(
    raw_query: Option<String>,
    field: &'static str,
    default_value: bool,
) -> CommandResult<bool> {
    match optional_query(raw_query, field)? {
        None => Ok(default_value),
        Some(value) => match value.as_str() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err(CommandError::invalid_args(field, "必须是 true 或 false")),
        },
    }
}

/// 解析必须为 `u32` 的查询参数。
pub(super) fn parse_u32(value: &str, field: &'static str) -> CommandResult<u32> {
    value
        .parse::<u32>()
        .map_err(|_| CommandError::invalid_args(field, "必须是非负整数"))
}

/// 解析必须为 `u8` 的查询参数。
pub(super) fn parse_u8(value: &str, field: &'static str) -> CommandResult<u8> {
    value
        .parse::<u8>()
        .map_err(|_| CommandError::invalid_args(field, "必须是不超过 255 的非负整数"))
}

#[cfg(test)]
mod tests {
    use super::{optional_bool, parse_u8, parse_u32, parse_u64, required_query};

    #[test]
    fn rejects_non_numeric_ids() {
        assert!(parse_u64("abc", "medal_id").is_err());
        assert!(parse_u64("-1", "medal_id").is_err());
        assert_eq!(parse_u64("42", "medal_id").unwrap(), 42);
    }

    #[test]
    fn missing_or_blank_query_params_are_invalid() {
        assert!(required_query(None, "link").is_err());
        assert!(required_query(Some(String::new()), "link").is_err());
        assert!(required_query(Some("other=1".into()), "link").is_err());
        assert_eq!(
            required_query(Some("a=1&link=https%3A%2F%2Fx.test".into()), "link").unwrap(),
            "https://x.test"
        );
    }

    #[test]
    fn optional_bool_accepts_only_true_and_false() {
        assert!(!optional_bool(None, "force_refresh", false).unwrap());
        assert!(!optional_bool(Some("other=1".into()), "force_refresh", false).unwrap());
        assert!(optional_bool(Some("force_refresh=true".into()), "force_refresh", false).unwrap());
        assert!(!optional_bool(Some("force_refresh=false".into()), "force_refresh", true).unwrap());
        assert!(optional_bool(Some("force_refresh=maybe".into()), "force_refresh", false).is_err());
    }

    #[test]
    fn numeric_query_parsers_reject_out_of_range_values() {
        assert!(parse_u32("abc", "offset").is_err());
        assert_eq!(parse_u32("7", "offset").unwrap(), 7);
        assert!(parse_u8("256", "limit").is_err());
        assert_eq!(parse_u8("50", "limit").unwrap(), 50);
    }
}
