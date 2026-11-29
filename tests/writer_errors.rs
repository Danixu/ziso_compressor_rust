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

/// P0 #8: an output failure must not be silently ignored or reported as
/// success. The atomic flow writes to `<output>.tmp`, so making that path a
/// directory forces `File::create` to fail with `EISDIR` without touching any
/// device node (unlike the old `/dev/full` test, which could rename over
/// `/dev/full` when run as root).
#[test]
fn output_failure_is_reported_not_silently_ignored() {
    let dir = unique_dir("writer-error");
    fs::create_dir_all(&dir).unwrap();

    let input = dir.join("in.iso");
    fs::write(&input, vec![0u8; 1024 * 1024]).unwrap();

    let output = dir.join("blocked.zso");
    let mut temp_name = output.as_os_str().to_os_string();
    temp_name.push(".tmp");
    let temp = PathBuf::from(temp_name);
    fs::create_dir(&temp).unwrap();

    let result = Command::new(ziso())
        .args([
            input.to_str().unwrap(),
            output.to_str().unwrap(),
            "--force",
            "--threads",
            "1",
        ])
        .output()
        .unwrap();

    assert!(
        !result.status.success(),
        "expected failure when output cannot be opened"
    );
    assert!(
        !output.exists(),
        "real output must not be created on failure"
    );
    assert!(temp.is_dir(), "the blocking path must be left untouched");

    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        !combined.contains("compressed success") && !combined.contains("decompressed success"),
        "printed success despite output error: {combined}"
    );

    fs::remove_dir_all(&dir).unwrap();
}
