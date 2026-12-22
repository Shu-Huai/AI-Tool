fn main() {
    // tauri-build 生成的 resource.rc 引用这个图标，但不会替它登记变更；
    // 不写这一行，换图标后 exe 里嵌着的仍是上一次编译进 resource.lib 的旧图标。
    println!("cargo:rerun-if-changed=assets/app.ico");
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .windows_attributes(tauri_build::WindowsAttributes::new().window_icon_path("assets/app.ico")),
    )
    .expect("failed to run tauri-build");
}
