fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/app.ico");
    let version = env!("CARGO_PKG_VERSION");
    let numbers = format!(
        "{},{},{},0",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH")
    );
    let resource = include_str!("assets/app.rc")
        .replace("APP_VERSION_NUMBERS", &numbers)
        .replace("APP_VERSION_TEXT", version);
    let path = std::path::Path::new(&std::env::var_os("OUT_DIR").unwrap()).join("app.rc");
    std::fs::write(&path, resource).expect("write version resource");
    embed_resource::compile(&path, embed_resource::NONE)
        .manifest_required()
        .expect("Windows SDK is required to build the application resources");
}
