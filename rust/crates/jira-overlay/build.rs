//! Embed the application icon and version information in JiraOverlay.exe,
//! so Explorer, the Start menu, Apps & features and the notification cards
//! all show the same icon.

fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-env-changed=JIRA_OVERLAY_VERSION_OVERRIDE");
    println!("cargo:rerun-if-changed=../jo-core/src/lib.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version = std::env::var("JIRA_OVERLAY_VERSION_OVERRIDE").unwrap_or_else(|_| core_version());
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/app.ico")
        .set("ProductName", "Jira Overlay")
        .set("FileDescription", "Jira Overlay")
        .set("CompanyName", "Jira Overlay")
        .set("OriginalFilename", "JiraOverlay.exe")
        .set("FileVersion", &version)
        .set("ProductVersion", &version);
    // YYYY.MM.DD[.N] packed as four 16-bit parts.
    let parts: Vec<u64> = version.split('.').map(|p| p.parse().unwrap_or(0)).chain([0; 4]).take(4).collect();
    let packed = parts.iter().fold(0u64, |acc, p| (acc << 16) | (p & 0xffff));
    res.set_version_info(winresource::VersionInfo::FILEVERSION, packed)
        .set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed);
    if let Err(e) = res.compile() {
        panic!("embedding the application icon failed: {e}");
    }
}

/// The literal `jo_core::VERSION` (`None => "YYYY.MM.DD"` in jo-core's lib.rs).
fn core_version() -> String {
    let text = std::fs::read_to_string("../jo-core/src/lib.rs").expect("jo-core lib.rs");
    let at = text.find("None => \"").expect("VERSION literal in jo-core") + "None => \"".len();
    text[at..].split('"').next().expect("closing quote").to_owned()
}
