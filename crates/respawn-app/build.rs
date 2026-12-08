//! Windows only: embeds the app icon (resource id 1, which GPUI's window class and the tray
//! load) and the version block into `respawn.exe`. Other targets do nothing; the guard reads
//! the target OS because build scripts run on the host.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon/respawn.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon_with_id("assets/icon/respawn.ico", "1");
        res.set("ProductName", "Respawn");
        res.set("FileDescription", "Respawn game hub");
        if let Err(e) = res.compile() {
            println!("cargo:warning=cannot embed Windows resources: {e}");
        }
    }
}
