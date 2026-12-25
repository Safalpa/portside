//! Puts the icon and version details into the exe.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("assets/icon.ico").set("ProductName", "Portside").set("FileDescription", "Portside");
        r.compile().expect("adding the icon");
        // Windows' own DLLs come only from System32, never from the folder the exe is in: a portable
        // app is often started from Downloads, where anything may have landed.
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
}
