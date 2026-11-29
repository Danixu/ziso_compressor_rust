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

/// P1 "Validar `--block-size` múltiplo de 2048": range 2048..=131072 AND % 2048 == 0.
#[test]
fn block_size_must_be_multiple_of_2048_in_range() {
    let dir = unique_dir("block-size");
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("in.iso");
    fs::write(&input, vec![0u8; 8 * 1024 * 1024]).unwrap();

    // rejected: not a multiple of 2048
    for bad in ["2050", "3000", "2047", "2049", "131070"] {
        let out = run(&[
            input.to_str().unwrap(),
            dir.join(format!("bad-{bad}.zso")).to_str().unwrap(),
            "--block-size",
            bad,
            "--force",
        ]);
        assert!(
            !out.status.success(),
            "`--block-size {bad}` must be rejected"
        );
    }

    // rejected: out of range
    for bad in ["0", "1024", "262144"] {
        let out = run(&[
            input.to_str().unwrap(),
            dir.join(format!("range-{bad}.zso")).to_str().unwrap(),
            "--block-size",
            bad,
            "--force",
        ]);
        assert!(
            !out.status.success(),
            "`--block-size {bad}` must be rejected"
        );
    }

    // accepted multiples of 2048 in range (and roundtrip)
    for good in ["2048", "4096", "131072"] {
        let zso = dir.join(format!("good-{good}.zso"));
        let iso = dir.join(format!("good-{good}.iso"));
        let out = run(&[
            input.to_str().unwrap(),
            zso.to_str().unwrap(),
            "--block-size",
            good,
            "--force",
            "--threads",
            "1",
        ]);
        assert!(out.status.success(), "`--block-size {good}` should work");
        let dec = run(&[
            zso.to_str().unwrap(),
            iso.to_str().unwrap(),
            "--threads",
            "1",
        ]);
        assert!(
            dec.status.success(),
            "`--block-size {good}` roundtrip failed"
        );
        assert_eq!(fs::read(&iso).unwrap(), vec![0u8; 8 * 1024 * 1024]);
    }

    fs::remove_dir_all(&dir).unwrap();
}
