//! 对话输入框的粘贴：把 Win32 剪贴板里的文件、图片与富文本读成草稿能直接收下的附件或 Markdown。

use std::path::PathBuf;
use std::ptr::null_mut;
use std::time::Duration;

use windows_sys::core::w;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
};
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows_sys::Win32::UI::Shell::DragQueryFileW;

use crate::{attachments, html_markdown};

/// 剪贴板里与粘贴有关的那几种格式的快照（数据都已复制出剪贴板）。
#[derive(Default)]
pub struct Snapshot {
    /// 资源管理器里复制的文件路径（CF_HDROP）。
    pub files: Vec<PathBuf>,
    /// PNG 字节：剪贴板自带 PNG 就照用，否则由 CF_DIB 转码而来。
    pub image: Option<Vec<u8>>,
    /// CF_HTML 里的 HTML 片段。
    pub html: Option<String>,
    /// CF_UNICODETEXT 明文。
    pub text: Option<String>,
}

/// 粘贴进草稿的结果：要么多出附件，要么是一段 Markdown/纯文本。
pub enum Pasted {
    Attachments(Vec<attachments::Upload>),
    Text(String),
}

/// 把剪贴板快照整理成草稿内容。`remaining` 是还能再加几个附件，`byte_budget` 是还能再加多少字节。
///
/// 优先级：复制的文件 > 剪贴板图片 > 富文本（HTML 转 Markdown）> 纯文本。
pub fn resolve(snapshot: Snapshot, remaining: usize, byte_budget: usize) -> Result<Pasted, String> {
    if !snapshot.files.is_empty() {
        if snapshot.files.len() > remaining {
            return Err(format!(
                "最多添加 {} 个附件，请先发送或移除已有附件。",
                attachments::MAX_COUNT
            ));
        }
        let mut total = 0usize;
        let mut uploads = Vec::new();
        for path in snapshot.files {
            let upload = attachments::read_upload(&path)?;
            total += upload.bytes().len();
            if total > byte_budget {
                return Err(format!(
                    "待发送附件合计不能超过 {} MiB。",
                    attachments::MAX_TOTAL_BYTES / (1024 * 1024)
                ));
            }
            uploads.push(upload);
        }
        return Ok(Pasted::Attachments(uploads));
    }
    if let Some(image) = snapshot.image {
        if remaining == 0 {
            return Err(format!(
                "最多添加 {} 个附件，请先发送或移除已有附件。",
                attachments::MAX_COUNT
            ));
        }
        if image.len() > byte_budget {
            return Err(format!(
                "待发送附件合计不能超过 {} MiB。",
                attachments::MAX_TOTAL_BYTES / (1024 * 1024)
            ));
        }
        let upload = attachments::Upload::from_bytes("粘贴图片.png", image)?;
        return Ok(Pasted::Attachments(vec![upload]));
    }
    if let Some(html) = snapshot.html {
        let markdown = html_markdown::html_to_markdown(&html);
        if !markdown.trim().is_empty() {
            return Ok(Pasted::Text(markdown));
        }
    }
    if let Some(text) = snapshot.text {
        let text = normalize_newlines(&text);
        if !text.trim().is_empty() {
            return Ok(Pasted::Text(text));
        }
    }
    Err("剪贴板里没有可以粘贴的内容。".to_owned())
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// 读取剪贴板快照。剪贴板可能被别的程序短暂占用，稍等重试几次。
pub fn read_clipboard() -> Result<Snapshot, String> {
    let mut opened = false;
    for _ in 0..10 {
        if unsafe { OpenClipboard(null_mut()) } != 0 {
            opened = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    if !opened {
        return Err("剪贴板正被其他程序占用，请稍后再试。".to_owned());
    }
    let result = unsafe { read_opened() };
    unsafe { CloseClipboard() };
    result
}

unsafe fn read_opened() -> Result<Snapshot, String> {
    let mut snapshot = Snapshot::default();

    let hdrop = GetClipboardData(CF_HDROP as u32);
    if !hdrop.is_null() {
        let count = DragQueryFileW(hdrop, u32::MAX, null_mut(), 0);
        for index in 0..count {
            let length = DragQueryFileW(hdrop, index, null_mut(), 0) as usize;
            if length == 0 {
                continue;
            }
            let mut buffer = vec![0u16; length + 1];
            let written = DragQueryFileW(hdrop, index, buffer.as_mut_ptr(), (length + 1) as u32) as usize;
            if written == 0 {
                continue;
            }
            snapshot.files.push(PathBuf::from(String::from_utf16_lossy(&buffer[..written])));
        }
    }

    let mut image_error: Option<String> = None;
    let png_format = RegisterClipboardFormatW(w!("PNG"));
    if png_format != 0 {
        if let Some(bytes) = clipboard_bytes(png_format) {
            if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                snapshot.image = Some(bytes);
            }
        }
    }
    if snapshot.image.is_none() {
        for format in [CF_DIB as u32, CF_DIBV5 as u32] {
            if let Some(dib) = clipboard_bytes(format) {
                match dib_to_png(&dib) {
                    Ok(png) => {
                        snapshot.image = Some(png);
                        image_error = None;
                        break;
                    }
                    Err(error) => image_error = Some(error),
                }
            }
        }
    }

    let html_format = RegisterClipboardFormatW(w!("HTML Format"));
    if html_format != 0 {
        if let Some(bytes) = clipboard_bytes(html_format) {
            let fragment = html_markdown::cf_html_fragment(&bytes);
            if !fragment.trim().is_empty() {
                snapshot.html = Some(fragment);
            }
        }
    }

    if let Some(bytes) = clipboard_bytes(CF_UNICODETEXT as u32) {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let end = units.iter().position(|unit| *unit == 0).unwrap_or(units.len());
        snapshot.text = Some(String::from_utf16_lossy(&units[..end]));
    }

    if snapshot.files.is_empty() && snapshot.image.is_none() && snapshot.html.is_none() && snapshot.text.is_none() {
        if let Some(error) = image_error {
            return Err(error);
        }
    }
    Ok(snapshot)
}

/// 带 HGLOBAL 的剪贴板格式复制一份出来；不在剪贴板上或拿不到内存时返回 None。
unsafe fn clipboard_bytes(format: u32) -> Option<Vec<u8>> {
    let data = GetClipboardData(format);
    if data.is_null() {
        return None;
    }
    let size = GlobalSize(data);
    if size == 0 {
        return None;
    }
    let address = GlobalLock(data).cast::<u8>();
    if address.is_null() {
        return None;
    }
    let bytes = std::slice::from_raw_parts(address, size).to_vec();
    GlobalUnlock(data);
    Some(bytes)
}

fn little_u32(bytes: &[u8], at: usize) -> Option<u32> {
    bytes
        .get(at..at + 4)
        .map(|slice| u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn little_u16(bytes: &[u8], at: usize) -> Option<u16> {
    bytes
        .get(at..at + 2)
        .map(|slice| u16::from_le_bytes([slice[0], slice[1]]))
}

/// CF_DIB 是去掉了 BITMAPFILEHEADER 的 BMP：补回文件头交给 image 解码，再重新压成 PNG。
///
/// 32 位 BI_RGB 的 DIB 最高字节常常是 0（截图工具与浏览器都这样），解码后按不透明处理。
pub fn dib_to_png(dib: &[u8]) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;

    const BROKEN: &str = "剪贴板里的图片数据无法解析。";
    let header = little_u32(dib, 0).ok_or(BROKEN)? as usize;
    if header < 40 || header > dib.len() {
        return Err(BROKEN.to_owned());
    }
    let width = little_u32(dib, 4).ok_or(BROKEN)? as i32;
    let height = little_u32(dib, 8).ok_or(BROKEN)? as i32;
    let bit_count = little_u16(dib, 14).ok_or(BROKEN)?;
    let compression = little_u32(dib, 16).ok_or(BROKEN)?;
    let used_colors = little_u32(dib, 32).unwrap_or(0) as usize;
    if compression != 0 && compression != 3 {
        return Err("剪贴板里的图片压缩格式不受支持。".to_owned());
    }
    if width <= 0 || height == 0 || width > 32768 || height.unsigned_abs() > 32768 {
        return Err("剪贴板里的图片尺寸异常。".to_owned());
    }
    let palette = match bit_count {
        1 | 2 | 4 | 8 => {
            let count = if used_colors > 0 { used_colors } else { 1usize << bit_count };
            count * 4
        }
        16 | 24 | 32 => used_colors * 4,
        _ => return Err("剪贴板里的图片色深不受支持。".to_owned()),
    };
    let masks = if header == 40 && compression == 3 { 12 } else { 0 };
    let data_offset = 14 + header + masks + palette;
    if data_offset > 14 + dib.len() {
        return Err(BROKEN.to_owned());
    }
    let mut bmp = Vec::with_capacity(14 + dib.len());
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&((14 + dib.len()) as u32).to_le_bytes());
    bmp.extend_from_slice(&[0u8; 4]);
    bmp.extend_from_slice(&(data_offset as u32).to_le_bytes());
    bmp.extend_from_slice(dib);
    let decoded = image::load_from_memory_with_format(&bmp, image::ImageFormat::Bmp)
        .map_err(|_| "剪贴板里的图片无法解码。".to_owned())?;
    let mut rgba = decoded.to_rgba8();
    if bit_count == 32 && compression == 0 {
        for pixel in rgba.pixels_mut() {
            pixel.0[3] = 255;
        }
    }
    let (width, height) = rgba.dimensions();
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(rgba.as_raw(), width, height, image::ExtendedColorType::Rgba8)
        .map_err(|_| "剪贴板里的图片无法转成 PNG。".to_owned())?;
    Ok(png)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn sample_dib() -> Vec<u8> {
        let mut dib = vec![0u8; 40];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&2i32.to_le_bytes());
        dib[8..12].copy_from_slice(&2i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        // 2×2，自下而上：底行红、绿；顶行蓝、白。最高字节（alpha）故意留 0。
        for pixel in [[0u8, 0, 255, 0], [0, 255, 0, 0], [255, 0, 0, 0], [255, 255, 255, 0]] {
            dib.extend_from_slice(&pixel);
        }
        dib
    }

    #[test]
    fn converts_dib_with_zero_alpha_into_opaque_png() {
        let png = dib_to_png(&sample_dib()).expect("DIB 应能转成 PNG");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let decoded = image::load_from_memory(&png).expect("应能解码回图片").to_rgba8();
        assert_eq!(decoded.dimensions(), (2, 2));
        assert!(decoded.pixels().all(|pixel| pixel.0[3] == 255), "32 位 BI_RGB 应按不透明处理");
        assert_eq!(decoded.get_pixel(0, 0).0, [0, 0, 255, 255], "顶行左侧是蓝色");
        assert_eq!(decoded.get_pixel(1, 0).0, [255, 255, 255, 255], "顶行右侧是白色");
        assert_eq!(decoded.get_pixel(0, 1).0, [255, 0, 0, 255], "底行左侧是红色");
        assert_eq!(decoded.get_pixel(1, 1).0, [0, 255, 0, 255], "底行右侧是绿色");
        assert!(dib_to_png(&[0u8; 8]).is_err());
        assert!(dib_to_png(&[0u8; 64]).is_err());
    }

    #[test]
    fn rich_text_wins_over_plain_text_and_plain_text_normalizes_newlines() {
        let both = Snapshot {
            html: Some("<p>Hello <b>bold</b></p>".to_owned()),
            text: Some("Hello bold".to_owned()),
            ..Snapshot::default()
        };
        match resolve(both, 4, attachments::MAX_TOTAL_BYTES).unwrap() {
            Pasted::Text(text) => assert_eq!(text, "Hello **bold**"),
            _ => panic!("应返回文本"),
        }
        let plain = Snapshot { text: Some("a\r\nb\rc".to_owned()), ..Snapshot::default() };
        match resolve(plain, 0, 0).unwrap() {
            Pasted::Text(text) => assert_eq!(text, "a\nb\nc"),
            _ => panic!("纯文本不需要附件额度"),
        }
        let empty = resolve(Snapshot { text: Some("  \r\n ".to_owned()), ..Snapshot::default() }, 4, attachments::MAX_TOTAL_BYTES);
        assert!(empty.is_err());
    }

    #[test]
    fn clipboard_png_becomes_an_attachment_within_limits() {
        let png = dib_to_png(&sample_dib()).unwrap();
        let with_image = |bytes: Vec<u8>| Snapshot { image: Some(bytes), html: Some("<b>ignored</b>".to_owned()), ..Snapshot::default() };
        let pasted = resolve(with_image(png.clone()), 1, attachments::MAX_TOTAL_BYTES).unwrap();
        match pasted {
            Pasted::Attachments(files) => {
                assert_eq!(files.len(), 1);
                assert_eq!(files[0].name(), "粘贴图片.png");
                assert_eq!(files[0].media_type(), "image/png");
            }
            _ => panic!("剪贴板图片应成为附件"),
        }
        assert!(resolve(Snapshot { image: Some(png.clone()), ..Snapshot::default() }, 0, attachments::MAX_TOTAL_BYTES).is_err());
        assert!(resolve(Snapshot { image: Some(png.clone()), ..Snapshot::default() }, 1, 16).is_err());
        assert!(resolve(Snapshot { image: Some(vec![1, 2, 3]), ..Snapshot::default() }, 1, attachments::MAX_TOTAL_BYTES).is_err());
    }

    #[test]
    fn copied_files_become_attachments_and_respect_the_budget() {
        let path = std::env::temp_dir().join(format!("aitool-paste-test-{}.txt", std::process::id()));
        fs::write(&path, "hello paste").unwrap();
        let snapshot = Snapshot { files: vec![path.clone()], text: Some("hello paste".to_owned()), ..Snapshot::default() };
        match resolve(snapshot, 1, attachments::MAX_TOTAL_BYTES).unwrap() {
            Pasted::Attachments(files) => {
                assert_eq!(files.len(), 1);
                assert_eq!(files[0].name(), path.file_name().unwrap().to_str().unwrap());
                assert_eq!(files[0].bytes(), b"hello paste");
            }
            _ => panic!("复制的文件应成为附件"),
        }
        let too_many = Snapshot { files: vec![path.clone(), path.clone()], ..Snapshot::default() };
        assert!(resolve(too_many, 1, attachments::MAX_TOTAL_BYTES).is_err());
        let budget = Snapshot { files: vec![path.clone()], ..Snapshot::default() };
        assert!(resolve(budget, 1, 4).is_err());
        let missing = Snapshot { files: vec![path.with_extension("missing")], ..Snapshot::default() };
        assert!(resolve(missing, 1, attachments::MAX_TOTAL_BYTES).is_err());
        let _ = fs::remove_file(&path);
    }
}
