//! Embeds assets/app.ico in the Windows .exe (the icon Explorer shows).
//! Needs the Windows SDK resource compiler (rc.exe), which comes with the
//! Visual Studio Build Tools that Rust uses on Windows. If it can't be found
//! the build still succeeds, just without the .exe icon.

fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/app.ico")
        .set("ProductName", "MoBe File Manager")
        .set("FileDescription", "MoBe File Manager");
    if let Err(e) = res.compile() {
        println!("cargo:warning=Could not embed the .exe icon ({e}). The app still works.");
    }
}
