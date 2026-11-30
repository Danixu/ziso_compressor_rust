use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

const UNCOMPRESSED_FLAG: u32 = 0x8000_0000;

/// A minimal valid ZSO v1: 1 raw 2048-byte block, `pos_shift = 0`.
fn valid_zso() -> Vec<u8> {
    const BS: usize = 2048;
    let index_end = 24 + 2 * 4; // 32
    let data_end = index_end + BS;

    let mut v = vec![0u8; index_end];
    v[0..4].copy_from_slice(b"ZISO");
    v[4..8].copy_from_slice(&24u32.to_le_bytes());
    v[8..16].copy_from_slice(&(BS as u64).to_le_bytes());
    v[16..20].copy_from_slice(&(BS as u32).to_le_bytes());
    v[20] = 1; // version
    v[21] = 0; // pos_shift
    v[24..28].copy_from_slice(&((index_end as u32) | UNCOMPRESSED_FLAG).to_le_bytes());
    v[28..32].copy_from_slice(&(data_end as u32).to_le_bytes());
    v.extend_from_slice(&[0u8; BS]);
    v
}

fn run_on(bytes: &[u8], dir: &std::path::Path) -> std::process::Output {
    let input = dir.join("in.zso");
    let output = dir.join("out.iso");
    fs::write(&input, bytes).unwrap();
    Command::new(ziso())
        .args([input.to_str().unwrap(), output.to_str().unwrap()])
        .output()
        .unwrap()
}

fn assert_rejected(bytes: &[u8], dir: &std::path::Path, needle: &str) {
    let input = dir.join("in.zso");
    let output = dir.join("out.iso");
    fs::write(&input, bytes).unwrap();
    let output = Command::new(ziso())
        .args([input.to_str().unwrap(), output.to_str().unwrap(), "--force"])
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "expected rejection, got success: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        combined.to_lowercase().contains(&needle.to_lowercase()),
        "error should mention '{needle}', got: {combined}"
    );
}

#[test]
fn header_validation() {
    let dir = TempDir::with_prefix("ziso-test-").unwrap();

    // sanity: valid baseline roundtrips
    let ok = run_on(&valid_zso(), dir.path());
    assert!(ok.status.success(), "baseline should work");
    assert_eq!(
        fs::read(dir.path().join("out.iso")).unwrap(),
        vec![0u8; 2048]
    );

    // header_size != 24
    let mut m = valid_zso();
    m[4..8].copy_from_slice(&25u32.to_le_bytes());
    assert_rejected(&m, dir.path(), "header size");

    // version != 1
    let mut m = valid_zso();
    m[20] = 2;
    assert_rejected(&m, dir.path(), "version");

    // block_size == 0 (would be a division by zero)
    let mut m = valid_zso();
    m[16..20].copy_from_slice(&0u32.to_le_bytes());
    assert_rejected(&m, dir.path(), "block size");

    // an untrusted u32 block_size must be rejected before allocating buffers
    let mut m = valid_zso();
    m[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_rejected(&m, dir.path(), "block size");

    // pos_shift > 4 (invalid shift / alignment)
    let mut m = valid_zso();
    m[21] = 5;
    assert_rejected(&m, dir.path(), "position shift");

    // huge original_size cannot trigger a huge index allocation
    let mut m = valid_zso();
    m[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
    assert_rejected(&m, dir.path(), "index");

    // non-monotonic index table
    let mut m = valid_zso();
    m[28..32].copy_from_slice(&0u32.to_le_bytes()); // index[1] < index[0]
    assert_rejected(&m, dir.path(), "monotonic");

    // stored size larger than block_size + alignment
    let mut m = valid_zso();
    m[28..32].copy_from_slice(&(32u32 + 4096).to_le_bytes());
    assert_rejected(&m, dir.path(), "exceeds block_size");

    // index claims a block that is not present in the file (truncated data)
    let m = valid_zso();
    assert_rejected(
        &m[..(32 + 1024)],
        dir.path(),
        "does not match the expected size",
    );
}
