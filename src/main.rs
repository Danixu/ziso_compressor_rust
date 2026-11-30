mod args;
mod config;
use config::{CompressConfig, DecompressConfig};

// Set while a unique sibling temp exists; a Ctrl+C handler removes it with
// `unlink` (async-signal-safe). Old pointers are intentionally leaked: the
// handler may still be using them when the path is replaced.
#[cfg(unix)]
static TEMP_TO_CLEANUP: std::sync::atomic::AtomicPtr<std::os::raw::c_char> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());
mod compressor;
mod decompressor;
mod progress;
mod types;
mod utils;

// LZ4HC levels >= 10 allocate a ~64 KiB work buffer per 2 KiB block. musl's
// malloc would mmap/munmap it every time; mimalloc keeps it on a reusable heap.
#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

use args::Args;
use clap::Parser;
use compressor::compressor;
use decompressor::decompressor;
use log::{debug, error, info, trace};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, Write};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};
use types::lz4_acceleration;

fn main() -> anyhow::Result<()> {
    let args = Args::parse();

    // `--quiet`: errors only, no info log and no progress on stdout.
    let log_filter = if args.quiet { "error" } else { "info" };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(log_filter))
        .format(|buf, record| {
            let current_thread = thread::current();
            let thread_name = current_thread.name().unwrap_or("Main");
            let style = buf.default_level_style(record.level());

            writeln!(
                buf,
                "[{}] [{:<10}] [{}{:<5}{:#}] {}",
                buf.timestamp_millis(),
                thread_name,
                style,
                record.level(),
                style,
                record.args()
            )
        })
        .init();

    info!("Starting the ZSO compressor/decompressor");

    install_ctrlc_temp_cleanup();
    run(args)
}

fn run(args: Args) -> anyhow::Result<()> {
    debug!("Getting the program arguments");

    // Reject `--threads 0` (clap already does for the CLI, but `run` can be
    // called with a hand-built `Args`): 0 workers would hang or produce
    // invalid output.
    if args.threads == 0 {
        return Err(anyhow::anyhow!("The number of threads must be at least 1"));
    }

    // Validate and open input file. `input_filename` is a clone only to keep
    // `args` intact for `CompressConfig`/`DecompressConfig::from_args(&args)`.
    let input_filename = args.input.clone();
    debug!("Input file: {:?}", input_filename);

    let mut input_file = open_input_file(&input_filename)?;

    // Determine if file is compressed. Auto-detect by `ZISO` magic, but
    // `--compress` / `--decompress` force it (an ISO starting with "ZISO" would
    // otherwise be misdetected as a ZSO). `is_compressed_file` still rejects
    // empty input and rewinds; a forced `--decompress` still requires a valid
    // ZSO (checked by `decompressor`).
    let auto_compressed = is_compressed_file(&mut input_file)?;

    // `--check`: validate a ZSO without extracting. Run `decompressor` into a
    // throwaway temp file on the same filesystem, then remove it. No real
    // output is produced; success means the ZSO parsed + all blocks decoded.
    if args.check {
        info!("Operation: check");
        info!("Source: {:?}", input_filename);
        info!("Number of threads: {}", args.threads);
        info!("Queue size: {}", args.queue_size);
        info!("Quiet: {}", args.quiet);
        if !auto_compressed {
            return Err(anyhow::anyhow!("--check requires a ZSO (`.zso`) input"));
        }
        let tmp = temp_sibling_path(&input_filename, "tmp");
        ensure_distinct_files(&input_filename, &tmp)?;
        // Unique name + `create_new` + `O_NOFOLLOW`: a hardlink/symlink planted
        // at an old predictable path is never opened, and a race at the new
        // path cannot truncate it.
        let tmp_file = create_temp_file(&tmp)?;
        set_temp_cleanup(Some(tmp.clone()));
        // Reuse `decompressor` (validates header + index + every block).
        let res = decompressor(DecompressConfig::from_args(&args), input_file, tmp_file);
        set_temp_cleanup(None);
        let _ = std::fs::remove_file(&tmp);
        if res.is_ok() {
            info!("ZSO verified successfully!");
        }
        return res;
    }

    let compressed = if args.decompress {
        true
    } else if args.compress {
        false
    } else {
        auto_compressed
    };
    debug!("Compressed?: {}", compressed);

    // Generate output filename if not provided
    let output_filename = args
        .output
        .clone()
        .unwrap_or_else(|| input_filename.with_extension(if compressed { "iso" } else { "zso" }));
    debug!("Output file: {:?}", output_filename);

    // Never overwrite the input itself. With `--force` the real output is
    // replaced only by the final rename, so the source is read before it can
    // be touched.
    ensure_distinct_files(&input_filename, &output_filename)?;

    // Validate output file
    validate_output_file(&output_filename, args.force)?;

    // Print operation info
    let displayed_block_size = if compressed {
        peek_zso_block_size(&mut input_file)?
    } else {
        args.block_size
    };
    print_operation_info(
        &args,
        &input_filename,
        &output_filename,
        compressed,
        displayed_block_size,
    );

    // Validate compression options before creating any temporary output.
    let compress_config = CompressConfig::from_args(&args)?;

    // Atomic output: write to a unique sibling temp (same filesystem as
    // `output`, never `/tmp`), then `sync_all` + `rename`. The real output is
    // never truncated; on any failure the temp is removed. Nothing crosses
    // filesystems.
    let temp_filename = temp_sibling_path(&output_filename, "tmp");
    ensure_distinct_files(&input_filename, &temp_filename)?;

    // Create (never truncate) our sibling temp. Only paths we successfully
    // created are registered for SIGINT cleanup, so a pre-existing blocker is
    // left untouched.
    let output_file = create_temp_file(&temp_filename)?;
    set_temp_cleanup(Some(temp_filename.clone()));

    // Execute compression or decompression, then verify BEFORE publishing.
    // Everything runs in a closure so a failed verify or rename also clears
    // the SIGINT path and removes the temp on every error path.
    let work_result = if compressed {
        decompressor(DecompressConfig::from_args(&args), input_file, output_file)
    } else {
        compressor(compress_config, input_file, output_file)
    };
    let result = (|| -> anyhow::Result<()> {
        work_result?;
        if args.verify {
            verify_roundtrip(&args, compressed, &input_filename, &temp_filename)?;
        }
        sync_and_rename(&temp_filename, &output_filename)
    })();
    set_temp_cleanup(None);
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_filename);
    } else {
        info!(
            "File {} successfully!",
            if compressed {
                "decompressed"
            } else {
                "compressed"
            }
        );
    }
    result
}

/// `--verify`: check the produced temp result before it is published.
///
/// * Compression: decompress the produced `.zso` and byte-compare with the input.
/// * Decompression: re-compress the produced `.iso`, decompress it again and
///   byte-compare with the produced `.iso` (the ZSO format has no checksum, so
///   this is the only way to verify content).
///
/// All scratch files are siblings of `produced` and are removed on every path.
fn verify_roundtrip(
    args: &Args,
    compressed: bool,
    input_filename: &Path,
    produced: &Path,
) -> anyhow::Result<()> {
    let restored = temp_sibling_path(produced, "verify-restored");
    let recompressed = temp_sibling_path(produced, "verify-recompressed");

    for scratch in [&restored, &recompressed] {
        ensure_distinct_files(input_filename, scratch)?;
        ensure_distinct_files(produced, scratch)?;
    }

    // Only remove scratch paths we actually created; a pre-existing blocker
    // must never be truncated or deleted.
    let mut created: Vec<PathBuf> = Vec::new();
    let result = (|| -> anyhow::Result<()> {
        if !compressed {
            let zso = File::open(produced)
                .map_err(|e| anyhow::Error::msg(format!("Cannot open {:?}: {}", produced, e)))?;
            let restored_file = create_temp_file(&restored)?;
            created.push(restored.clone());
            decompressor(DecompressConfig::from_args(args), zso, restored_file)?;
            compare_files(input_filename, &restored)
        } else {
            let iso = File::open(produced)
                .map_err(|e| anyhow::Error::msg(format!("Cannot open {:?}: {}", produced, e)))?;
            let recompressed_file = create_temp_file(&recompressed)?;
            created.push(recompressed.clone());
            compressor(CompressConfig::from_args(args)?, iso, recompressed_file)?;

            let zso = File::open(&recompressed).map_err(|e| {
                anyhow::Error::msg(format!("Cannot open {:?}: {}", recompressed, e))
            })?;
            let restored_file = create_temp_file(&restored)?;
            created.push(restored.clone());
            decompressor(DecompressConfig::from_args(args), zso, restored_file)?;
            compare_files(produced, &restored)
        }
    })();

    for scratch in created {
        let _ = std::fs::remove_file(scratch);
    }
    result
}

/// Byte-compare two files in chunks; also checks sizes. No huge allocations.
fn compare_files(a: &Path, b: &Path) -> anyhow::Result<()> {
    use std::io::Read;

    let mut fa =
        File::open(a).map_err(|e| anyhow::Error::msg(format!("Cannot open {:?}: {}", a, e)))?;
    let mut fb =
        File::open(b).map_err(|e| anyhow::Error::msg(format!("Cannot open {:?}: {}", b, e)))?;

    if fa.metadata().ok().map(|m| m.len()) != fb.metadata().ok().map(|m| m.len()) {
        return Err(anyhow::anyhow!(
            "verify failed: size mismatch {:?} vs {:?}",
            a,
            b
        ));
    }

    let mut ba = [0u8; 64 * 1024];
    let mut bb = [0u8; 64 * 1024];
    loop {
        let na = fa
            .read(&mut ba)
            .map_err(|e| anyhow::Error::msg(format!("read {:?}: {}", a, e)))?;
        let nb = fb
            .read(&mut bb)
            .map_err(|e| anyhow::Error::msg(format!("read {:?}: {}", b, e)))?;
        if na != nb || ba[..na] != bb[..nb] {
            return Err(anyhow::anyhow!(
                "verify failed: content mismatch {:?} vs {:?}",
                a,
                b
            ));
        }
        if na == 0 {
            return Ok(());
        }
    }
}

/// Worker threads block SIGINT so the handler always runs on the main thread,
/// which is the only thread that swaps (and frees) the path pointer.
#[cfg(unix)]
pub(crate) fn block_sigint_in_thread() {
    unsafe {
        let mut mask: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut mask);
        libc::sigaddset(&mut mask, libc::SIGINT);
        libc::pthread_sigmask(libc::SIG_BLOCK, &mask, std::ptr::null_mut());
    }
}

#[cfg(not(unix))]
pub(crate) fn block_sigint_in_thread() {}

/// Publishes the path the SIGINT handler must unlink. SIGINT is blocked on the
/// main thread while the pointer is swapped, and every other thread blocks it
/// permanently, so the handler can never read a freed `CString`.
#[cfg(unix)]
fn set_temp_cleanup(path: Option<PathBuf>) {
    let ptr = match path {
        Some(p) => std::ffi::CString::new(p.as_os_str().as_bytes())
            .map(std::ffi::CString::into_raw)
            .unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    };

    unsafe {
        let mut mask: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut mask);
        libc::sigaddset(&mut mask, libc::SIGINT);
        // If blocking fails, keep the old pointer leaked instead of risking a
        // use-after-free in a handler that may already be running.
        let blocked = libc::pthread_sigmask(libc::SIG_BLOCK, &mask, std::ptr::null_mut()) == 0;
        let old = TEMP_TO_CLEANUP.swap(ptr, Ordering::SeqCst);
        if blocked {
            libc::pthread_sigmask(libc::SIG_UNBLOCK, &mask, std::ptr::null_mut());
            if !old.is_null() {
                drop(std::ffi::CString::from_raw(old));
            }
        }
    }
}

#[cfg(not(unix))]
fn set_temp_cleanup(_path: Option<PathBuf>) {}

/// On Ctrl+C (SIGINT): remove the atomic temp file and exit. Uses `sigaction`
/// for deterministic handler semantics instead of legacy `signal()`.
#[cfg(unix)]
fn install_ctrlc_temp_cleanup() {
    unsafe extern "C" fn handle_sigint(_sig: libc::c_int) {
        // Only async-signal-safe calls here: `unlink`, `write`, `_exit`.
        // No mutex, allocation or `std::fs` in a signal context.
        let temp = TEMP_TO_CLEANUP.load(Ordering::SeqCst);
        if !temp.is_null() {
            unsafe { libc::unlink(temp) };
        }
        let msg = b"\nziso: interrupted (SIGINT)\n";
        unsafe {
            libc::write(
                libc::STDERR_FILENO,
                msg.as_ptr() as *const libc::c_void,
                msg.len(),
            );
            // 130 = 128 + SIGINT(2)
            libc::_exit(130);
        }
    }

    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handle_sigint as *const () as usize;
        libc::sigemptyset(&mut action.sa_mask);
        action.sa_flags = libc::SA_RESTART;
        if libc::sigaction(libc::SIGINT, &action, std::ptr::null_mut()) != 0 {
            error!("Could not install the SIGINT cleanup handler");
        }
    }
}

#[cfg(not(unix))]
fn install_ctrlc_temp_cleanup() {}

fn open_input_file(filename: &PathBuf) -> anyhow::Result<File> {
    if !filename.exists() || !filename.is_file() {
        return Err(anyhow::anyhow!(
            "The input file {:?} doesn't exist or is not valid",
            filename
        ));
    }

    debug!("Opening the input file as File");
    File::open(filename)
        .map_err(|e| anyhow::Error::msg(format!("Cannot open input file {:?}: {}", filename, e)))
}

fn is_compressed_file(file: &mut File) -> anyhow::Result<bool> {
    debug!("Checking if the input file is an already compressed ZSO");

    // Reject empty (0-byte) input with a clear error instead of a cryptic
    // `read_exact` EOF; never produce a 0-byte ZSO.
    let input_len = file
        .metadata()
        .map_err(|e| anyhow::Error::msg(format!("Cannot read input file metadata: {}", e)))?
        .len();
    if input_len == 0 {
        return Err(anyhow::anyhow!(
            "The input file is empty (0 bytes); nothing to compress or decompress."
        ));
    }

    let mut input_header: [u8; 4] = [0; 4];
    match file.read_exact(&mut input_header) {
        Ok(()) => {}
        // 1-3 byte files cannot be a ZSO; treat them as a raw ISO instead of
        // failing with an opaque `read_exact` EOF error.
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {}
        Err(e) => {
            return Err(anyhow::Error::msg(format!(
                "Cannot read the input file header: {}",
                e
            )));
        }
    }

    trace!("Input file header: {:?}", input_header);

    let compressed = &input_header == b"ZISO";

    // Rewind file to start
    trace!("Rewind the file to the start point");
    file.seek(std::io::SeekFrom::Start(0))
        .map_err(|e| anyhow::Error::msg(format!("Cannot rewind the input file: {}", e)))?;

    Ok(compressed)
}

fn validate_output_file(filename: &PathBuf, force: bool) -> anyhow::Result<()> {
    debug!("Checking if the output file exists");

    if filename.exists() && filename.is_file() && !force {
        return Err(anyhow::anyhow!(
            "The output file {:?} exists and no force flag was provided",
            filename
        ));
    }

    Ok(())
}

/// Rejects `input == output`. Output is opened with `truncate`, so without this
/// check the source would be wiped before it is read.
fn ensure_distinct_files(input: &Path, output: &Path) -> anyhow::Result<()> {
    if paths_refer_to_same_file(input, output) {
        return Err(anyhow::anyhow!(
            "Input and output refer to the same file ({:?}); refusing to overwrite the input.",
            input
        ));
    }

    Ok(())
}

fn paths_refer_to_same_file(a: &Path, b: &Path) -> bool {
    canonical_or_raw(a) == canonical_or_raw(b)
}

/// Canonicalizes an existing path; falls back to the literal path when it does
/// not exist yet (e.g. an output file that hasn't been created).
fn canonical_or_raw(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Creates a fresh temp/scratch file. It never truncates an existing path:
/// `symlink_metadata` rejects symlinks/directories, `create_new` fails if
/// anything is already there, and on Unix `O_NOFOLLOW` closes the race between
/// validation and open. Only the caller that succeeded here removes the path.
fn create_temp_file(filename: &Path) -> anyhow::Result<File> {
    debug!("Creating a new temporary file at {:?}", filename);

    if let Ok(meta) = std::fs::symlink_metadata(filename) {
        if !meta.file_type().is_file() {
            return Err(anyhow::anyhow!(
                "Temp path {:?} is not a regular file",
                filename
            ));
        }
        return Err(anyhow::anyhow!("Temp path {:?} already exists", filename));
    }

    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options
        .open(filename)
        .map_err(|e| anyhow::Error::msg(format!("Cannot create temp file {:?}: {}", filename, e)))
}

/// Unique sibling temp: `<base>.<label>.<pid>.<nanos>.<counter>`. Being next
/// to `base` keeps `rename` on the same filesystem (no `/tmp`, no `EXDEV`);
/// the suffix stops collisions and planted predictable paths from being used.
fn temp_sibling_path(base: &Path, label: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);

    let mut os = base.as_os_str().to_os_string();
    os.push(format!(
        ".{}.{}.{}.{}",
        label,
        std::process::id(),
        nanos,
        seq
    ));
    PathBuf::from(os)
}

/// `sync_all` the temp file, then atomically `rename` it over `output`.
/// `compressor`/`decompressor` already flushed; nothing crosses filesystems.
fn sync_and_rename(temp: &Path, output: &Path) -> anyhow::Result<()> {
    let file = File::open(temp)
        .map_err(|e| anyhow::Error::msg(format!("Cannot reopen temp output {:?}: {}", temp, e)))?;
    file.sync_all()
        .map_err(|e| anyhow::Error::msg(format!("Cannot sync temp output {:?}: {}", temp, e)))?;
    drop(file);

    std::fs::rename(temp, output).map_err(|e| {
        anyhow::Error::msg(format!("Cannot rename {:?} -> {:?}: {}", temp, output, e))
    })?;

    Ok(())
}

/// Reads the `block_size` field (offset 16) from a ZSO header without consuming
/// the stream, so it can be reported accurately. The stream is rewound.
fn peek_zso_block_size(file: &mut File) -> anyhow::Result<u32> {
    let mut buf = [0u8; 4];
    file.seek(std::io::SeekFrom::Start(16))
        .map_err(|e| anyhow::Error::msg(format!("Cannot seek to read block size: {e}")))?;
    file.read_exact(&mut buf)
        .map_err(|e| anyhow::Error::msg(format!("Cannot read block size: {e}")))?;
    file.seek(std::io::SeekFrom::Start(0))
        .map_err(|e| anyhow::Error::msg(format!("Cannot rewind the input file: {e}")))?;
    Ok(u32::from_le_bytes(buf))
}

fn print_operation_info(
    args: &Args,
    input: &PathBuf,
    output: &PathBuf,
    compressed: bool,
    block_size: u32,
) {
    info!(
        "Operation: {}",
        if compressed {
            "decompression"
        } else {
            "compression"
        }
    );
    info!(
        "Forced mode: {}",
        match (args.compress, args.decompress) {
            (true, false) => "compression",
            (false, true) => "decompression",
            _ => "automatic",
        }
    );
    info!("Source: {:?}", input);
    info!("Destination: {:?}", output);
    info!("Force overwrite: {}", args.force);
    info!("Block size: {} bytes", block_size);
    info!("Number of threads: {}", args.threads);
    info!("Queue size: {}", args.queue_size);
    info!("Verify: {}", args.verify);
    info!("Quiet: {}", args.quiet);
    info!("HDL fix: {}", args.hdl_fix);

    if !compressed {
        if let Some(bytes) = args.min_savings_bytes {
            info!("Minimum compression savings: {} bytes", bytes);
        } else if let Some(percent) = args.min_savings_percent {
            info!("Minimum compression savings: {}%", percent);
        } else {
            info!("Minimum compression savings: 1 byte");
        }

        info!("Compression level: {}", args.level);
        if args.disable_hc {
            info!("LZ4 HC compression: Disabled");
            info!("LZ4 acceleration: {}", lz4_acceleration(args.level));
        } else {
            info!("LZ4 HC compression: Enabled");
            info!("LZ4 compression: {}", args.level);
        }
    }
}

#[cfg(all(test, unix))]
mod temp_file_tests {
    use super::create_temp_file;
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "ziso-temp-unit-{}-{}-{}",
            name,
            std::process::id(),
            nanos
        ))
    }

    #[test]
    fn create_temp_file_never_reuses_a_path() {
        let dir = unique_dir("guards");
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("target");
        fs::write(&target, b"KEEP").unwrap();

        let link = dir.join("link");
        symlink(&target, &link).unwrap();
        assert!(create_temp_file(&link).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"KEEP");
        assert_eq!(fs::read_link(&link).unwrap(), target);

        let hard = dir.join("hard");
        fs::hard_link(&target, &hard).unwrap();
        assert!(create_temp_file(&hard).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"KEEP");

        let subdir = dir.join("subdir");
        fs::create_dir(&subdir).unwrap();
        assert!(create_temp_file(&subdir).is_err());
        assert!(subdir.is_dir());

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn create_temp_file_sets_0600() {
        let dir = unique_dir("mode");
        fs::create_dir_all(&dir).unwrap();
        let temp = dir.join("fresh");
        let mut file = create_temp_file(&temp).unwrap();
        file.write_all(b"data").unwrap();
        drop(file);
        let mode = fs::metadata(&temp).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        fs::remove_dir_all(&dir).unwrap();
    }
}
