use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetWindowThreadProcessId, GA_PARENT, GA_ROOT,
};

pub(crate) unsafe fn contains(window: HWND) -> bool {
    let root = GetAncestor(window, GA_ROOT);
    if root.is_null() {
        return false;
    }
    // Walk the hit window's ancestors so an RDP control hosted by another app
    // is excluded without disabling selection in the app's other controls.
    let mut ancestor = window;
    let mut previous_pid = 0;
    while !ancestor.is_null() {
        let class = crate::native_edit::window_class(ancestor);
        if is_remote_class(&class) {
            return true;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(ancestor, &mut pid);
        if pid != previous_pid {
            previous_pid = pid;
            if is_client(&crate::process::name(ancestor)) {
                return true;
            }
        }
        if ancestor == root {
            break;
        }
        ancestor = GetAncestor(ancestor, GA_PARENT);
    }

    false
}

fn is_remote_class(class: &str) -> bool {
    matches!(
        class,
        "TscShellContainerClass"
            | "TscShellAxHostClass"
            | "IHWindowClass"
            | "OPContainerClass"
            | "OPWindowClass"
            | "BBarWindowClass"
            | "Transparent Windows Client"
            | "RAIL_WINDOW"
    )
}

fn is_client(process: &str) -> bool {
    let process = process.to_ascii_lowercase();
    matches!(
        process.as_str(),
        "mstsc.exe"
            | "msrdc.exe"
            | "msrdcw.exe"
            | "windows365.exe"
            | "msra.exe"
            | "quickassist.exe"
            | "todesk.exe"
            | "sunloginclient.exe"
            | "sunloginremote.exe"
            | "gameviewer.exe"
            | "anydesk.exe"
            | "teamviewer.exe"
            | "teamviewerqs.exe"
            | "teamviewer_desktop.exe"
            | "rustdesk.exe"
            | "parsecd.exe"
            | "srmanager.exe"
            | "strwinclt.exe"
            | "ultraviewer_desktop.exe"
            | "screenconnect.windowsclient.exe"
            | "remote workforce client.exe"
            | "remoteworkforceclientwpf.exe"
            | "rcclient.exe"
            | "anyviewer.exe"
            | "awesun.exe"
            | "supremo.exe"
            | "rutview.exe"
            | "romfusclient.exe"
            | "radmin.exe"
            | "radmin3.exe"
            | "wfica32.exe"
            | "wfica64.exe"
            | "wfica.exe"
            | "cdviewer.exe"
            | "vmware-remotemks.exe"
            | "vmconnect.exe"
            | "vncviewer.exe"
            | "tvnviewer.exe"
    ) || process.strip_prefix("rustdesk-").is_some_and(|suffix| {
        // The official portable download includes its version in the filename.
        suffix.starts_with(|ch: char| ch.is_ascii_digit()) && suffix.ends_with(".exe")
    })
    || process
        .strip_prefix("aweray_remote")
        .is_some_and(|suffix| suffix.ends_with(".exe"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    use windows_sys::w;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    #[test]
    fn matches_remote_clients_and_the_versioned_rustdesk_download() {
        for exe in [
            "MSTSC.EXE",
            "msrdc.exe",
            "QuickAssist.exe",
            "ToDesk.exe",
            "SunloginClient.exe",
            "AnyDesk.exe",
            "TeamViewer.exe",
            "RustDesk-1.5.4-x86_64.exe",
            "tvnviewer.exe",
        ] {
            assert!(is_client(exe), "{exe}");
        }
        for exe in [
            "notepad.exe",
            "chrome.exe",
            "my-mstsc.exe",
            "RustDesk-Notes.exe",
        ] {
            assert!(!is_client(exe), "{exe}");
        }
    }

    #[test]
    fn matches_the_other_remote_clients_and_their_wildcard_names() {
        for exe in [
            "GameViewer.exe",
            "wfica32.exe",
            "wfica64.exe",
            "wfica.exe",
            "CDViewer.exe",
            "vmware-remotemks.exe",
            "vmconnect.exe",
            "RCClient.exe",
            "AnyViewer.exe",
            "AweSun.exe",
            "aweray_remote_1.2.3.exe",
            "strwinclt.exe",
            "supremo.exe",
            "rutview.exe",
            "ROMFUSClient.exe",
            "radmin.exe",
            "radmin3.exe",
            "teamviewer_desktop.exe",
            "Remote Workforce Client.exe",
            "RemoteWorkforceClientWpf.exe",
        ] {
            assert!(is_client(exe), "{exe}");
        }
        for exe in [
            "GameViewerLauncher.exe",
            "GameViewerServer.exe",
            "vmware-view.exe",
            "aweray_remote_notes.txt",
        ] {
            assert!(!is_client(exe), "{exe}");
        }
    }

    #[test]
    fn matches_remote_session_window_classes() {
        for class in [
            "Transparent Windows Client",
            "RAIL_WINDOW",
            "TscShellContainerClass",
            "IHWindowClass",
        ] {
            assert!(is_remote_class(class), "{class}");
        }
        assert!(!is_remote_class("Chrome_WidgetWin_1"));
    }

    #[test]
    fn excludes_children_of_an_embedded_rdp_control_but_not_local_siblings() {
        unsafe {
            let instance = GetModuleHandleW(null_mut());
            let class = w!("IHWindowClass");
            assert_ne!(
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(DefWindowProcW),
                    hInstance: instance,
                    lpszClassName: class,
                    ..Default::default()
                }),
                0
            );
            let create = |class, parent, style| {
                let window = CreateWindowExW(
                    0,
                    class,
                    null_mut(),
                    style,
                    0,
                    0,
                    100,
                    100,
                    parent,
                    null_mut(),
                    instance,
                    null_mut(),
                );
                assert!(!window.is_null());
                window
            };
            let host = create(w!("STATIC"), null_mut(), WS_POPUP);
            let rdp = create(class, host, WS_CHILD);
            let remote = create(w!("STATIC"), rdp, WS_CHILD);
            let local = create(w!("EDIT"), host, WS_CHILD);
            let actual = (contains(remote), contains(local));

            // A queued request must also be dropped by the selection worker.
            let (requests, worker_requests) = std::sync::mpsc::channel();
            let (worker_reports, reports) = std::sync::mpsc::channel();
            requests
                .send(crate::selection::Request {
                    sequence: 1,
                    source: host as usize,
                    target: remote as usize,
                    x: 0,
                    y: 0,
                    gesture: crate::selection::Gesture::Drag,
                    text_cursor: false,
                    input_tick: 1,
                })
                .unwrap();
            drop(requests);
            let worker = std::thread::spawn(move || {
                crate::selection::run(worker_requests, worker_reports, 0);
            });
            let report = reports.recv_timeout(std::time::Duration::from_secs(5));
            worker.join().unwrap();

            DestroyWindow(host);
            UnregisterClassW(class, instance);
            assert_eq!(actual, (true, false));
            assert!(matches!(
                report.unwrap().outcome,
                crate::selection::Outcome::Excluded
            ));
        }
    }
}
