use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

pub(crate) unsafe fn name(window: HWND) -> String {
    image_path(window)
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "未知进程".into())
}

pub(crate) unsafe fn image_path(window: HWND) -> Option<PathBuf> {
    let mut pid = 0;
    GetWindowThreadProcessId(window, &mut pid);
    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if handle.is_null() {
        return None;
    }
    let path = image_path_from_handle(handle);
    CloseHandle(handle);
    path
}

pub(crate) unsafe fn image_path_from_handle(handle: HANDLE) -> Option<PathBuf> {
    let mut path = [0u16; 1024];
    let mut length = path.len() as u32;
    let found = QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut length);
    (found != 0).then(|| PathBuf::from(OsString::from_wide(&path[..length as usize])))
}
