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

/// P0 #8: writer errors must not be silently ignored. `/dev/full` makes every
/// write/seek fail with `ENOSPC`; the command must not print "success".
///
/// Linux-only (`/dev/full`).
#[test]
#[cfg(target_os = "linux")]
fn output_write_failure_is_reported_not_silently_ignored() {
    let dir = unique_dir("writer-error");
    fs::create_dir_all(&dir).unwrap();

    let input = dir.join("in.iso");
    fs::write(&input, vec![0u8; 1024 * 1024]).unwrap();

    let output = Command::new(ziso())
        .args([
            input.to_str().unwrap(),
            "/dev/full",
            "--force",
            "--threads",
            "1",
        ])
        .output()
        .unwrap();

    assert!(
        !output.status.success(),
        "expected failure when output cannot be written"
    );

    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !combined.contains("compressed succesfully")
            && !combined.contains("decompressed succesfully"),
        "printed success despite output error: {combined}"
    );

    fs::remove_dir_all(&dir).unwrap();
}
