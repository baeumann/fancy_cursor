//! Puts the icon and the version information into RubberRingFollower.exe.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon_with_id("assets/icon.ico", "1")
        .set("ProductName", "Rubber Ring Follower")
        .set("FileDescription", "Rubber Ring Follower");
    if let Err(error) = resource.compile() {
        // the program works without it; only its icon would be the Windows default
        println!("cargo:warning=The program icon could not be embedded: {error}");
    }
}
