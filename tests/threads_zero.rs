use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(ziso()).args(args).output().unwrap()
}

/// P0 #6: `--threads 0` used to hang on large files or emit invalid output and
/// report success. It must be rejected before any worker is started.
#[test]
fn threads_zero_compression_is_rejected() {
    let dir = TempDir::with_prefix("ziso-test-").unwrap();

    let input = dir.path().join("in.iso");
    let output = dir.path().join("out.zso");
    fs::write(&input, vec![0u8; 8 * 1024 * 1024]).unwrap();

    let out = run(&[
        input.to_str().unwrap(),
        output.to_str().unwrap(),
        "--threads",
        "0",
    ]);
    assert!(!out.status.success(), "`--threads 0` must not succeed");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("thread"),
        "unclear error: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!output.exists(), "no output should be created");

    // Short form too.
    let out = run(&[input.to_str().unwrap(), output.to_str().unwrap(), "-t", "0"]);
    assert!(!out.status.success());
    assert!(!output.exists());
}

#[test]
fn threads_one_works() {
    let dir = TempDir::with_prefix("ziso-test-").unwrap();

    let input = dir.path().join("in.iso");
    let output = dir.path().join("out.zso");
    fs::write(&input, vec![0u8; 8 * 1024 * 1024]).unwrap();

    let out = run(&[
        input.to_str().unwrap(),
        output.to_str().unwrap(),
        "--threads",
        "1",
    ]);
    assert!(
        out.status.success(),
        "`--threads 1` should work: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(output.exists());
}

#[test]
fn threads_zero_decompression_is_rejected() {
    let dir = TempDir::with_prefix("ziso-test-").unwrap();

    let input = dir.path().join("in.iso");
    let compressed = dir.path().join("out.zso");
    let output = dir.path().join("out.iso");
    fs::write(&input, vec![0u8; 8 * 1024 * 1024]).unwrap();

    let ok = run(&[
        input.to_str().unwrap(),
        compressed.to_str().unwrap(),
        "--threads",
        "1",
    ]);
    assert!(ok.status.success());
    assert!(compressed.exists());

    let out = run(&[
        compressed.to_str().unwrap(),
        output.to_str().unwrap(),
        "--threads",
        "0",
    ]);
    assert!(!out.status.success(), "`--threads 0` must not succeed");
    assert!(!output.exists(), "no output should be created");
}
