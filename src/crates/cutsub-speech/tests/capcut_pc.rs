//! PC discovery and routing contract; no installed CapCut is required.
use cutsub_speech::capcut::pc::find_library;
#[test]
#[cfg(target_os = "windows")]
fn explicit_installation_selects_numeric_latest_without_fallback() {
    let root = tempfile::tempdir().unwrap();
    for version in ["9.9.0", "9.10.0"] {
        std::fs::create_dir(root.path().join(version)).unwrap();
        std::fs::write(root.path().join(version).join("sscronet.dll"), b"synthetic").unwrap();
    }
    assert_eq!(
        find_library(Some(root.path())).unwrap(),
        root.path().join("9.10.0/sscronet.dll")
    );
    assert!(find_library(Some(&root.path().join("missing.exe"))).is_err());
    let dll = root.path().join("9.9.0/sscronet.dll");
    assert_eq!(find_library(Some(&dll)).unwrap(), dll);
}
