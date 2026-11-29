use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

fn unique_dir(name: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("ziso-{}-{}-{}", name, std::process::id(), nanos))
}

#[test]
fn hdl_fix_pads_at_end_without_corrupting_data() {
    let dir = unique_dir("hdl-fix");
    fs::create_dir_all(&dir).unwrap();

    let input = dir.join("input.iso");
    let compressed = dir.join("output.zso");
    let output = dir.join("output.iso");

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

    fs::remove_dir_all(&dir).unwrap();
}
