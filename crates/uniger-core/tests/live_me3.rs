//! Checks against the real me3 release. Run with `cargo test -- --ignored`.

use uniger_core::me3;

#[test]
#[ignore = "downloads from github.com"]
fn the_newest_me3_installs() {
    let dir = tempfile::tempdir().unwrap();
    let exe = me3::install(me3::DOWNLOAD, dir.path(), &|_, _, _| {}).unwrap();
    assert_eq!(me3::find(dir.path(), dir.path()), Some(exe.clone()));
    assert!(std::fs::read(exe).unwrap().starts_with(b"MZ"));
}
