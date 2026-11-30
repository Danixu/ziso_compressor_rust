//! Coverage for the P3 UX options `--quiet`, `--check` and `--verify`.
use tempfile::TempDir;

use std::fs;
use std::process::Command;

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

/// `RUST_LOG` from the environment can override `--quiet`; every child gets a
/// clean environment so these assertions test the flag, not the host shell.
fn ziso_cmd() -> Command {
    let mut cmd = Command::new(ziso());
    cmd.env_remove("RUST_LOG");
    cmd
}

fn input_bytes(len: usize) -> Vec<u8> {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        out.push(z as u8);
    }
    out
}

#[test]
fn quiet_suppresses_output_but_still_compresses() {
    let dir = TempDir::with_prefix("ziso-test-").unwrap();
    let input = dir.path().join("in.iso");
    let output = dir.path().join("out.zso");
    let data = input_bytes(256 * 1024);
    std::fs::write(&input, &data).unwrap();

    let result = ziso_cmd()
        .args([
            input.to_str().unwrap(),
            output.to_str().unwrap(),
            "--force",
            "--quiet",
            "--threads",
            "2",
        ])
        .output()
        .unwrap();

    assert!(result.status.success(), "compression failed");
    assert!(
        result.stdout.is_empty() && result.stderr.is_empty(),
        "--quiet still printed: {:?} {:?}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(output.exists() && std::fs::metadata(&output).unwrap().len() > 0);
}

#[test]
fn success_message_matches_operation() {
    let dir = TempDir::with_prefix("ziso-test-").unwrap();
    let input = dir.path().join("in.iso");
    let zso = dir.path().join("out.zso");
    let restored = dir.path().join("restored.iso");
    std::fs::write(&input, input_bytes(4096)).unwrap();

    let compress = ziso_cmd()
        .args([
            input.to_str().unwrap(),
            zso.to_str().unwrap(),
            "--force",
            "--threads",
            "1",
        ])
        .output()
        .unwrap();
    assert!(compress.status.success(), "compression failed");
    let compress_log = String::from_utf8_lossy(&compress.stderr);
    assert!(
        compress_log.contains("File compressed successfully!"),
        "wrong compression success message: {compress_log}"
    );
    assert!(
        !compress_log.contains("File decompressed successfully!"),
        "compression reported decompression: {compress_log}"
    );

    let decompress = ziso_cmd()
        .args([
            zso.to_str().unwrap(),
            restored.to_str().unwrap(),
            "--force",
            "--threads",
            "1",
        ])
        .output()
        .unwrap();
    assert!(decompress.status.success(), "decompression failed");
    let decompress_log = String::from_utf8_lossy(&decompress.stderr);
    assert!(
        decompress_log.contains("File decompressed successfully!"),
        "wrong decompression success message: {decompress_log}"
    );
    assert!(
        !decompress_log.contains("File compressed successfully!"),
        "decompression reported compression: {decompress_log}"
    );
}

#[test]
fn check_validates_zso_without_extracting() {
    let dir = TempDir::with_prefix("ziso-test-").unwrap();
    let input = dir.path().join("in.iso");
    let zso = dir.path().join("out.zso");
    std::fs::write(&input, input_bytes(256 * 1024)).unwrap();

    let make = ziso_cmd()
        .args([
            input.to_str().unwrap(),
            zso.to_str().unwrap(),
            "--force",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert!(make.success());

    let check = ziso_cmd()
        .args([zso.to_str().unwrap(), "--check", "--quiet"])
        .status()
        .unwrap();
    assert!(check.success(), "valid ZSO rejected by --check");

    let bad = ziso_cmd()
        .args([input.to_str().unwrap(), "--check", "--quiet"])
        .status()
        .unwrap();
    assert!(!bad.success(), "--check accepted a non-ZSO file");

    // No throwaway output must be left behind.
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        2,
        "--check left a temporary file"
    );
}

#[test]
fn verify_works_for_compression_and_decompression() {
    let dir = TempDir::with_prefix("ziso-test-").unwrap();
    let input = dir.path().join("in.iso");
    let zso = dir.path().join("out.zso");
    let restored = dir.path().join("restored.iso");
    let data = input_bytes(512 * 1024);
    std::fs::write(&input, &data).unwrap();

    let compress = ziso_cmd()
        .args([
            input.to_str().unwrap(),
            zso.to_str().unwrap(),
            "--force",
            "--verify",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert!(compress.success(), "--verify failed on compression");

    let decompress = ziso_cmd()
        .args([
            zso.to_str().unwrap(),
            restored.to_str().unwrap(),
            "--force",
            "--verify",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert!(decompress.success(), "--verify failed on decompression");
    assert_eq!(std::fs::read(&restored).unwrap(), data);

    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        3,
        "--verify left scratch files behind"
    );
}

/// `--check` reuses the full decompressor, so corruption in a data block must
/// be rejected even though the header and index are untouched.
#[test]
fn check_rejects_block_corruption() {
    let dir = TempDir::with_prefix("ziso-check-corrupt-").unwrap();
    let input = dir.path().join("in.iso");
    let zso = dir.path().join("out.zso");
    fs::write(&input, vec![0x5A; 8 * 1024]).unwrap();

    let make = ziso_cmd()
        .args([input.to_str().unwrap(), zso.to_str().unwrap(), "--quiet"])
        .status()
        .unwrap();
    assert!(make.success(), "baseline compression failed");

    let valid = ziso_cmd()
        .args([zso.to_str().unwrap(), "--check", "--quiet"])
        .status()
        .unwrap();
    assert!(valid.success(), "valid ZSO was rejected by --check");

    let bytes = fs::read(&zso).unwrap();
    let first_entry = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    let data_start = (first_entry & 0x7FFF_FFFF) as usize;
    assert!(
        data_start > 32 && data_start + 1 < bytes.len(),
        "unexpected index layout: first entry {first_entry:#010x}"
    );

    let mut corrupted = bytes.clone();
    for byte in corrupted[data_start..].iter_mut() {
        *byte = 0xFF;
    }
    fs::write(&zso, &corrupted).unwrap();

    let check = ziso_cmd()
        .args([zso.to_str().unwrap(), "--check", "--quiet"])
        .output()
        .unwrap();
    assert!(
        !check.status.success(),
        "--check accepted a corrupted block"
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(!combined.contains("panicked"), "check panicked: {combined}");
    assert!(
        !fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().starts_with("out.zso.tmp")),
        "--check left a temp file after a corrupt block"
    );
}
