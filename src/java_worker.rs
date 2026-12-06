use crate::selection::{Outcome, Selection};
use std::cell::{OnceCell, RefCell};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};
use windows::core::{Interface, BSTR};
use windows::Win32::System::{Com, Variant::VARIANT};
use windows::Win32::UI::Shell::{
    self, IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows,
};
use windows_sys::Win32::Foundation::{
    ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, HANDLE, HWND, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Cryptography::{
    BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
};
use windows_sys::Win32::System::Pipes::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

pub(crate) const COMMAND: &str = "--java-selection-worker";
const MAX_BYTES: usize = 65_536;

thread_local! {
    static ELEVATED: OnceCell<bool> = const { OnceCell::new() };
    static WORKER: RefCell<Option<Worker>> = const { RefCell::new(None) };
}

struct Worker {
    pipe: File,
    process: OwnedHandle,
}

pub(crate) fn capture(window: HWND, x: i32, y: i32) -> Option<Outcome> {
    let elevated = ELEVATED.with(|value| *value.get_or_init(|| unsafe { process_is_elevated() }));
    if !elevated {
        return crate::java_bridge::capture(window, x, y);
    }
    WORKER.with(|slot| {
        let mut worker = slot.borrow_mut();
        if worker.is_none() {
            *worker = unsafe { Worker::start() };
        }
        match worker.as_mut()?.read_selection(window, x, y) {
            Ok(outcome) => outcome,
            Err(()) => {
                worker.take();
                None
            }
        }
    })
}

impl Worker {
    unsafe fn start() -> Option<Self> {
        let mut random = [0; 16];
        if BCryptGenRandom(
            null_mut(),
            random.as_mut_ptr(),
            random.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        ) != 0
        {
            return None;
        }
        let nonce = format!("{:032x}", u128::from_le_bytes(random));
        let pipe = pipe_name(&nonce);
        #[cfg(not(test))]
        let executable = std::env::current_exe().ok()?;
        #[cfg(test)]
        let executable =
            std::path::PathBuf::from(std::env::var_os("AI_TOOL_JAVA_FIXTURE_HELPER_PATH")?);
        let arguments = format!("{COMMAND} {nonce} {}", std::process::id());
        if let Err(_error) = launch_from_desktop(&executable, &arguments) {
            #[cfg(test)]
            eprintln!("Java worker launch error: {_error}");
            return None;
        }
        let image = executable.canonicalize().ok()?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(file) = OpenOptions::new()
                .read(true)
                .write(true)
                .security_qos_flags(SECURITY_IDENTIFICATION)
                .open(&pipe)
            {
                let mut server = 0;
                if GetNamedPipeServerProcessId(file.as_raw_handle(), &mut server) != 0 {
                    let process = OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                        0,
                        server,
                    );
                    if !process.is_null() {
                        let process = OwnedHandle::from_raw_handle(process);
                        let server_image =
                            crate::process::image_path_from_handle(process.as_raw_handle())
                                .and_then(|path| path.canonicalize().ok());
                        if server_image.as_ref() == Some(&image) {
                            #[cfg(test)]
                            eprintln!("Java worker connected");
                            return Some(Self {
                                pipe: file,
                                process,
                            });
                        }
                    }
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        #[cfg(test)]
        eprintln!("Java worker connection failed");
        None
    }

    fn read_selection(&mut self, window: HWND, x: i32, y: i32) -> Result<Option<Outcome>, ()> {
        let mut request = [0; 16];
        request[..8].copy_from_slice(&(window as u64).to_le_bytes());
        request[8..12].copy_from_slice(&x.to_le_bytes());
        request[12..].copy_from_slice(&y.to_le_bytes());
        self.pipe.write_all(&request).map_err(|_| ())?;

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut header = [0; 5];
        receive(&mut self.pipe, &mut header, Some(deadline))?;
        let size = u32::from_le_bytes(header[1..].try_into().unwrap()) as usize;
        match (header[0], size) {
            (0, 0) => {
                #[cfg(test)]
                eprintln!("Java worker returned no selection");
                Ok(None)
            }
            (1, 0) => Ok(Some(Outcome::Protected)),
            (2, 1..=MAX_BYTES) => {
                let mut bytes = vec![0; size];
                receive(&mut self.pipe, &mut bytes, Some(deadline))?;
                let text = String::from_utf8(bytes).map_err(|_| ())?;
                Ok(Some(Outcome::Found(Selection {
                    text,
                    anchor: None,
                    method: "JAB",
                })))
            }
            _ => Err(()),
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // A blocked JAB native call is isolated to the disposable worker.
        unsafe { TerminateProcess(self.process.as_raw_handle(), 0) };
    }
}

pub(crate) fn run(mut arguments: impl Iterator<Item = String>) {
    let Some(nonce) = arguments.next() else {
        return;
    };
    if nonce.len() != 32 || !nonce.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return;
    }
    let Some(parent) = arguments.next().and_then(|value| value.parse::<u32>().ok()) else {
        return;
    };
    if unsafe { process_is_elevated() } {
        return;
    }
    let name: Vec<_> = pipe_name(&nonce).encode_utf16().chain([0]).collect();
    let mut pipe = match unsafe { accept(&name, parent) } {
        Some(pipe) => pipe,
        None => return,
    };
    let mut request = [0; 16];
    while receive(&mut pipe, &mut request, None).is_ok() {
        let window = u64::from_le_bytes(request[..8].try_into().unwrap()) as HWND;
        let x = i32::from_le_bytes(request[8..12].try_into().unwrap());
        let y = i32::from_le_bytes(request[12..].try_into().unwrap());
        let outcome = crate::java_bridge::capture(window, x, y);
        let (status, text) = match &outcome {
            Some(Outcome::Found(selection)) => (2, selection.text.as_bytes()),
            Some(Outcome::Protected) => (1, &[][..]),
            _ => (0, &[][..]),
        };
        let mut header = [status, 0, 0, 0, 0];
        header[1..].copy_from_slice(&(text.len() as u32).to_le_bytes());
        if pipe
            .write_all(&header)
            .and_then(|_| pipe.write_all(text))
            .is_err()
        {
            break;
        }
    }
}

unsafe fn accept(name: &[u16], parent: u32) -> Option<File> {
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let pipe = CreateNamedPipeW(
        name.as_ptr(),
        PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
        PIPE_REJECT_REMOTE_CLIENTS | PIPE_NOWAIT,
        1,
        (5 + MAX_BYTES) as u32,
        64,
        0,
        null(),
    );
    if pipe == INVALID_HANDLE_VALUE {
        return None;
    }
    let file = File::from_raw_handle(pipe);
    let deadline = Instant::now() + Duration::from_secs(3);
    while ConnectNamedPipe(pipe, null_mut()) == 0 {
        match std::io::Error::last_os_error()
            .raw_os_error()
            .map(|error| error as u32)
        {
            Some(ERROR_PIPE_CONNECTED) => break,
            Some(ERROR_PIPE_LISTENING) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            _ => return None,
        }
    }
    if SetNamedPipeHandleState(pipe, &PIPE_WAIT, null(), null()) == 0 {
        return None;
    }
    let mut client = 0;
    (GetNamedPipeClientProcessId(pipe, &mut client) != 0 && client == parent).then_some(file)
}

fn receive(pipe: &mut File, buffer: &mut [u8], deadline: Option<Instant>) -> Result<(), ()> {
    loop {
        let mut available = 0;
        let readable = unsafe {
            PeekNamedPipe(
                pipe.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        };
        if readable == 0 {
            return Err(());
        }
        if available as usize >= buffer.len() {
            return pipe.read_exact(buffer).map_err(|_| ());
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Err(());
        }
        if deadline.is_none() {
            crate::java_bridge::pump_if_running();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn pipe_name(nonce: &str) -> String {
    format!(r"\\.\pipe\ai-tool-java-{nonce}")
}

unsafe fn current_token() -> Option<OwnedHandle> {
    open_token(GetCurrentProcess(), TOKEN_QUERY)
}

unsafe fn open_token(process: HANDLE, access: u32) -> Option<OwnedHandle> {
    let mut token: HANDLE = null_mut();
    (OpenProcessToken(process, access, &mut token) != 0)
        .then(|| OwnedHandle::from_raw_handle(token))
}

unsafe fn launch_from_desktop(
    executable: &std::path::Path,
    arguments: &str,
) -> windows::core::Result<()> {
    let initialized = Com::CoInitializeEx(None, Com::COINIT_MULTITHREADED);
    initialized.ok()?;
    let result = (|| {
        // Ask the existing desktop Explorer to start our own executable with
        // the desktop user's token. Creating a Shell.Application locally
        // from the elevated process would not reliably drop elevation.
        let windows: IShellWindows =
            Com::CoCreateInstance(&Shell::ShellWindows, None, Com::CLSCTX_ALL)?;
        let mut desktop_window = 0;
        let desktop = windows.FindWindowSW(
            &VARIANT::from(Shell::CSIDL_DESKTOP as i32),
            &VARIANT::default(),
            Shell::SWC_DESKTOP,
            &mut desktop_window,
            Shell::SWFO_NEEDDISPATCH,
        )?;
        let provider: Com::IServiceProvider = desktop.cast()?;
        let browser: IShellBrowser = provider.QueryService(&Shell::SID_STopLevelBrowser)?;
        let dispatch: Com::IDispatch = browser
            .QueryActiveShellView()?
            .GetItemObject(Shell::SVGIO_BACKGROUND)?;
        let view: IShellFolderViewDual = dispatch.cast()?;
        let explorer: IShellDispatch2 = view.Application()?.cast()?;
        let file = BSTR::from_wide(&executable.as_os_str().encode_wide().collect::<Vec<_>>());
        explorer.ShellExecute(
            &file,
            &VARIANT::from(arguments),
            &VARIANT::default(),
            &VARIANT::from("open"),
            &VARIANT::from(0i32),
        )
    })();
    Com::CoUninitialize();
    result
}

unsafe fn token_info<T>(token: &OwnedHandle, class: i32) -> Option<T> {
    let mut result = std::mem::MaybeUninit::<T>::uninit();
    let mut length = 0;
    (GetTokenInformation(
        token.as_raw_handle(),
        class,
        result.as_mut_ptr().cast(),
        size_of::<T>() as u32,
        &mut length,
    ) != 0)
        .then(|| result.assume_init())
}

unsafe fn process_is_elevated() -> bool {
    current_token()
        .and_then(|token| token_info::<TOKEN_ELEVATION>(&token, TokenElevation))
        .is_some_and(|information| information.TokenIsElevated != 0)
}
