use super::github::{self, Release};
use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::null_mut;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, ERROR_CANCELLED, ERROR_INVALID_PARAMETER, ERROR_SUCCESS, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY,
};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub const HELPER_COMMAND: &str = "--apply-update";
const SETUP_EXE: &str = "AI-Tool-Setup-x64.exe";
const APP_EXE: &str = "AI Tool.exe";
const HELPER_EXE: &str = "update-helper.exe";
const INSTALL_KEY: *const u16 = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\AI Tool");

pub struct Prepared {
    folder: PathBuf,
    app: PathBuf,
    expected_size: u64,
    expected_digest: String,
}

fn installed_app() -> Result<PathBuf, String> {
    let mut data = vec![0_u16; 32_768];
    let mut bytes = (data.len() * size_of::<u16>()) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            INSTALL_KEY,
            w!("InstallLocation"),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            null_mut(),
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if result != ERROR_SUCCESS {
        return Err("请先用 Windows 安装包安装 AI Tool，再使用应用内更新。".to_owned());
    }
    let end = data.iter().position(|value| *value == 0).unwrap_or(data.len());
    let directory = PathBuf::from(OsString::from_wide(&data[..end]));
    if !directory.is_absolute() {
        return Err("安装目录无效，请重新运行 Windows 安装包。".to_owned());
    }
    Ok(directory.join(APP_EXE))
}

fn require_installed_app(app: &Path) -> Result<(), String> {
    let installed = installed_app()?;
    let normalize = |path: &Path| {
        fs::canonicalize(path).map(|path| path.as_os_str().to_string_lossy().to_lowercase())
            .map_err(|error| format!("无法验证安装位置：{error}"))
    };
    if normalize(app)? != normalize(&installed)? {
        return Err("请从已安装的 AI Tool 中进行更新。".to_owned());
    }
    Ok(())
}

fn staging_root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir).join("AI Tool").join("Updates")
}

pub fn prepare(release: &Release) -> Result<Prepared, String> {
    let app = std::env::current_exe().map_err(|error| format!("无法读取应用路径：{error}"))?;
    require_installed_app(&app)?;
    let root = staging_root();
    fs::create_dir_all(&root).map_err(|error| format!("无法创建更新目录：{error}"))?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let folder = root.join(format!("update-{}-{stamp}", std::process::id()));
    fs::create_dir(&folder).map_err(|error| format!("无法创建本次更新目录：{error}"))?;
    let setup = folder.join(SETUP_EXE);
    let result = github::download(release, &setup)
        .and_then(|()| github::verify(release, &setup))
        .and_then(|()| fs::metadata(&setup).map(|metadata| metadata.len())
            .map_err(|error| format!("无法读取更新安装包：{error}")))
        .and_then(|size| fs::copy(&app, folder.join(HELPER_EXE))
            .map(|_| size).map_err(|error| format!("无法准备更新助手：{error}")));
    let expected_size = match result {
        Ok(size) => size,
        Err(error) => {
            clean(&folder);
            return Err(error);
        }
    };
    Ok(Prepared { folder, app, expected_size, expected_digest: release.digest().to_owned() })
}

pub fn launch(prepared: Prepared) -> Result<(), String> {
    let started = Command::new(prepared.folder.join(HELPER_EXE))
        .arg(HELPER_COMMAND)
        .arg(std::process::id().to_string())
        .arg(&prepared.app)
        .arg(prepared.expected_size.to_string())
        .arg(prepared.expected_digest)
        .spawn();
    if let Err(error) = started {
        clean(&prepared.folder);
        return Err(format!("无法启动更新助手：{error}"));
    }
    Ok(())
}

pub fn run_helper(mut args: impl Iterator<Item = OsString>) {
    let Some(parent) = args.next().and_then(|value| value.to_str()?.parse::<u32>().ok()) else { return };
    let Some(app) = args.next().map(PathBuf::from) else { return };
    let Some(size) = args.next().and_then(|value| value.to_str()?.parse::<u64>().ok()) else { return };
    let Some(digest) = args.next().and_then(|value| value.into_string().ok()) else { return };
    let Some(folder) = std::env::current_exe().ok().and_then(|exe| {
        (exe.file_name() == Some(OsStr::new(HELPER_EXE))).then(|| exe.parent().map(Path::to_path_buf)).flatten()
    }).filter(|folder| is_staging_folder(folder)) else { return };
    if wait_for_app(parent).is_err() {
        return;
    }
    // Install only when the requested executable still matches the registered installation.
    if require_installed_app(&app).is_err() {
        return;
    }
    let setup = folder.join(SETUP_EXE);
    let outcome = install_verified(&setup, size, &digest);
    let _ = fs::remove_file(&setup);
    let message = match outcome {
        Ok(()) => "ok".to_owned(),
        Err(error) => error,
    };
    if let Err(error) = Command::new(&app).arg(super::RESULT_COMMAND)
        .arg(&message).arg(&folder).spawn()
    {
        let body = wide(OsStr::new(&format!("无法重新打开 AI Tool：{error}")));
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
            MessageBoxW(null_mut(), body.as_ptr(), w!("AI Tool 更新"), MB_ICONERROR);
        }
    }
}

fn install_verified(setup: &Path, size: u64, digest: &str) -> Result<(), String> {
    // Disallow modifications and deletion between verification and the elevated launch.
    let _installer_lock = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(setup)
        .map_err(|error| format!("无法打开更新安装包：{error}"))?;
    github::verify_file(setup, size, digest)?;
    let file = wide(setup.as_os_str());
    let mut execute = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: file.as_ptr(),
        lpParameters: w!("/S /UPDATE"),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    if unsafe { ShellExecuteExW(&mut execute) } == 0 || execute.hProcess.is_null() {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(ERROR_CANCELLED as i32) {
            Err("已取消 Windows 安装授权。".to_owned())
        } else {
            Err(format!("无法启动 Windows 安装程序：{error}"))
        };
    }
    let process = Process(execute.hProcess);
    let mut status = 0;
    if !process.wait(u32::MAX) || unsafe { GetExitCodeProcess(process.0, &mut status) } == 0 {
        return Err("无法读取 Windows 安装结果。".to_owned());
    }
    if status == 0 {
        Ok(())
    } else {
        Err(format!("Windows 安装未完成，退出代码 {status}。请重新检测更新后再试。"))
    }
}

fn wait_for_app(pid: u32) -> io::Result<()> {
    use windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE;
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            Ok(())
        } else {
            Err(error)
        };
    }
    if Process(handle).wait(60_000) {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::TimedOut, "等待 AI Tool 退出超时"))
    }
}

struct Process(HANDLE);

impl Process {
    fn wait(&self, millis: u32) -> bool {
        unsafe { WaitForSingleObject(self.0, millis) == WAIT_OBJECT_0 }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

fn is_staging_folder(folder: &Path) -> bool {
    folder.parent() == Some(staging_root().as_path())
        && folder.file_name().and_then(OsStr::to_str).is_some_and(|name| name.starts_with("update-"))
}

fn clean(folder: &Path) {
    for name in [SETUP_EXE, HELPER_EXE] {
        let _ = fs::remove_file(folder.join(name));
    }
    let _ = fs::remove_dir(folder);
}

pub fn cleanup_after_restart(folder: PathBuf) {
    if is_staging_folder(&folder) {
        std::thread::spawn(move || {
            for _ in 0..20 {
                clean(&folder);
                if !folder.exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    }
}
