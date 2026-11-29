mod args;
mod config;
use config::{CompressConfig, DecompressConfig};

// Set while a `<output>.tmp` exists; a Ctrl+C handler removes it with
// `unlink` (async-signal-safe). Old pointers are intentionally leaked: the
// handler may still be using them when the path is replaced.
static TEMP_TO_CLEANUP: std::sync::atomic::AtomicPtr<std::os::raw::c_char> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());
mod compressor;
mod decompressor;
mod progress;
mod types;
mod utils;

use args::Args;
use clap::Parser;
use compressor::compressor;
use decompressor::decompressor;
use log::{debug, info, trace};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, Write};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::thread;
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
        if !auto_compressed {
            return Err(anyhow::anyhow!("--check requires a ZSO (`.zso`) input"));
        }
        let tmp = temp_sibling_path(&input_filename);
        ensure_distinct_files(&input_filename, &tmp)?;
        validate_output_file(&tmp, true)?;
        set_temp_cleanup(Some(tmp.clone()));
        // Reuse `decompressor` (validates header + index + every block).
        let res = match open_output_file(&tmp) {
            Ok(tmp_file) => decompressor(DecompressConfig::from_args(&args), input_file, tmp_file),
            Err(e) => Err(e),
        };
        set_temp_cleanup(None);
        let _ = std::fs::remove_file(&tmp);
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

    // Never overwrite the input itself. `open_output_file` truncates, and a
    // `--force` would otherwise destroy the source before it is fully read.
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

    // Atomic output: write to `<output>.tmp` (a sibling, so it's the SAME
    // filesystem as `output`, not `/tmp`), then `sync_all` + `rename`. The real
    // output is never truncated, and a failed run never leaves a partial file;
    // `.tmp` is removed on error. Nothing is moved across drives.
    let temp_filename = temp_sibling_path(&output_filename);
    ensure_distinct_files(&input_filename, &temp_filename)?;

    // Remember the temp so Ctrl+C (SIGINT) can remove it.
    set_temp_cleanup(Some(temp_filename.clone()));

    // Open a temp output file, not the real one
    let output_file = match open_output_file(&temp_filename) {
        Ok(f) => f,
        Err(e) => {
            set_temp_cleanup(None);
            let _ = std::fs::remove_file(&temp_filename);
            return Err(e);
        }
    };

    // Execute compression or decompression
    let result = if compressed {
        decompressor(DecompressConfig::from_args(&args), input_file, output_file)
    } else {
        compressor(CompressConfig::from_args(&args), input_file, output_file)
    };

    match result {
        Ok(()) => {
            // Verify BEFORE publishing: a failed verification must not leave a
            // corrupt result at the real output path.
            if args.verify {
                verify_roundtrip(&args, compressed, &input_filename, &temp_filename)?;
            }
            set_temp_cleanup(None);
            sync_and_rename(&temp_filename, &output_filename)?;
            Ok(())
        }
        Err(e) => {
            set_temp_cleanup(None);
            let _ = std::fs::remove_file(&temp_filename);
            Err(e)
        }
    }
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
    let restored = verify_temp_path(produced, ".verify-restored.iso");
    let recompressed = verify_temp_path(produced, ".verify-recompressed.zso");

    for scratch in [&restored, &recompressed] {
        ensure_distinct_files(input_filename, scratch)?;
        ensure_distinct_files(produced, scratch)?;
        validate_output_file(&scratch.to_path_buf(), true)?;
    }

    let result = (|| -> anyhow::Result<()> {
        if !compressed {
            let zso = File::open(produced)
                .map_err(|e| anyhow::Error::msg(format!("Cannot open {:?}: {}", produced, e)))?;
            let restored_file = open_output_file(&restored)?;
            decompressor(DecompressConfig::from_args(args), zso, restored_file)?;
            compare_files(input_filename, &restored)
        } else {
            let iso = File::open(produced)
                .map_err(|e| anyhow::Error::msg(format!("Cannot open {:?}: {}", produced, e)))?;
            let recompressed_file = open_output_file(&recompressed)?;
            compressor(CompressConfig::from_args(args), iso, recompressed_file)?;

            let zso = File::open(&recompressed).map_err(|e| {
                anyhow::Error::msg(format!("Cannot open {:?}: {}", recompressed, e))
            })?;
            let restored_file = open_output_file(&restored)?;
            decompressor(DecompressConfig::from_args(args), zso, restored_file)?;
            compare_files(produced, &restored)
        }
    })();

    let _ = std::fs::remove_file(&restored);
    let _ = std::fs::remove_file(&recompressed);
    result
}

fn verify_temp_path(base: &Path, suffix: &str) -> PathBuf {
    let mut os = base.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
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

fn set_temp_cleanup(path: Option<PathBuf>) {
    let ptr = match path {
        Some(p) => std::ffi::CString::new(p.as_os_str().as_bytes())
            .map(std::ffi::CString::into_raw)
            .unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    };
    TEMP_TO_CLEANUP.store(ptr, Ordering::SeqCst);
}

/// On Ctrl+C (SIGINT): remove the atomic temp file and exit. Uses `libc`.
fn install_ctrlc_temp_cleanup() {
    #[cfg(unix)]
    {
        unsafe extern "C" fn handle_sigint(_sig: i32) {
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

        // `unsafe`: registering a signal handler. `handle_sigint` runs in a
        // signal context and only calls async-light cleanup.
        unsafe { libc::signal(libc::SIGINT, handle_sigint as *const () as usize) };
    }
}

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

    trace!("Input file header: {:?}", &input_header);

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

fn open_output_file(filename: &PathBuf) -> anyhow::Result<File> {
    debug!("Opening the output file as File in write mode and truncate");

    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(filename)
        .map_err(|e| anyhow::Error::msg(format!("Cannot open output file {:?}: {}", filename, e)))
}

/// `<output>.tmp`, a sibling of `output`, so `rename` stays on the same
/// filesystem / drive (no `/tmp`, no `EXDEV`).
fn temp_sibling_path(output: &Path) -> PathBuf {
    let mut os = output.to_path_buf().into_os_string();
    os.push(".tmp");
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
    info!("Source: {:?}", input);
    info!("Destination: {:?}", output);
    info!("Force overwrite: {}", args.force);
    info!("Block size: {} bytes", block_size);
    info!("Number of threads: {}", args.threads);
    info!("HDL fix: {}", args.hdl_fix);

    if !compressed {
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
