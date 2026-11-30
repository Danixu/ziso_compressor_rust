use std::process::Command;
use tempfile::TempDir;

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

#[test]
fn min_savings_bytes_and_percent_are_mutually_exclusive() {
    let dir = TempDir::with_prefix("ziso-min-savings-").unwrap();
    let input = dir.path().join("in.iso");
    let output = dir.path().join("out.zso");
    std::fs::write(&input, vec![0u8; 4096]).unwrap();

    let result = Command::new(ziso())
        .args([
            input.to_str().unwrap(),
            output.to_str().unwrap(),
            "--force",
            "--min-savings-bytes",
            "100",
            "--min-savings-percent",
            "1",
        ])
        .output()
        .unwrap();

    assert!(!result.status.success(), "both thresholds were accepted");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("cannot be used with"),
        "unexpected error: {stderr}"
    );
    assert!(!output.exists(), "output was created despite CLI error");
}

#[test]
fn min_savings_percent_must_be_valid() {
    let dir = TempDir::with_prefix("ziso-min-savings-").unwrap();
    let input = dir.path().join("in.iso");
    let output = dir.path().join("out.zso");
    std::fs::write(&input, vec![0u8; 4096]).unwrap();

    for bad in ["-1", "100", "101", "NaN", "inf", "not-a-number"] {
        let result = Command::new(ziso())
            .args([
                input.to_str().unwrap(),
                output.to_str().unwrap(),
                "--force",
                "--min-savings-percent",
                bad,
            ])
            .output()
            .unwrap();
        assert!(!result.status.success(), "`{bad}` was accepted");
    }
}

#[test]
fn min_savings_bytes_must_be_smaller_than_block_size() {
    let dir = TempDir::with_prefix("ziso-min-savings-").unwrap();
    let input = dir.path().join("in.iso");
    let output = dir.path().join("out.zso");
    std::fs::write(&input, vec![0u8; 4096]).unwrap();

    for bad in ["2048", "2049"] {
        let result = Command::new(ziso())
            .args([
                input.to_str().unwrap(),
                output.to_str().unwrap(),
                "--force",
                "--block-size",
                "2048",
                "--min-savings-bytes",
                bad,
            ])
            .output()
            .unwrap();
        assert!(!result.status.success(), "`{bad}` was accepted");
        assert!(
            !output.exists(),
            "output was created despite invalid threshold"
        );
    }
}
