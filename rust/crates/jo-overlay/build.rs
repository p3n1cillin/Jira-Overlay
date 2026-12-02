//! Say what this crate's developer tools (`examples/`) are in their file
//! properties. Cargo applies this only to programs built from this crate (its
//! examples and tests). `JiraOverlay.exe` has its own, in `jira-overlay`.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../jo-core/src/lib.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version = core_version();
    // YYYY.MM.DD[.N] packed as four 16-bit parts.
    let parts = version.split('.').map(|p| p.parse().unwrap_or(0)).chain([0; 4]).take(4);
    let packed = parts.fold(0_u64, |acc, p: u64| (acc << 16) | (p & 0xffff));
    let mut res = winresource::WindowsResource::new();
    res.set("ProductName", "Jira Overlay developer tools")
        .set("FileDescription", "Jira Overlay developer tool (not part of the app)")
        .set("CompanyName", "Jira Overlay")
        .set("FileVersion", &version)
        .set("ProductVersion", &version)
        .set_version_info(winresource::VersionInfo::FILEVERSION, packed)
        .set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed);
    if let Err(e) = res.compile() {
        panic!("describing the developer tools failed: {e}");
    }
}

/// The literal `jo_core::VERSION` (`None => "YYYY.MM.DD"` in jo-core's lib.rs).
fn core_version() -> String {
    let text = std::fs::read_to_string("../jo-core/src/lib.rs").expect("jo-core lib.rs");
    let at = text.find("None => \"").expect("VERSION literal in jo-core") + "None => \"".len();
    text[at..].split('"').next().expect("closing quote").to_owned()
}
