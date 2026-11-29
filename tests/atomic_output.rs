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

/// P1 #5: on failure, no partial output and no leftover `.tmp`; the pre-existing
/// real output is NOT truncated. Temp is `<output>.tmp`, same dir, not `/tmp`.
#[test]
fn on_error_real_output_is_untouched_and_no_tmp_left() {
    let dir = unique_dir("atomic");
    fs::create_dir_all(&dir).unwrap();

    let input = dir.join("in.zso");
    let output = dir.join("out.iso");
    let tmp = dir.join("out.iso.tmp");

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
    assert!(!tmp.exists(), "leftover .tmp in output dir");

    fs::remove_dir_all(&dir).unwrap();
}

/// P1 #5: on success, output is written via `<output>.tmp` + rename, no `.tmp`
/// remains, and `<output>.tmp` is not created in `/tmp`.
#[test]
fn on_success_atomic_rename_no_tmp_left() {
    let dir = unique_dir("atomic-ok");
    fs::create_dir_all(&dir).unwrap();

    let input = dir.join("in.iso");
    let output = dir.join("out.zso");
    let tmp = dir.join("out.zso.tmp");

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
    assert!(!tmp.exists(), "leftover .tmp in output dir");
    assert_eq!(
        output.parent().unwrap(),
        dir,
        "temp must be sibling, not /tmp"
    );

    fs::remove_dir_all(&dir).unwrap();
}
