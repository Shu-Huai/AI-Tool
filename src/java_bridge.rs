use crate::selection::{Outcome, Selection};
use std::cell::OnceCell;
use std::ffi::OsString;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::time::{Duration, Instant};
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{FreeLibrary, HWND};
use windows_sys::Win32::Security::WinTrust::*;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramFilesX64, SHGetKnownFolderPath};
use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, PeekMessageW, MSG, PM_REMOVE};

const CLIENT_DLL: &str = "windowsaccessbridge-64.dll";
const MAX_TEXT: usize = 16_384;

// The layouts are the 64-bit OpenJDK Windows Access Bridge types in
// AccessBridgePackages.h. Java object handles are opaque 64-bit references.
#[repr(C)]
struct ContextInfo {
    _name: [u16; 1024],
    _description: [u16; 1024],
    _role: [u16; 256],
    role_en_us: [u16; 256],
    _states: [u16; 256],
    _states_en_us: [u16; 256],
    _index_in_parent: i32,
    children_count: i32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    _component: BOOL,
    _action: BOOL,
    _selection: BOOL,
    text: BOOL,
    _interfaces: BOOL,
}

impl ContextInfo {
    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x
            && x < self.x.saturating_add(self.width)
            && y >= self.y
            && y < self.y.saturating_add(self.height)
    }
}

#[repr(C)]
struct TextSelection {
    start: i32,
    end: i32,
    text: [u16; 1024],
}

type WindowContext = unsafe extern "system" fn(HWND, *mut i32, *mut i64) -> BOOL;

struct Bridge {
    is_java_window: unsafe extern "system" fn(HWND) -> BOOL,
    window_context: WindowContext,
    focused_context: WindowContext,
    context_at: unsafe extern "system" fn(i32, i64, i32, i32, *mut i64) -> BOOL,
    parent_context: unsafe extern "system" fn(i32, i64) -> i64,
    child_context: unsafe extern "system" fn(i32, i64, i32) -> i64,
    context_info: unsafe extern "system" fn(i32, i64, *mut ContextInfo) -> BOOL,
    text_selection: unsafe extern "system" fn(i32, i64, *mut TextSelection) -> BOOL,
    text_range: unsafe extern "system" fn(i32, i64, i32, i32, *mut u16, i16) -> BOOL,
    release: unsafe extern "system" fn(i32, i64),
}

struct Context<'a> {
    bridge: &'a Bridge,
    vm: i32,
    object: i64,
}

impl Drop for Context<'_> {
    fn drop(&mut self) {
        unsafe { (self.bridge.release)(self.vm, self.object) };
    }
}

thread_local! {
    static CLIENT: OnceCell<Option<Bridge>> = const { OnceCell::new() };
}

pub(crate) fn pump_if_running() -> bool {
    CLIENT.with(|client| {
        let running = client.get().is_some_and(Option::is_some);
        if running {
            pump_messages();
        }
        running
    })
}

pub(crate) fn capture(window: HWND, x: i32, y: i32) -> Option<Outcome> {
    CLIENT.with(|client| unsafe {
        let starting = client.get().is_none();
        let bridge = client.get_or_init(|| Bridge::load(window)).as_ref()?;
        let deadline = Instant::now() + Duration::from_millis(120);
        loop {
            pump_messages();
            if (bridge.is_java_window)(window) != 0 {
                return bridge.selection(window, x, y);
            }
            if !starting || Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    })
}

impl Bridge {
    unsafe fn load(window: HWND) -> Option<Self> {
        let program_files = program_files()?.canonicalize().ok()?;
        let executable = crate::process::image_path(window)?;
        let bin = executable.parent()?;
        let mut candidates = vec![bin.join(CLIENT_DLL)];
        if let Some(product) = bin.parent() {
            candidates.push(product.join("jbr").join("bin").join(CLIENT_DLL));
        }
        // One client can speak to any registered Java application, including
        // clients installed in user-writable folders. Only load our client
        // DLL from a trusted location, since the prototype can be elevated.
        for product in std::fs::read_dir(program_files.join("JetBrains"))
            .into_iter()
            .flatten()
            .flatten()
        {
            candidates.push(product.path().join("jbr").join("bin").join(CLIENT_DLL));
        }
        candidates.into_iter().find_map(|candidate| {
            let path = candidate.canonicalize().ok()?;
            if !path.starts_with(&program_files) {
                return None;
            }
            let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
            if !signed(&path) {
                return None;
            }
            Self::load_client(&path)
        })
    }

    unsafe fn load_client(path: &[u16]) -> Option<Self> {
        // The caller supplies an absolute, signed path. Avoid DLL resolution
        // from the working directory or writeable locations from PATH.
        let library = LoadLibraryExW(
            path.as_ptr(),
            null_mut(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if library.is_null() {
            return None;
        }
        macro_rules! symbol {
            ($name:literal) => {{
                let Some(function) = GetProcAddress(library, concat!($name, "\0").as_ptr()) else {
                    FreeLibrary(library);
                    return None;
                };
                std::mem::transmute(function)
            }};
        }
        let bridge = Self {
            is_java_window: symbol!("isJavaWindow"),
            window_context: symbol!("getAccessibleContextFromHWND"),
            focused_context: symbol!("getAccessibleContextWithFocus"),
            context_at: symbol!("getAccessibleContextAt"),
            parent_context: symbol!("getAccessibleParentFromContext"),
            child_context: symbol!("getAccessibleChildFromContext"),
            context_info: symbol!("getAccessibleContextInfo"),
            text_selection: symbol!("getAccessibleTextSelectionInfo"),
            text_range: symbol!("getAccessibleTextRange"),
            release: symbol!("releaseJavaObject"),
        };
        let start: unsafe extern "system" fn() = symbol!("Windows_run");
        // The initialized library owns message windows on this thread. Keep
        // the module loaded for the process lifetime once Windows_run returns.
        start();
        Some(bridge)
    }

    unsafe fn selection(&self, window: HWND, x: i32, y: i32) -> Option<Outcome> {
        let root = self.get_window_context(self.window_context, window)?;
        let mut hit = 0;
        if (self.context_at)(root.vm, root.object, x, y, &mut hit) != 0 && hit != 0 {
            if let Some(selection) = self.read(
                Context {
                    bridge: self,
                    vm: root.vm,
                    object: hit,
                },
                x,
                y,
            ) {
                return Some(selection);
            }
        }
        if let Some(focus) = self.get_window_context(self.focused_context, window) {
            if focus.vm == root.vm {
                if let Some(selection) = self.read(focus, x, y) {
                    return Some(selection);
                }
            }
        }
        let mut remaining = 64;
        self.read_children(
            &root,
            x,
            y,
            13,
            &mut remaining,
            Instant::now() + Duration::from_millis(220),
        )
    }

    unsafe fn get_window_context(
        &self,
        function: WindowContext,
        window: HWND,
    ) -> Option<Context<'_>> {
        let (mut vm, mut object) = (0, 0);
        if function(window, &mut vm, &mut object) == 0 || object == 0 {
            return None;
        }
        Some(Context {
            bridge: self,
            vm,
            object,
        })
    }

    unsafe fn read(&self, mut context: Context<'_>, x: i32, y: i32) -> Option<Outcome> {
        for _ in 0..5 {
            let mut info: ContextInfo = zeroed();
            if (self.context_info)(context.vm, context.object, &mut info) == 0 {
                return None;
            }
            if let Some(selection) = self.read_if_hit(&context, &info, x, y) {
                return Some(selection);
            }
            let parent = (self.parent_context)(context.vm, context.object);
            if parent == 0 {
                break;
            }
            context = Context {
                bridge: context.bridge,
                vm: context.vm,
                object: parent,
            };
        }
        None
    }

    unsafe fn read_children(
        &self,
        context: &Context<'_>,
        x: i32,
        y: i32,
        depth: usize,
        remaining: &mut usize,
        deadline: Instant,
    ) -> Option<Outcome> {
        if *remaining == 0 || Instant::now() >= deadline {
            return None;
        }
        *remaining -= 1;
        let mut info: ContextInfo = zeroed();
        if (self.context_info)(context.vm, context.object, &mut info) == 0
            || (info.width > 0 && info.height > 0 && !info.contains(x, y))
        {
            return None;
        }
        if let Some(selection) = self.read_if_hit(context, &info, x, y) {
            return Some(selection);
        }
        if depth == 0 {
            return None;
        }
        for index in 0..info.children_count.min(32) {
            if *remaining == 0 || Instant::now() >= deadline {
                break;
            }
            let object = (self.child_context)(context.vm, context.object, index);
            if object != 0 {
                let child = Context {
                    bridge: self,
                    vm: context.vm,
                    object,
                };
                if let Some(selection) =
                    self.read_children(&child, x, y, depth - 1, remaining, deadline)
                {
                    return Some(selection);
                }
            }
        }
        None
    }

    unsafe fn read_if_hit(
        &self,
        context: &Context<'_>,
        info: &ContextInfo,
        x: i32,
        y: i32,
    ) -> Option<Outcome> {
        if !info.contains(x, y) {
            return None;
        }
        if unicode(&info.role_en_us) == "password text" {
            return Some(Outcome::Protected);
        }
        if info.text == 0 {
            return None;
        }
        let text = self.read_text(context)?;
        Some(Outcome::Found(Selection {
            text,
            anchor: None,
            method: "JAB",
        }))
    }

    unsafe fn read_text(&self, context: &Context<'_>) -> Option<String> {
        let mut selection: TextSelection = zeroed();
        if (self.text_selection)(context.vm, context.object, &mut selection) == 0
            || selection.start < 0
            || selection.end <= selection.start
        {
            return None;
        }
        let length = (selection.end - selection.start) as usize;
        let mut text = unicode(&selection.text);
        if length >= selection.text.len() {
            let length = length.min(MAX_TEXT);
            let mut buffer = vec![0; length + 1];
            if (self.text_range)(
                context.vm,
                context.object,
                selection.start,
                selection.start + length as i32 - 1,
                buffer.as_mut_ptr(),
                buffer.len() as i16,
            ) != 0
                && !buffer.is_empty()
                && buffer[0] != 0
            {
                text = unicode(&buffer);
            }
        }
        (!text.trim().is_empty()).then_some(text)
    }
}

fn unicode(units: &[u16]) -> String {
    String::from_utf16_lossy(units.split(|unit| *unit == 0).next().unwrap_or_default())
}

fn pump_messages() {
    unsafe {
        let mut message: MSG = zeroed();
        while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
            DispatchMessageW(&message);
        }
    }
}

unsafe fn program_files() -> Option<PathBuf> {
    let mut path = null_mut();
    if SHGetKnownFolderPath(&FOLDERID_ProgramFilesX64, 0, null_mut(), &mut path) < 0
        || path.is_null()
    {
        return None;
    }
    let length = (0..).take_while(|index| *path.add(*index) != 0).count();
    let result = Path::new(&OsString::from_wide(std::slice::from_raw_parts(
        path, length,
    )))
    .to_owned();
    CoTaskMemFree(path.cast());
    Some(result)
}

unsafe fn signed(path: &[u16]) -> bool {
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: path.as_ptr(),
        ..Default::default()
    };
    let mut state = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let valid = WinVerifyTrust(
        null_mut(),
        &mut action,
        (&mut state as *mut WINTRUST_DATA).cast(),
    ) == 0;
    state.dwStateAction = WTD_STATEACTION_CLOSE;
    WinVerifyTrust(
        null_mut(),
        &mut action,
        (&mut state as *mut WINTRUST_DATA).cast(),
    );
    valid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the isolated Java editor fixture"]
    fn reads_the_selected_text_from_a_java_editor() {
        let coordinate = |name| std::env::var(name).unwrap().parse::<i32>().unwrap();
        let window = std::env::var("AI_TOOL_JAVA_FIXTURE_HWND")
            .unwrap()
            .parse::<usize>()
            .unwrap() as HWND;
        let x = coordinate("AI_TOOL_JAVA_FIXTURE_X");
        let y = coordinate("AI_TOOL_JAVA_FIXTURE_Y");
        let selection = (0..30).find_map(|_| {
            let outcome = crate::java_worker::capture(window, x, y);
            if let Some(Outcome::Found(selection)) = outcome {
                return Some(selection);
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
            None
        });
        assert_eq!(
            selection.as_ref().map(|selection| selection.text.as_str()),
            Some("JAB")
        );
    }
}
