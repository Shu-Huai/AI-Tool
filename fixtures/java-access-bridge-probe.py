import argparse
import ctypes as c
from ctypes import wintypes as w
import os
from pathlib import Path
import subprocess
import time


class ContextInfo(c.Structure):
    _fields_ = [
        ("name", c.c_wchar * 1024), ("description", c.c_wchar * 1024),
        ("role", c.c_wchar * 256), ("role_en_us", c.c_wchar * 256),
        ("states", c.c_wchar * 256), ("states_en_us", c.c_wchar * 256),
        ("index_in_parent", c.c_int), ("children_count", c.c_int),
        ("x", c.c_int), ("y", c.c_int), ("width", c.c_int), ("height", c.c_int),
        ("component", w.BOOL), ("action", w.BOOL), ("selection", w.BOOL),
        ("text", w.BOOL), ("interfaces", w.BOOL),
    ]


class TextSelection(c.Structure):
    _fields_ = [("start", c.c_int), ("end", c.c_int), ("text", c.c_wchar * 1024)]


USER32 = c.WinDLL("user32", use_last_error=True)
WINDOW_CALLBACK = c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
USER32.EnumWindows.argtypes = [WINDOW_CALLBACK, w.LPARAM]
USER32.GetWindowThreadProcessId.argtypes = [w.HWND, c.POINTER(w.DWORD)]
USER32.IsWindowVisible.argtypes = [w.HWND]
USER32.PeekMessageW.argtypes = [c.POINTER(w.MSG), w.HWND, w.UINT, w.UINT, w.UINT]
USER32.TranslateMessage.argtypes = [c.POINTER(w.MSG)]
USER32.DispatchMessageW.argtypes = [c.POINTER(w.MSG)]
USER32.DispatchMessageW.restype = w.LPARAM


def windows_for(pid):
    windows = []

    @WINDOW_CALLBACK
    def collect(window, _):
        process = w.DWORD()
        USER32.GetWindowThreadProcessId(window, c.byref(process))
        if process.value == pid and USER32.IsWindowVisible(window):
            windows.append(window)
        return True

    USER32.EnumWindows(collect, 0)
    return windows


class JavaBridge:
    def __init__(self, runtime):
        self.dll_dir = os.add_dll_directory(str(runtime / "bin"))
        self.dll = c.CDLL(str(runtime / "bin" / "windowsaccessbridge-64.dll"))
        self.bind("Windows_run", None)()
        self.is_java = self.bind("isJavaWindow", w.BOOL, w.HWND)
        self.context = self.bind("getAccessibleContextFromHWND", w.BOOL, w.HWND, c.POINTER(c.c_long), c.POINTER(c.c_int64))
        self.info = self.bind("getAccessibleContextInfo", w.BOOL, c.c_long, c.c_int64, c.POINTER(ContextInfo))
        self.child = self.bind("getAccessibleChildFromContext", c.c_int64, c.c_long, c.c_int64, c.c_int)
        self.selection = self.bind("getAccessibleTextSelectionInfo", w.BOOL, c.c_long, c.c_int64, c.POINTER(TextSelection))
        self.text_range = self.bind("getAccessibleTextRange", w.BOOL, c.c_long, c.c_int64, c.c_int, c.c_int, w.LPWSTR, c.c_short)
        self.select_range = self.bind("selectTextRange", w.BOOL, c.c_long, c.c_int64, c.c_int, c.c_int)
        self.release = self.bind("releaseJavaObject", None, c.c_long, c.c_int64)

    def bind(self, name, result, *parameters):
        function = getattr(self.dll, name)
        function.argtypes = parameters
        function.restype = result
        return function

    def pump(self):
        message = w.MSG()
        while USER32.PeekMessageW(c.byref(message), None, 0, 0, 1):
            USER32.TranslateMessage(c.byref(message))
            USER32.DispatchMessageW(c.byref(message))

    def fixture_selection(self, window, select_known_editor=False):
        vm, context = c.c_long(), c.c_int64()
        if not self.context(window, c.byref(vm), c.byref(context)) or not context.value:
            return None
        remaining = 100

        def walk(node, depth):
            nonlocal remaining
            try:
                if remaining <= 0:
                    return None
                remaining -= 1
                info = ContextInfo()
                if not self.info(vm.value, node, c.byref(info)) or info.role_en_us == "password text":
                    return None
                if info.text:
                    inspect = True
                    if select_known_editor:
                        sample = c.create_unicode_buffer(32)
                        inspect = self.text_range(vm.value, node, 0, 8, sample, len(sample)) and sample.value == "JAB probe"
                        if inspect:
                            inspect = self.select_range(vm.value, node, 0, 3)
                    if inspect:
                        selected = TextSelection()
                        if self.selection(vm.value, node, c.byref(selected)) and selected.end > selected.start and selected.text:
                            return selected.text
                if depth:
                    for index in range(min(info.children_count, 20)):
                        child = self.child(vm.value, node, index)
                        if child:
                            result = walk(child, depth - 1)
                            if result is not None:
                                return result
                return None
            finally:
                self.release(vm.value, node)

        return walk(context.value, 7)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("runtime", type=Path)
    parser.add_argument("--pid", type=int, help="Check bridge registration only. Do not read selection content.")
    parser.add_argument("--isolated-idea-pid", type=int, help="Test only the isolated IDEA fixture containing the marker JAB probe.")
    args = parser.parse_args()
    runtime = args.runtime.resolve(strict=True)
    bridge = JavaBridge(runtime)
    if args.pid or args.isolated_idea_pid:
        deadline = time.monotonic() + 1.5
        while time.monotonic() < deadline:
            bridge.pump()
            time.sleep(0.02)
        pid = args.pid or args.isolated_idea_pid
        windows = windows_for(pid)
        registered = [window for window in windows if bridge.is_java(window)]
        print(f"PID {pid}: {len(windows)} visible windows, {len(registered)} registered Java windows")
        if args.isolated_idea_pid:
            if any(bridge.fixture_selection(window, select_known_editor=True) == "JAB" for window in registered):
                print("PASS: exact editor selection from the isolated IntelliJ IDEA fixture via Java Access Bridge")
            else:
                raise RuntimeError("No editor exposed the known fixture selection through the bridge")
        return

    fixture = Path(__file__).with_name("SelectionBridgeFixture.java")
    with subprocess.Popen([
        str(runtime / "bin" / "java.exe"),
        "-Djavax.accessibility.assistive_technologies=com.sun.java.accessibility.AccessBridge",
        str(fixture),
    ], stdin=subprocess.DEVNULL, creationflags=subprocess.CREATE_NO_WINDOW) as process:
        try:
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline and process.poll() is None:
                bridge.pump()
                for window in windows_for(process.pid):
                    if bridge.is_java(window) and bridge.fixture_selection(window) == "JAB\n中文选区":
                        print("PASS: exact two-line Unicode selection from a Swing process via Java Access Bridge")
                        return
                time.sleep(0.04)
            raise RuntimeError("The Swing fixture did not expose the expected selection through the bridge")
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=5)


if __name__ == "__main__":
    main()
