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

#[cfg(test)]
mod tests {
    use super::{parse_u64, required_query};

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
}
