extern crate bulk_rename_rs;

use bulk_rename_rs::{BulkRename, Error, NoOpCallback};
use regex::Regex;
use std::fs;
use std::fs::File;
use std::path::Path;
use tempfile::tempdir;

#[test]
fn bulk_rename_has_match() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    fs::create_dir_all(tmp_path.join("a/b/c")).unwrap();
    File::create(tmp_path.join("test_123.txt")).unwrap();
    File::create(tmp_path.join("foo_123.txt")).unwrap();
    File::create(tmp_path.join("a/test_234.txt")).unwrap();
    File::create(tmp_path.join("a/foo_234.txt")).unwrap();
    File::create(tmp_path.join("a/b/test_345.txt")).unwrap();
    File::create(tmp_path.join("a/b/foo_345.txt")).unwrap();

    let bulk_rename = BulkRename::new(tmp_path, r"(test)_(\d+).txt", r"${2}_${1}.txt").unwrap();
    bulk_rename.execute(NoOpCallback::new());

    assert!(tmp_path.join("foo_123.txt").exists());
    assert!(tmp_path.join("a/foo_234.txt").exists());
    assert!(tmp_path.join("a/b/foo_345.txt").exists());

    assert!(!tmp_path.join("test_123.txt").exists());
    assert!(!tmp_path.join("a/test_234.txt").exists());
    assert!(!tmp_path.join("a/b/test_345.txt").exists());

    assert!(tmp_path.join("123_test.txt").exists());
    assert!(tmp_path.join("a/234_test.txt").exists());
    assert!(tmp_path.join("a/b/345_test.txt").exists());
}

#[test]
fn bulk_rename_no_match() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    fs::create_dir_all(tmp_path.join("a/b/c")).unwrap();
    File::create(tmp_path.join("test_123.txt")).unwrap();
    File::create(tmp_path.join("a/test_234.txt")).unwrap();
    File::create(tmp_path.join("a/b/test_345.txt")).unwrap();

    let bulk_rename = BulkRename::new(tmp_path, r"foobar.txt", r"${2}_${1}.txt").unwrap();
    bulk_rename.execute(NoOpCallback::new());

    assert!(tmp_path.join("test_123.txt").exists());
    assert!(tmp_path.join("a/test_234.txt").exists());
    assert!(tmp_path.join("a/b/test_345.txt").exists());
}

#[test]
fn bulk_rename_unicode_chars() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    File::create(tmp_path.join("中文.txt")).unwrap();
    File::create(tmp_path.join("日本.txt")).unwrap();

    let bulk_rename = BulkRename::new(tmp_path, r"中文.txt", r"英语.txt").unwrap();
    bulk_rename.execute(NoOpCallback::new());

    assert!(tmp_path.join("日本.txt").exists());
    assert!(!tmp_path.join("中文.txt").exists());
    assert!(tmp_path.join("英语.txt").exists());
}

#[test]
fn path_is_not_a_directory() {
    let bulk_rename = BulkRename::new(Path::new("doesntexist"), "foo", "bar");
    assert!(matches!(bulk_rename.unwrap_err(), Error::NotDirError));
}

#[test]
fn regex_is_invalid() {
    let bulk_rename = BulkRename::new(Path::new("."), r"(\d+", "bar");
    assert!(matches!(bulk_rename.unwrap_err(), Error::RegexError(_)));
}

#[test]
fn bulk_rename_ignore_case() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    File::create(tmp_path.join("TEST.txt")).unwrap();

    let bulk_rename = BulkRename::new(tmp_path, r"test", "renamed")
        .unwrap()
        .with_case_insensitive(true)
        .unwrap();
    bulk_rename.execute(NoOpCallback::new());

    assert!(tmp_path.join("renamed.txt").exists());
    assert!(!tmp_path.join("TEST.txt").exists());
}

#[test]
fn bulk_rename_extension_filter() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    File::create(tmp_path.join("test.txt")).unwrap();
    File::create(tmp_path.join("test.jpg")).unwrap();

    let mut exts = std::collections::HashSet::new();
    exts.insert("txt".to_string());

    let bulk_rename = BulkRename::new(tmp_path, r"test", "renamed")
        .unwrap()
        .with_extensions(exts);
    bulk_rename.execute(NoOpCallback::new());

    assert!(tmp_path.join("renamed.txt").exists());
    assert!(tmp_path.join("test.jpg").exists());
    assert!(!tmp_path.join("test.txt").exists());
}

#[test]
fn bulk_rename_include_exclude() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    File::create(tmp_path.join("include_me.txt")).unwrap();
    File::create(tmp_path.join("exclude_me.txt")).unwrap();
    File::create(tmp_path.join("other.txt")).unwrap();

    let bulk_rename = BulkRename::new(tmp_path, r"(.*)_me", r"renamed_$1")
        .unwrap()
        .with_include_patterns(vec![".*_me".to_string()])
        .unwrap()
        .with_exclude_patterns(vec!["exclude.*".to_string()])
        .unwrap();
    bulk_rename.execute(NoOpCallback::new());

    assert!(tmp_path.join("renamed_include.txt").exists());
    assert!(tmp_path.join("exclude_me.txt").exists());
    assert!(tmp_path.join("other.txt").exists());
}

#[test]
fn bulk_rename_max_depth() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    fs::create_dir_all(tmp_path.join("sub")).unwrap();
    File::create(tmp_path.join("root.txt")).unwrap();
    File::create(tmp_path.join("sub/nested.txt")).unwrap();

    let bulk_rename = BulkRename::new(tmp_path, r"(.*)\.txt", r"renamed_$1.txt")
        .unwrap()
        .with_max_depth(Some(1));
    bulk_rename.execute(NoOpCallback::new());

    assert!(tmp_path.join("renamed_root.txt").exists());
    assert!(tmp_path.join("sub/nested.txt").exists());
    assert!(!tmp_path.join("root.txt").exists());
}

#[test]
fn bulk_rename_counter() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    File::create(tmp_path.join("file_a.txt")).unwrap();
    File::create(tmp_path.join("file_b.txt")).unwrap();

    let bulk_rename = BulkRename::new(tmp_path, r"file_(.*)\.txt", r"image_{i}.txt")
        .unwrap()
        .with_counter_start(10);
    // Use sequential to ensure deterministic order for test assertion
    bulk_rename.run(|old, new| {
        fs::rename(old, new).unwrap();
    });

    assert!(tmp_path.join("image_10.txt").exists());
    assert!(tmp_path.join("image_11.txt").exists());
}

#[test]
fn bulk_rename_counter_padding() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    File::create(tmp_path.join("file.txt")).unwrap();

    let bulk_rename = BulkRename::new(tmp_path, r"file\.txt", r"file_{i:3}.txt").unwrap();

    // Let's do real renames.
    let mut names = Vec::new();
    bulk_rename.run(|_, new| {
        names.push(new.file_name().unwrap().to_string_lossy().to_string());
    });

    assert!(names.contains(&"file_001.txt".to_string()));
}

#[test]
fn bulk_rename_date() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    File::create(tmp_path.join("file.txt")).unwrap();

    let bulk_rename = BulkRename::new(tmp_path, r"file\.txt", r"file_{date}.txt").unwrap();

    let mut names = Vec::new();
    bulk_rename.run(|_, new| {
        names.push(new.file_name().unwrap().to_string_lossy().to_string());
    });

    let name = &names[0];
    let re = Regex::new(r"file_\d{4}-\d{2}-\d{2}\.txt").unwrap();
    assert!(
        re.is_match(name),
        "Name {} did not match expected date format",
        name
    );
}

#[test]
fn bulk_rename_date_custom() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    File::create(tmp_path.join("file.txt")).unwrap();

    let bulk_rename = BulkRename::new(tmp_path, r"file\.txt", r"file_{date:%Y}.txt").unwrap();

    let mut names = Vec::new();
    bulk_rename.run(|_, new| {
        names.push(new.file_name().unwrap().to_string_lossy().to_string());
    });

    let name = &names[0];
    let current_year = chrono::Local::now().format("%Y").to_string();
    assert_eq!(name, &format!("file_{}.txt", current_year));
}

#[test]
fn bulk_rename_transformations() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    File::create(tmp_path.join("hello world.txt")).unwrap();

    // Test upper, lower, title
    let bulk_rename = BulkRename::new(
        tmp_path,
        r"(hello) (world)\.txt",
        r"{u:$1}_{l:$2}_{t:$1 $2}.txt",
    )
    .unwrap();

    let mut names = Vec::new();
    bulk_rename.run(|_, new| {
        names.push(new.file_name().unwrap().to_string_lossy().to_string());
    });

    assert_eq!(names[0], "HELLO_world_Hello World.txt");
}

#[test]
fn bulk_rename_transformations_nested() {
    let dir = tempdir().unwrap();
    let tmp_path = dir.path();
    File::create(tmp_path.join("test.txt")).unwrap();

    let bulk_rename = BulkRename::new(tmp_path, r"(test)\.txt", r"{u:{l:$1}}.txt").unwrap();

    let mut names = Vec::new();
    bulk_rename.run(|_, new| {
        names.push(new.file_name().unwrap().to_string_lossy().to_string());
    });

    assert_eq!(names[0], "TEST.txt");
}
