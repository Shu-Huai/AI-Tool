//! 附件在选中时读入，发送时才写入本地会话、转换成模型输入。

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_types_and_returns_only_a_display_filename() {
        let files = json!([
            {"name": "C:\\private\\notes.txt", "data": "44GT44KT44Gr44Gh44Gv"},
            {"name": "screen.PNG", "data": "iVBORw0KGgo="},
            {"name": "sample.pdf", "data": "JVBERi0xLjQK"}
        ]);
        let uploads = parse_uploads(&files).unwrap();
        assert_eq!(uploads[0].name(), "notes.txt");
        assert_eq!(uploads[0].media_type(), "text/plain");
        assert_eq!(uploads[1].media_type(), "image/png");
        assert_eq!(uploads[2].media_type(), "application/pdf");
        assert_eq!(uploads[2].base64_data(), "JVBERi0xLjQK");

        let fake_image = json!([{"name": "fake.png", "data": "YWJj"}]);
        assert!(parse_uploads(&fake_image).unwrap_err().contains("PNG"));
        let binary_text = json!([{"name": "fake.txt", "data": "AP8A"}]);
        assert!(parse_uploads(&binary_text).unwrap_err().contains("UTF-8"));
    }

    #[test]
    fn rejects_invalid_ipc_and_limits_the_batch_before_decode() {
        assert!(parse_uploads(&serde_json::Value::Null).unwrap().is_empty());
        assert!(parse_uploads(&json!("anything")).is_err());
        assert!(parse_uploads(&json!([{"name":"test.md","data":"!!!"}])).is_err());
        let too_many = json!(vec![json!({"name":"test.txt","data":"YQ=="}); 5]);
        assert!(parse_uploads(&too_many).unwrap_err().contains("4"));
        let encoded = "A".repeat(MAX_FILE_BYTES.div_ceil(3) * 4 + 4);
        let too_large = json!([{"name":"test.jpg","data": encoded}]);
        assert!(parse_uploads(&too_large).unwrap_err().contains("10 MiB"));
        let mut large_pdf = vec![0u8; MAX_FILE_BYTES];
        large_pdf[..5].copy_from_slice(b"%PDF-");
        let upload = Upload::from_bytes("large.pdf", large_pdf).expect("10 MiB 的附件应被接受");
        assert_eq!(upload.bytes().len(), MAX_FILE_BYTES);
    }
}
use base64::{engine::general_purpose::STANDARD, Engine as _};
use rig_core::message::{
    DocumentContent, DocumentMediaType, DocumentSourceKind, Image, ImageMediaType, Text, UserContent,
};
use serde_json::{json, Value};
use std::fs;
use std::io::Read;
use std::path::Path;

pub const MAX_COUNT: usize = 4;
pub const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_TEXT_BYTES: usize = 128 * 1024;

#[derive(Clone)]
enum Kind {
    Image(ImageMediaType, &'static str),
    Text(&'static str),
    Pdf,
}

#[derive(Clone)]
pub struct Upload {
    name: String,
    bytes: Vec<u8>,
    kind: Kind,
}

impl std::fmt::Debug for Upload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Upload")
            .field("media_type", &self.media_type())
            .field("size", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

impl Upload {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn media_type(&self) -> &'static str {
        match &self.kind {
            Kind::Image(_, mime) | Kind::Text(mime) => mime,
            Kind::Pdf => "application/pdf",
        }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn base64_data(&self) -> String {
        STANDARD.encode(&self.bytes)
    }

    pub fn to_user_content(&self) -> Result<UserContent, String> {
        Ok(match &self.kind {
            Kind::Image(media_type, _) => UserContent::Image(Image {
                data: DocumentSourceKind::base64(self.base64_data()),
                media_type: Some(media_type.clone()),
                ..Image::default()
            }),
            Kind::Pdf => UserContent::Document(DocumentContent {
                data: DocumentSourceKind::base64(self.base64_data()).into(),
                media_type: Some(DocumentMediaType::PDF),
                ..DocumentContent::default()
            }),
            Kind::Text(_) => {
                let text = text_content(&self.name, &self.bytes)?;
                let content = json!({"filename": self.name, "text": text});
                UserContent::Text(Text::new(format!("附件内容（JSON）：\n{content}")))
            }
        })
    }

    pub(crate) fn from_bytes(name: &str, bytes: Vec<u8>) -> Result<Self, String> {
        let name = display_name(name)?;
        if bytes.is_empty() {
            return Err(format!("附件 {name} 没有内容。"));
        }
        if bytes.len() > MAX_FILE_BYTES {
            return Err(format!("附件 {name} 超过 10 MiB。"));
        }

        let extension = Path::new(&name)
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let kind = match extension.as_str() {
            "png" => image_kind(&name, &bytes, ImageMediaType::PNG, "image/png", "PNG")?,
            "jpg" | "jpeg" => image_kind(&name, &bytes, ImageMediaType::JPEG, "image/jpeg", "JPEG")?,
            "webp" => image_kind(&name, &bytes, ImageMediaType::WEBP, "image/webp", "WebP")?,
            "pdf" if bytes.starts_with(b"%PDF-") => Kind::Pdf,
            "pdf" => return Err(format!("附件 {name} 的内容与 PDF 格式不符。")),
            "txt" | "md" | "markdown" | "csv" | "json" => {
                text_content(&name, &bytes)?;
                Kind::Text(match extension.as_str() {
                    "md" | "markdown" => "text/markdown",
                    "csv" => "text/csv",
                    "json" => "application/json",
                    _ => "text/plain",
                })
            }
            _ => return Err(format!("暂不支持附件 {name}。请选择 PNG、JPEG、WebP、PDF 或 UTF-8 文本文件。")),
        };
        Ok(Self { name, bytes, kind })
    }
}

fn image_kind(
    name: &str,
    bytes: &[u8],
    kind: ImageMediaType,
    mime: &'static str,
    label: &str,
) -> Result<Kind, String> {
    if ImageMediaType::sniff(bytes) != Some(kind.clone()) {
        return Err(format!("附件 {name} 的内容与 {label} 格式不符。"));
    }
    Ok(Kind::Image(kind, mime))
}

fn text_content<'a>(name: &str, bytes: &'a [u8]) -> Result<&'a str, String> {
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(format!("文本附件 {name} 超过 128 KiB。"));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| format!("附件 {name} 需要使用 UTF-8 编码。"))?
        .trim_start_matches('\u{feff}');
    if text.contains('\0') {
        return Err(format!("附件 {name} 包含二进制内容，请使用 UTF-8 文本。"));
    }
    Ok(text)
}

fn display_name(value: &str) -> Result<String, String> {
    let name = value
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim()
        .trim_end_matches('.');
    if name.is_empty() {
        return Err("附件缺少文件名。".to_owned());
    }
    let clean: String = name
        .chars()
        .map(|ch| {
            if ch.is_control()
                || matches!(
                    ch,
                    '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | ':' | '<' | '>' | '"' | '|' | '?' | '*'
                )
            {
                '_'
            } else {
                ch
            }
        })
        .collect();
    if clean.chars().count() <= 120 {
        return Ok(clean);
    }
    let (stem, extension) = clean.rsplit_once('.').unwrap_or((&clean, ""));
    let short: String = stem.chars().take(100).collect();
    let extension: String = extension.chars().take(12).collect();
    if extension.is_empty() {
        Ok(short)
    } else {
        Ok(format!("{short}.{extension}"))
    }
}

pub fn parse_uploads(value: &Value) -> Result<Vec<Upload>, String> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    let files = value.as_array().ok_or("附件列表无效。")?;
    if files.len() > MAX_COUNT {
        return Err("每条消息最多附加 4 个文件。".to_owned());
    }
    let mut uploads = Vec::with_capacity(files.len());
    let mut total = 0;
    for file in files {
        let name = file["name"].as_str().ok_or("附件缺少文件名。")?;
        let name = display_name(name)?;
        let data = file["data"]
            .as_str()
            .ok_or_else(|| format!("附件 {name} 缺少数据。"))?;
        if data.len() > MAX_FILE_BYTES.div_ceil(3) * 4 {
            return Err(format!("附件 {name} 超过 10 MiB。"));
        }
        let bytes = STANDARD
            .decode(data)
            .map_err(|_| format!("附件 {name} 的内容编码无效。"))?;
        let upload = Upload::from_bytes(&name, bytes)?;
        total += upload.bytes().len();
        if total > MAX_TOTAL_BYTES {
            return Err("每条消息的附件总大小最多为 20 MiB。".to_owned());
        }
        uploads.push(upload);
    }
    Ok(uploads)
}

pub(crate) fn validate_batch(uploads: &[Upload]) -> Result<(), String> {
    if uploads.len() > MAX_COUNT {
        return Err("每条消息最多附加 4 个文件。".to_owned());
    }
    if uploads
        .iter()
        .map(|upload| upload.bytes().len())
        .sum::<usize>()
        > MAX_TOTAL_BYTES
    {
        return Err("每条消息的附件总大小最多为 20 MiB。".to_owned());
    }
    Ok(())
}

pub fn read_upload(path: &Path) -> Result<Upload, String> {
    let name = path
        .file_name()
        .ok_or("附件缺少文件名。")?
        .to_string_lossy();
    let name = display_name(&name)?;
    let bytes = read_limited(path, &name)?;
    Upload::from_bytes(&name, bytes)
}

pub(crate) fn read_limited(path: &Path, name: &str) -> Result<Vec<u8>, String> {
    let info = fs::metadata(path).map_err(|_| format!("无法读取附件 {name}。"))?;
    if !info.is_file() {
        return Err(format!("附件 {name} 需要是普通文件。"));
    }
    if info.len() > MAX_FILE_BYTES as u64 {
        return Err(format!("附件 {name} 超过 10 MiB。"));
    }
    let file = fs::File::open(path).map_err(|_| format!("无法打开附件 {name}。"))?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| format!("无法读取附件 {name}。"))?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(format!("附件 {name} 超过 10 MiB。"));
    }
    Ok(bytes)
}

