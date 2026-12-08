//! Windows 附件选择框。文件内容只在用户确认选择后读取。

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Controls::Dialogs::{
    CommDlgExtendedError, GetOpenFileNameW, OPENFILENAMEW, OFN_ALLOWMULTISELECT, OFN_EXPLORER,
    OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
};

pub fn select(owner: HWND) -> Result<Vec<PathBuf>, String> {
    let filter: Vec<u16> = "支持的文件\0*.png;*.jpg;*.jpeg;*.webp;*.pdf;*.txt;*.md;*.markdown;*.csv;*.json\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "选择附件\0".encode_utf16().collect();
    let mut paths = vec![0u16; 32_768];
    let mut options = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: filter.as_ptr(),
        nFilterIndex: 1,
        lpstrFile: paths.as_mut_ptr(),
        nMaxFile: paths.len() as u32,
        lpstrTitle: title.as_ptr(),
        Flags: OFN_ALLOWMULTISELECT | OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR | OFN_HIDEREADONLY,
        ..Default::default()
    };
    if unsafe { GetOpenFileNameW(&mut options) } != 0 {
        return Ok(unpack(&paths));
    }
    let error = unsafe { CommDlgExtendedError() };
    if error == 0 {
        Ok(Vec::new())
    } else {
        Err(format!("文件选择器无法打开或读取所选路径（{error:#x}）。"))
    }
}

fn unpack(paths: &[u16]) -> Vec<PathBuf> {
    let mut parts = paths.split(|character| *character == 0).take_while(|part| !part.is_empty());
    let Some(first) = parts.next() else { return Vec::new(); };
    let first = PathBuf::from(OsString::from_wide(first));
    let files: Vec<_> = parts.map(|part| first.join(OsString::from_wide(part))).collect();
    if files.is_empty() { vec![first] } else { files }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_one_or_multiple_local_files_from_the_native_dialog() {
        let one: Vec<u16> = "C:\\材料\\一.txt\0\0".encode_utf16().collect();
        let many: Vec<u16> = "C:\\材料\0一.txt\0二.png\0\0".encode_utf16().collect();
        assert_eq!(unpack(&one), [PathBuf::from(r"C:\材料\一.txt")]);
        assert_eq!(unpack(&many), [PathBuf::from(r"C:\材料\一.txt"), PathBuf::from(r"C:\材料\二.png")]);
    }
}
