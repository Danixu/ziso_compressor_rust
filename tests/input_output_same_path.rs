use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

fn unique_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("ziso-{}-{}-{}", name, std::process::id(), nanos))
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(ziso()).args(args).output().unwrap()
}

fn assert_rejected_and_intact(output: &std::process::Output, input: &PathBuf, original: &[u8]) {
    assert!(!output.status.success(), "expected failure, got success");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("same file") || stderr.to_lowercase().contains("input and output"),
        "unclear error message: {stderr}"
    );
    assert_eq!(
        fs::read(input).unwrap(),
        original,
        "input file was modified"
    );
}

/// P0 #5: `ziso same.iso same.iso` must not destroy the input. Output is opened
/// with `truncate`, so the same-path case has to be rejected before that.
fn check_same_path(force: bool) {
    let dir = unique_dir("same-path");
    fs::create_dir_all(&dir).unwrap();

    let input = dir.join("in.iso");
    let original: Vec<u8> = (0..1_048_576u32).map(|i| (i % 251) as u8).collect();
    fs::write(&input, &original).unwrap();

    let path = input.to_str().unwrap();
    let mut args = vec![path, path];
    if force {
        args.push("--force");
    }

    let output = run(&args);
    assert_rejected_and_intact(&output, &input, &original);

    // No stray output temp was left behind.
    let leftovers: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("in.iso.tmp"))
        .collect();
    assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn same_path_without_force_is_rejected_and_input_intact() {
    check_same_path(false);
}

#[test]
fn same_path_with_force_is_rejected_and_input_intact() {
    check_same_path(true);
}

#[test]
fn same_file_via_different_spelling_is_rejected() {
    let dir = unique_dir("same-path-spelling");
    fs::create_dir_all(&dir).unwrap();

    let input = dir.join("in.iso");
    let original: Vec<u8> = (0..65_536u32).map(|i| (i % 251) as u8).collect();
    fs::write(&input, &original).unwrap();

    // `./in.iso` and `in.iso` inside the same dir canonicalize to the same file.
    let dotted = format!("{}/./in.iso", dir.to_str().unwrap());
    let output = run(&[input.to_str().unwrap(), &dotted, "--force"]);
    assert_rejected_and_intact(&output, &input, &original);

    fs::remove_dir_all(&dir).unwrap();
}
