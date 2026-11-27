//! Embeds assets/icon.ico into victory-launcher.exe so Explorer shows the icon.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winres::WindowsResource::new();
    res.set_icon("assets/icon.ico");
    res.set("ProductName", "VIctory Launcher");
    res.set("FileDescription", "VIctory Launcher");
    if let Err(e) = res.compile() {
        println!("cargo:warning=couldn't embed the exe icon: {e}");
    }
}
