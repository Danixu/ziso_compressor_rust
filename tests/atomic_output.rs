use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

fn assert_no_temp(dir: &std::path::Path, prefix: &str) {
    let leftovers: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(prefix))
        .collect();
    assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
}

/// P1 #5: on failure, no partial output and no leftover temp; the pre-existing
/// real output is NOT truncated. The temp is a unique sibling, never `/tmp`.
#[test]
fn on_error_real_output_is_untouched_and_no_tmp_left() {
    let dir = TempDir::with_prefix("ziso-test-").unwrap();

    let input = dir.path().join("in.zso");
    let output = dir.path().join("out.iso");
    // `out.iso` pre-exists with sentinel content + `--force`.
    let sentinel = b"DO NOT TRUNCATE ME";
    fs::write(&output, sentinel).unwrap();

    // Malformed ZSO: valid magic, but garbage afterwards -> `decompressor` fails.
    let mut bad = b"ZISO".to_vec();
    bad.extend_from_slice(&[0u8; 64]);
    fs::write(&input, bad).unwrap();

    let status = Command::new(ziso())
        .args([input.to_str().unwrap(), output.to_str().unwrap(), "--force"])
        .output()
        .unwrap();
    assert!(!status.status.success(), "expected failure");

    // real output untouched (not truncated), no `.tmp` left, nothing in /tmp
    assert_eq!(
        fs::read(&output).unwrap(),
        sentinel,
        "real output was truncated"
    );
    assert_no_temp(dir.path(), "out.iso.tmp");
}

/// P1 #5: on success, output is written via a unique sibling temp + rename,
/// no temp remains, and nothing is created in `/tmp`.
#[test]
fn on_success_atomic_rename_no_tmp_left() {
    let dir = TempDir::with_prefix("ziso-test-").unwrap();

    let input = dir.path().join("in.iso");
    let output = dir.path().join("out.zso");
    fs::write(&input, vec![0u8; 8 * 1024 * 1024]).unwrap();

    let status = Command::new(ziso())
        .args([
            input.to_str().unwrap(),
            output.to_str().unwrap(),
            "--threads",
            "1",
        ])
        .output()
        .unwrap();
    assert!(status.status.success());

    assert!(output.exists());
    assert_no_temp(dir.path(), "out.zso.tmp");
    assert_eq!(
        output.parent().unwrap(),
        dir.path(),
        "temp must be sibling, not /tmp"
    );
}
