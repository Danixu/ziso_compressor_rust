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

/// P1 "Detección de tipo solo por magic": an ISO starting with `ZISO` would be
/// auto-detected as a ZSO. `--compress` forces compression.
#[test]
fn compress_flag_forces_compression_of_input_starting_with_ziso_magic() {
    let dir = unique_dir("force-compress");
    fs::create_dir_all(&dir).unwrap();

    let input = dir.join("in.iso");
    // starts with "ZISO" magic, but is a plain (fake) ISO
    let mut data = b"ZISO".to_vec();
    data.extend_from_slice(&[0u8; 4092]);
    fs::write(&input, &data).unwrap();

    // auto-detect: `ZISO` magic -> treated as ZSO -> decompression error
    let auto_out = dir.join("auto.zso");
    let auto = run(&[
        input.to_str().unwrap(),
        auto_out.to_str().unwrap(),
        "--force",
    ]);
    assert!(!auto.status.success(), "auto-detect should misfire as ZSO");

    // `--compress`: force compression
    let out_zso = dir.join("out.zso");
    let forced = run(&[
        input.to_str().unwrap(),
        out_zso.to_str().unwrap(),
        "--force",
        "--compress",
    ]);
    assert!(
        forced.status.success(),
        "`--compress` should force compression: {}",
        String::from_utf8_lossy(&forced.stderr)
    );
    assert!(out_zso.exists());
    assert_eq!(&fs::read(&out_zso).unwrap()[0..4], b"ZISO"); // produced a real ZSO

    // roundtrip back
    let out_iso = dir.join("out.iso");
    let dec = run(&[out_zso.to_str().unwrap(), out_iso.to_str().unwrap()]);
    assert!(dec.status.success());
    assert_eq!(fs::read(&out_iso).unwrap(), data);

    fs::remove_dir_all(&dir).unwrap();
}

/// `--decompress` forces decompression (still requires a valid ZSO).
#[test]
fn decompress_flag_forces_decompression() {
    let dir = unique_dir("force-decompress");
    fs::create_dir_all(&dir).unwrap();

    let input = dir.join("in.iso");
    let zso = dir.join("out.zso");
    let output = dir.join("out.iso");
    fs::write(&input, vec![0u8; 8 * 1024 * 1024]).unwrap();

    assert!(
        run(&[
            input.to_str().unwrap(),
            zso.to_str().unwrap(),
            "--threads",
            "1"
        ])
        .status
        .success()
    );
    let out = run(&[
        zso.to_str().unwrap(),
        output.to_str().unwrap(),
        "--decompress",
    ]);
    assert!(
        out.status.success(),
        "`--decompress` failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(output.exists());

    fs::remove_dir_all(&dir).unwrap();
}

/// `--compress` and `--decompress` are mutually exclusive.
#[test]
fn compress_and_decompress_conflict() {
    let dir = unique_dir("conflict");
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("in.iso");
    fs::write(&input, vec![0u8; 2048]).unwrap();

    let out = run(&[
        input.to_str().unwrap(),
        dir.join("out").to_str().unwrap(),
        "--compress",
        "--decompress",
    ]);
    assert!(
        !out.status.success(),
        "`--compress --decompress` must conflict"
    );

    fs::remove_dir_all(&dir).unwrap();
}
