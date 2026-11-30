//! Tests of the file and `data:` access.
//!
//! Pattern: Test Fixture - one temporary tree (a root with a secret next to it), each test attacks it differently.

use super::*;
use crate::error::Kind;
use std::os::unix::fs::symlink;

fn tree() -> (tempfile::TempDir, tempfile::TempDir) {
    let outer = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir_in(outer.path()).unwrap();
    std::fs::write(root.path().join("a.css"), "p{}").unwrap();
    std::fs::create_dir(root.path().join("sub")).unwrap();
    std::fs::write(root.path().join("sub/b.txt"), "b").unwrap();
    std::fs::write(outer.path().join("secret.txt"), "secret").unwrap();
    (outer, root)
}

fn load(root: &Root, addr: &str) -> Result<Vec<u8>, RenderError> {
    load_top(Some(root), addr, MAX_RESOURCE).map(|l| l.bytes)
}

#[test]
fn files_below_the_root_are_read_relative_and_absolute() {
    let (_o, r) = tree();
    let root = Root::open(r.path().to_str().unwrap()).unwrap();
    assert_eq!(load(&root, "file:a.css").unwrap(), b"p{}");
    assert_eq!(load(&root, "file:sub/b.txt").unwrap(), b"b");
    let abs = format!("file://{}/a.css", r.path().display());
    assert_eq!(load(&root, &abs).unwrap(), b"p{}");
}

#[test]
fn dot_dot_and_absolute_outside_are_403() {
    let (o, r) = tree();
    let root = Root::open(r.path().to_str().unwrap()).unwrap();
    let name = r.path().file_name().unwrap().to_str().unwrap().to_string();
    assert_eq!(
        load(&root, "file:../secret.txt").unwrap_err().kind,
        Kind::OutsideRoot
    );
    assert_eq!(
        load(&root, "file:sub/../../secret.txt").unwrap_err().kind,
        Kind::OutsideRoot
    );
    assert_eq!(
        load(&root, "file:/etc/passwd").unwrap_err().kind,
        Kind::OutsideRoot
    );
    let up = format!("file://{}/{name}/../secret.txt", o.path().display());
    assert_eq!(load(&root, &up).unwrap_err().kind, Kind::OutsideRoot);
    let enc = format!("file://{}/%2e%2e/secret.txt", r.path().display());
    assert_eq!(load(&root, &enc).unwrap_err().kind, Kind::OutsideRoot);
}

#[test]
fn symlinks_that_lead_out_are_403_and_inner_ones_work() {
    let (o, r) = tree();
    symlink(o.path().join("secret.txt"), r.path().join("out.txt")).unwrap();
    symlink("/etc", r.path().join("etc")).unwrap();
    symlink("a.css", r.path().join("inner.css")).unwrap();
    let root = Root::open(r.path().to_str().unwrap()).unwrap();
    assert_eq!(
        load(&root, "file:out.txt").unwrap_err().kind,
        Kind::OutsideRoot
    );
    assert_eq!(
        load(&root, "file:etc/passwd").unwrap_err().kind,
        Kind::OutsideRoot
    );
    assert_eq!(load(&root, "file:inner.css").unwrap(), b"p{}");
}

#[test]
fn schemes_root_and_data() {
    let (_o, r) = tree();
    let root = Root::open(r.path().to_str().unwrap()).unwrap();
    let e = load(&root, "https://example.org/").unwrap_err();
    assert_eq!(
        (e.kind, e.detail.as_str()),
        (Kind::Unsupported, "render.html.net")
    );
    assert_eq!(
        load_top(None, "file:a.css", MAX_RESOURCE)
            .err()
            .unwrap()
            .kind,
        Kind::OutsideRoot
    );
    assert_eq!(
        load(&root, "data:text/html;base64,PGI+aTwvYj4=").unwrap(),
        b"<b>i</b>"
    );
    assert_eq!(load(&root, "data:,%3Cp%3E").unwrap(), b"<p>");
    assert!(Root::open("relative/dir").is_err());
    assert!(Root::open("/a/../b").is_err());
    assert!(Root::open("file:///tmp").is_err());
}
