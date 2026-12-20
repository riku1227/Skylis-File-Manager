use super::*;

#[test]
fn refuses_non_siblings_duplicates_and_unsafe_names_without_writes() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().to_owned();
    let first = parent.join("first");
    let second = parent.join("second");
    fs::create_dir(&first).unwrap();
    fs::write(&second, "keep").unwrap();
    fs::write(first.join("nested"), "nested").unwrap();
    for paths in [
        vec![first.clone()],
        vec![first.clone(), first.clone()],
        vec![first.clone(), first.join("nested")],
        vec![first.clone(), parent.join("missing")],
        vec![first.clone(), parent.join("first/../second")],
    ] {
        assert!(GroupSelection::capture(parent.clone(), paths, || false).is_err());
    }
    let paths = vec![first.clone(), second.clone()];
    assert!(GroupSelection::capture(parent.clone(), paths.clone(), || true).is_err());
    let selection = GroupSelection::capture(parent.clone(), paths, || false).unwrap();
    for invalid in ["", ".", "..", "../elsewhere", "a/b", "NUL", "dir."] {
        assert!(selection.destination(invalid).is_err());
    }
    assert_eq!(selection.destination("整理").unwrap(), parent.join("整理"));
    assert_eq!(fs::read_dir(&parent).unwrap().count(), 2);
    assert_eq!(fs::read(second).unwrap(), b"keep");
    assert_eq!(fs::read(first.join("nested")).unwrap(), b"nested");
}
