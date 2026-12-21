//! 文档工具公共层：路径解析、大小/输出限制、统一错误 JSON。

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// 读取结果最多返回的字符数。
pub const MAX_READ_CHARS: usize = 20_000;
/// 文档工具处理的最大文件字节数。
pub const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Read,
    Create,
    Edit,
}

pub fn error_json(message: impl AsRef<str>) -> String {
    json!({ "error": message.as_ref() }).to_string()
}

pub fn home_dir() -> Result<PathBuf, String> {
    ["USERPROFILE", "HOME"]
        .into_iter()
        .filter_map(|key| std::env::var_os(key))
        .map(PathBuf::from)
        .find(|path| !path.as_os_str().is_empty() && path.is_absolute())
        .ok_or_else(|| "找不到用户主目录（USERPROFILE/HOME）".to_owned())
}

/// 绝对路径、相对主目录的路径与 `~` 都可用；与文件工具的口径一致。
pub fn resolve_path(input: &str) -> Result<PathBuf, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("path 不能为空".to_owned());
    }
    let home = home_dir()?;
    let raw = if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        home.join(rest)
    } else if trimmed == "~" {
        home.clone()
    } else {
        PathBuf::from(trimmed)
    };
    if raw.is_absolute() {
        Ok(raw)
    } else {
        Ok(home.join(raw))
    }
}

/// 校验扩展名与路径形态，返回解析后的路径。
pub fn resolve_typed_path(input: &str, extension: &str, tool: &str) -> Result<PathBuf, String> {
    let path = resolve_path(input)?;
    let actual = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase());
    if actual.as_deref() != Some(extension) {
        return Err(format!("{tool} 工具只能处理 .{extension} 文件：{}", path.display()));
    }
    Ok(path)
}

/// 读取已存在的输入文件前调用：存在、是文件、大小受限。
pub fn check_input_file(path: &Path) -> Result<(), String> {
    let metadata = std::fs::metadata(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => format!("文件不存在：{}", path.display()),
        _ => format!("无法访问文件 {}：{error}", path.display()),
    })?;
    if !metadata.is_file() {
        return Err(format!("不是文件：{}", path.display()));
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(format!(
            "文件过大（{} 字节，上限 {} 字节）：{}",
            metadata.len(),
            MAX_FILE_BYTES,
            path.display()
        ));
    }
    Ok(())
}

/// 创建类操作默认不覆盖已有文件。
pub fn ensure_output_available(path: &Path, overwrite: bool) -> Result<(), String> {
    if path.exists() && !overwrite {
        return Err(format!(
            "文件已存在：{}（如要覆盖请传 overwrite=true）",
            path.display()
        ));
    }
    Ok(())
}

pub fn clip_read(text: &str) -> (String, bool) {
    if text.chars().count() <= MAX_READ_CHARS {
        return (text.to_owned(), false);
    }
    let clipped: String = text.chars().take(MAX_READ_CHARS).collect();
    (clipped, true)
}

/// 从 `offset`（按字符计）开始最多返回 [`MAX_READ_CHARS`] 个字符；多页文档用
/// 返回的 `next_offset` 续读。
pub fn read_ok_from(path: &Path, text: &str, offset: usize, extra: Value) -> String {
    let total_chars = text.chars().count();
    let start = offset.min(total_chars);
    let content: String = text.chars().skip(start).take(MAX_READ_CHARS).collect();
    let end = start + content.chars().count();
    let truncated = end < total_chars;
    let mut value = json!({
        "path": path.display().to_string(),
        "content": content,
        "truncated": truncated,
        "offset": start,
        "total_chars": total_chars,
        "next_offset": if truncated { Some(end) } else { None },
    });
    if let (Some(target), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
        for (key, item) in extra {
            target.insert(key.clone(), item.clone());
        }
    }
    value.to_string()
}

/// 把传入的 JSON 数值/布尔/字符串转成 xlsx / 文档中的一个值对象。
pub fn value_to_cell_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_home_relative_and_absolute_paths() {
        let home = home_dir().unwrap();
        assert_eq!(resolve_path("notes/a.pdf").unwrap(), home.join("notes/a.pdf"));
        assert_eq!(resolve_path("~/notes/a.pdf").unwrap(), home.join("notes/a.pdf"));
        let absolute = std::env::temp_dir().join("x.pdf");
        assert_eq!(resolve_path(absolute.to_str().unwrap()).unwrap(), absolute);
        assert!(resolve_path("   ").is_err());
    }

    #[test]
    fn checks_extension_case_insensitively_and_rejects_others() {
        let path = resolve_typed_path("~/Documents/A.DOCX", "docx", "docx").unwrap();
        assert!(path.ends_with("A.DOCX"));
        let error = resolve_typed_path("~/Documents/a.pdf", "docx", "docx").unwrap_err();
        assert!(error.contains(".docx"), "{error}");
    }

    #[test]
    fn clips_long_read_output_to_character_budget() {
        let long = "字".repeat(MAX_READ_CHARS + 5);
        let (clipped, truncated) = clip_read(&long);
        assert!(truncated);
        assert_eq!(clipped.chars().count(), MAX_READ_CHARS);
        let (short, truncated) = clip_read("ok");
        assert!(!truncated);
        assert_eq!(short, "ok");
    }

    #[test]
    fn refused_to_overwrite_existing_output_without_permission() {
        let dir = std::env::temp_dir().join(format!("aitool-doc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("exists.txt");
        std::fs::write(&file, "x").unwrap();
        let error = ensure_output_available(&file, false).unwrap_err();
        assert!(error.contains("overwrite"), "{error}");
        assert!(ensure_output_available(&file, true).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn error_json_is_a_parseable_object() {
        let parsed: Value = serde_json::from_str(&error_json("bad")).unwrap();
        assert_eq!(parsed["error"], "bad");
    }

    #[test]
    fn read_ok_from_pages_through_long_text() {
        let path = std::env::temp_dir().join("aitool-paging.pdf");
        let text = "字".repeat(MAX_READ_CHARS + 5);
        let first: Value = serde_json::from_str(&read_ok_from(&path, &text, 0, json!({}))).unwrap();
        assert_eq!(first["content"].as_str().unwrap().chars().count(), MAX_READ_CHARS);
        assert_eq!(first["truncated"], json!(true));
        assert_eq!(first["offset"], json!(0));
        assert_eq!(first["total_chars"], json!(MAX_READ_CHARS + 5));
        assert_eq!(first["next_offset"], json!(MAX_READ_CHARS));
        let second: Value =
            serde_json::from_str(&read_ok_from(&path, &text, MAX_READ_CHARS, json!({}))).unwrap();
        assert_eq!(second["content"].as_str().unwrap(), "字字字字字");
        assert_eq!(second["truncated"], json!(false));
        assert_eq!(second["next_offset"], Value::Null);
        let past: Value =
            serde_json::from_str(&read_ok_from(&path, &text, usize::MAX, json!({}))).unwrap();
        assert_eq!(past["content"].as_str().unwrap(), "");
        assert_eq!(past["offset"], json!(MAX_READ_CHARS + 5));
    }
}
