extern crate bulk_rename_rs;

use bulk_rename_rs::{BulkRename, CollisionStrategy, NoOpCallback};
use std::fs;
use std::fs::File;
use tempfile::tempdir;

#[test]
fn collision_skip() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    File::create(tmp_path.join("file1.txt")).unwrap();
    File::create(tmp_path.join("file2.txt")).unwrap();
    File::create(tmp_path.join("target.txt")).unwrap();

    // Try to rename file1.txt and file2.txt to target.txt
    let bulk_rename = BulkRename::new(tmp_path, r"file\d.txt", "target.txt")
        .unwrap()
        .with_collision_strategy(CollisionStrategy::Skip);
    bulk_rename.execute(NoOpCallback::new());

    // Both should be skipped because target.txt already exists
    assert!(tmp_path.join("file1.txt").exists());
    assert!(tmp_path.join("file2.txt").exists());
    assert!(tmp_path.join("target.txt").exists());
}

#[test]
fn collision_overwrite() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    File::create(tmp_path.join("file1.txt")).unwrap();
    File::create(tmp_path.join("target.txt")).unwrap();

    fs::write(tmp_path.join("file1.txt"), "new content").unwrap();
    fs::write(tmp_path.join("target.txt"), "old content").unwrap();

    let bulk_rename = BulkRename::new(tmp_path, r"file1.txt", "target.txt")
        .unwrap()
        .with_collision_strategy(CollisionStrategy::Overwrite);
    bulk_rename.execute(NoOpCallback::new());

    // file1.txt should be gone, target.txt should have new content
    assert!(!tmp_path.join("file1.txt").exists());
    assert!(tmp_path.join("target.txt").exists());
    assert_eq!(
        fs::read_to_string(tmp_path.join("target.txt")).unwrap(),
        "new content"
    );
}

#[test]
fn collision_suffix() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    File::create(tmp_path.join("file1.txt")).unwrap();
    File::create(tmp_path.join("file2.txt")).unwrap();
    File::create(tmp_path.join("target.txt")).unwrap();

    let bulk_rename = BulkRename::new(tmp_path, r"file(\d).txt", "target.txt")
        .unwrap()
        .with_collision_strategy(CollisionStrategy::Suffix);
    bulk_rename.execute(NoOpCallback::new());

    // One should be target (1).txt, another target (2).txt
    assert!(tmp_path.join("target.txt").exists());
    assert!(tmp_path.join("target (1).txt").exists());
    assert!(tmp_path.join("target (2).txt").exists());
}

#[test]
fn internal_collision_skip() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    File::create(tmp_path.join("file1.txt")).unwrap();
    File::create(tmp_path.join("file2.txt")).unwrap();

    // Both map to target.txt. One should win, one should be skipped.
    let bulk_rename = BulkRename::new(tmp_path, r"file\d.txt", "target.txt")
        .unwrap()
        .with_collision_strategy(CollisionStrategy::Skip);
    bulk_rename.execute(NoOpCallback::new());

    assert!(tmp_path.join("target.txt").exists());
    // Exactly one of file1 or file2 should still exist
    let f1 = tmp_path.join("file1.txt").exists();
    let f2 = tmp_path.join("file2.txt").exists();
    assert!(f1 ^ f2);
}
