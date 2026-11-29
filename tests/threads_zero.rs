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

/// P0 #6: `--threads 0` used to hang on large files or emit invalid output and
/// report success. It must be rejected before any worker is started.
#[test]
fn threads_zero_compression_is_rejected() {
    let dir = unique_dir("threads0-compress");
    fs::create_dir_all(&dir).unwrap();

    let input = dir.join("in.iso");
    let output = dir.join("out.zso");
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

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn threads_one_works() {
    let dir = unique_dir("threads1");
    fs::create_dir_all(&dir).unwrap();

    let input = dir.join("in.iso");
    let output = dir.join("out.zso");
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

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn threads_zero_decompression_is_rejected() {
    let dir = unique_dir("threads0-decompress");
    fs::create_dir_all(&dir).unwrap();

    let input = dir.join("in.iso");
    let compressed = dir.join("out.zso");
    let output = dir.join("out.iso");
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

    fs::remove_dir_all(&dir).unwrap();
}
