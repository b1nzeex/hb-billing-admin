// Gives the exe the Hosting Bot icon and name in Explorer and the taskbar.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "Hosting Bot Admin");
        res.set("FileDescription", "Hosting Bot Admin");
        res.set("CompanyName", "Hosting Bot, LLC");
        res.compile().expect("couldn't add the app icon");
    }
}
