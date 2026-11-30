use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

#[test]
fn hdl_fix_pads_at_end_without_corrupting_data() {
    let dir = TempDir::with_prefix("ziso-test-").unwrap();

    let input = dir.path().join("input.iso");
    let compressed = dir.path().join("output.zso");
    let output = dir.path().join("output.iso");

    // Compressible but non-zero data: the old bug overwrote the beginning of the
    // data with zeroes, so a roundtrip comparison catches the corruption.
    let data: Vec<u8> = (0..1024 * 1024).map(|i| (i % 251) as u8).collect();
    fs::write(&input, &data).unwrap();

    let status = Command::new(ziso())
        .args([
            input.to_str().unwrap(),
            compressed.to_str().unwrap(),
            "--hdl-fix",
            "--threads",
            "2",
        ])
        .status()
        .unwrap();
    assert!(status.success(), "compression with --hdl-fix failed");

    let compressed_size = fs::metadata(&compressed).unwrap().len();
    assert_eq!(
        compressed_size % 2048,
        0,
        "HDL fix output must be padded to a 2048-byte boundary"
    );

    let status = Command::new(ziso())
        .args([compressed.to_str().unwrap(), output.to_str().unwrap()])
        .status()
        .unwrap();
    assert!(status.success(), "decompression failed");

    assert_eq!(
        fs::read(&output).unwrap(),
        data,
        "HDL fix output does not roundtrip"
    );
}
