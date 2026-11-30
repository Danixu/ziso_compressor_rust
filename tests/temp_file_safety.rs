//! Regresiones P0: los temporales son únicos y nunca truncan ni siguen un
//! fichero preexistente (hardlink/symlink) colocado en un nombre predecible.

#[cfg(unix)]
mod unix {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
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
        std::env::temp_dir().join(format!(
            "ziso-temp-{}-{}-{}",
            name,
            std::process::id(),
            nanos
        ))
    }

    fn assert_no_temp(dir: &Path, prefix: &str) {
        let leftovers: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(prefix))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
    }

    /// Minimal valid ZSO: one stored (uncompressed) 2048-byte block.
    fn valid_zso() -> Vec<u8> {
        const BS: usize = 2048;
        const FLAG: u32 = 0x8000_0000;
        let index_end = 24 + 2 * 4;
        let mut v = vec![0u8; index_end + BS];
        v[0..4].copy_from_slice(b"ZISO");
        v[4..8].copy_from_slice(&24u32.to_le_bytes());
        v[8..16].copy_from_slice(&(BS as u64).to_le_bytes());
        v[16..20].copy_from_slice(&(BS as u32).to_le_bytes());
        v[20] = 1;
        v[21] = 0;
        v[24..28].copy_from_slice(&((index_end as u32) | FLAG).to_le_bytes());
        v[28..32].copy_from_slice(&((index_end + BS) as u32).to_le_bytes());
        v
    }

    #[test]
    fn check_ignores_hardlinked_predictable_temp() {
        let dir = unique_dir("check-hardlink");
        fs::create_dir_all(&dir).unwrap();

        let input = dir.join("in.zso");
        let bytes = valid_zso();
        fs::write(&input, &bytes).unwrap();

        // `--check` used to truncate this hardlink, leaving the input at 0 bytes.
        let planted = dir.join("in.zso.tmp");
        fs::hard_link(&input, &planted).unwrap();

        let out = Command::new(ziso())
            .args([input.to_str().unwrap(), "--check", "--quiet"])
            .output()
            .unwrap();
        assert!(out.status.success(), "valid ZSO should pass --check");
        assert_eq!(fs::read(&input).unwrap(), bytes, "input was truncated");
        assert!(planted.exists(), "the planted hardlink must be untouched");
        assert_no_temp(&dir, "in.zso.tmp.");

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn symlinked_predictable_output_temp_is_not_followed() {
        let dir = unique_dir("output-symlink");
        fs::create_dir_all(&dir).unwrap();

        let input = dir.join("in.iso");
        fs::write(&input, vec![0x5a; 8192]).unwrap();
        let victim = dir.join("victim.txt");
        fs::write(&victim, b"IMPORTANT").unwrap();

        let output = dir.join("out.zso");
        let planted = dir.join("out.zso.tmp");
        symlink(&victim, &planted).unwrap();

        let out = Command::new(ziso())
            .args([
                input.to_str().unwrap(),
                output.to_str().unwrap(),
                "--force",
                "--quiet",
                "--threads",
                "1",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "compression should use a unique temp");
        assert_eq!(
            fs::read(&victim).unwrap(),
            b"IMPORTANT",
            "victim was clobbered"
        );
        assert_eq!(
            fs::read_link(&planted).unwrap(),
            victim,
            "symlink was removed"
        );
        assert!(output.exists(), "real output was not published");
        assert_no_temp(&dir, "out.zso.tmp.");

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn symlinked_real_output_is_replaced_not_followed() {
        let dir = unique_dir("real-output-symlink");
        fs::create_dir_all(&dir).unwrap();

        let input = dir.join("in.iso");
        fs::write(&input, vec![0x33; 4096]).unwrap();
        let victim = dir.join("victim.txt");
        fs::write(&victim, b"IMPORTANT").unwrap();

        let output = dir.join("out.zso");
        symlink(&victim, &output).unwrap();

        let out = Command::new(ziso())
            .args([
                input.to_str().unwrap(),
                output.to_str().unwrap(),
                "--force",
                "--quiet",
                "--threads",
                "1",
            ])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(
            fs::read(&victim).unwrap(),
            b"IMPORTANT",
            "victim was clobbered"
        );
        assert!(output.is_file(), "rename should replace the symlink itself");
        assert_eq!(&fs::read(&output).unwrap()[..4], b"ZISO");
        assert_no_temp(&dir, "out.zso.tmp.");

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn verify_leaves_no_scratch_files() {
        let dir = unique_dir("verify-clean");
        fs::create_dir_all(&dir).unwrap();
        let input = dir.join("in.iso");
        fs::write(&input, vec![0x77; 16 * 1024]).unwrap();
        let output = dir.join("out.zso");

        let out = Command::new(ziso())
            .args([
                input.to_str().unwrap(),
                output.to_str().unwrap(),
                "--verify",
                "--quiet",
                "--threads",
                "1",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "verify should succeed: {out:?}");
        assert!(output.exists());
        assert_no_temp(&dir, "out.zso.tmp.");

        fs::remove_dir_all(&dir).unwrap();
    }
}
