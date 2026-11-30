use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

/// P1 "Archivo vacío": a 0-byte input gets a clear, specific error; no 0-byte
/// ZSO is generated; no `.tmp` is left; no panic.
#[test]
fn empty_input_is_rejected_with_specific_error() {
    let dir = TempDir::with_prefix("ziso-test-").unwrap();

    let input = dir.path().join("empty.iso");
    let output = dir.path().join("out.zso");
    fs::write(&input, b"").unwrap();

    let out = Command::new(ziso())
        .args([input.to_str().unwrap(), output.to_str().unwrap(), "--force"])
        .output()
        .unwrap();

    assert!(!out.status.success(), "empty input must not succeed");

    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        combined.to_lowercase().contains("empty") || combined.contains("0 bytes"),
        "error should say input is empty, got: {combined}"
    );
    // no "Cannot read the input file header: failed to fill whole buffer" confusion
    assert!(
        !combined.contains("failed to fill whole buffer"),
        "cryptic EOF message: {combined}"
    );

    // no 0-byte ZSO generated, no atomic temp left
    assert!(!output.exists(), "no output generated for empty input");
    let leftovers: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("out.zso.tmp"))
        .collect();
    assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
}
