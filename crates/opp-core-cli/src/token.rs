//! 访问令牌的生成与持久化。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use uuid::Uuid;

/// 生成 64 个十六进制字符的访问令牌（两个 UUID 拼接）。
pub fn generate() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

/// 读取已有令牌（去首尾空白）；文件不存在或内容为空时生成新令牌并写入。
pub fn load_or_create(path: &Path) -> std::io::Result<String> {
    if let Ok(existing) = fs::read_to_string(path) {
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    let token = generate();
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    writeln!(file, "{token}")?;
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::{generate, load_or_create};
    use std::fs;
    use std::path::PathBuf;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "oppcore-cli-{name}-{}.token",
            uuid::Uuid::new_v4().simple()
        ))
    }

    #[test]
    fn generated_token_is_64_hex_chars_and_unique() {
        let first = generate();
        let second = generate();
        assert_eq!(first.len(), 64);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }

    #[test]
    fn load_or_create_reuses_existing_content() {
        let path = temp_path("reuse");
        fs::write(&path, "  existing-token  \n").unwrap();
        assert_eq!(load_or_create(&path).unwrap(), "existing-token");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn load_or_create_creates_missing_file() {
        let path = temp_path("create");
        let token = load_or_create(&path).unwrap();
        assert_eq!(token.len(), 64);
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(fs::read_to_string(&path).unwrap().trim(), token);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn load_or_create_regenerates_blank_file() {
        let path = temp_path("blank");
        fs::write(&path, "   \n").unwrap();
        let token = load_or_create(&path).unwrap();
        assert_eq!(token.len(), 64);
        let _ = fs::remove_file(&path);
    }
}
