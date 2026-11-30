use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

/// An output failure must not be silently ignored or reported as success.
/// Making the real output a directory makes the final rename fail, which also
/// exercises temp cleanup on the publish path (no device node is touched).
#[test]
fn output_failure_is_reported_not_silently_ignored() {
    let dir = TempDir::with_prefix("ziso-test-").unwrap();

    let input = dir.path().join("in.iso");
    fs::write(&input, vec![0u8; 1024 * 1024]).unwrap();

    let output = dir.path().join("blocked.zso");
    fs::create_dir(&output).unwrap();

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
        output.is_dir(),
        "the blocking output must be left untouched"
    );
    let leftovers: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("blocked.zso.tmp"))
        .collect();
    assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");

    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        !combined.contains("compressed success") && !combined.contains("decompressed success"),
        "printed success despite output error: {combined}"
    );
}
