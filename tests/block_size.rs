use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(ziso()).args(args).output().unwrap()
}

/// P1 "Validar `--block-size`": range 2048..=131072 AND power of two.
#[test]
fn block_size_must_be_power_of_two_in_range() {
    let dir = TempDir::with_prefix("ziso-test-").unwrap();
    let input = dir.path().join("in.iso");
    fs::write(&input, vec![0u8; 8 * 1024 * 1024]).unwrap();

    // rejected: not a power of two (6144 and 12288 are multiples of 2048 but
    // PCSX2 rejects them)
    for bad in ["2050", "3000", "2047", "2049", "6144", "12288", "131070"] {
        let out = run(&[
            input.to_str().unwrap(),
            dir.path().join(format!("bad-{bad}.zso")).to_str().unwrap(),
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
            dir.path()
                .join(format!("range-{bad}.zso"))
                .to_str()
                .unwrap(),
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
        let zso = dir.path().join(format!("good-{good}.zso"));
        let iso = dir.path().join(format!("good-{good}.iso"));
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
        let header = fs::read(&zso).unwrap();
        assert_eq!(
            u32::from_le_bytes(header[16..20].try_into().unwrap()),
            good.parse::<u32>().unwrap(),
            "`--block-size {good}` was not recorded in the ZSO header"
        );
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
}
