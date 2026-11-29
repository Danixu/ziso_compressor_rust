# ZISO Compressor

ZISO is a Rust-based multithreaded CSO/ZSO converter designed for fast compression and decompression of disc images. It supports LZ4 compression, optional HDL fix alignment, configurable block size, and multithreaded processing for efficient performance.

## Features

- Compress and decompress ISO/ZSO files
- Multithreaded processing with automatic CPU core detection
- LZ4 compression with optional HC mode
- Configurable block size
- HDL fix support for applications like `hdl_dump`
- Release workflow for multiplatform builds

## Download

Download the latest binaries for your platform from the [GitHub releases page](https://github.com/Danixu/ziso_compressor/releases/latest):

- **Linux x86_64 (MUSL)** - `ziso-linux-x64-musl.zip`
- **Linux x86_64 (glibc)** - `ziso-linux-x64-glibc.zip`
- **Windows x64** - `ziso-windows-x64.zip`
- **macOS ARM64** - `ziso-macos-arm64.zip`
- **macOS x64** - `ziso-macos-x64.zip`

### ⚠️ Note on MUSL vs glibc builds

The MUSL build is statically linked and more portable. 

**P2 #8 re-test:** an earlier note claimed **12x slower builds**, but that referred to **`cargo build` time**, not execution. The problem being investigated here is **runtime** speed, and the **12x is not reproduced**. With `criterion` (`cargo bench`, `cargo bench --target x86_64-unknown-linux-musl`, same machine, `[[bench]] harness=false`): on an already-running benchmark, **glibc** `compress_8mib_nohc ~105.8 ms` vs **MUSL** `~104.1 ms`, `change ~ -1.6%`, `p = 0.00`, **performance improved**. Latest performance work (`with_capacity`, `--queue-size`, `QUEUE_TRANSFER_SIZE` `BufReader`/`BufWriter`, HashMap reorder, `SeqCst`, shared `Progress`, `u32_to_disk_u8(&[u32])`) may have closed the gap; **re-test `cargo bench` / `cargo bench --target x86_64-unknown-linux-musl` later**. 

The original **`cargo build`** note: MUSL ~80 s vs glibc ~9 s on an i7-1355U (manual); not re-measured; `criterion` measures **runtime**, not `cargo build`. Requires `musl` toolchain (`musl-gcc`/`zig cc`/`rustup target`). `lz4_flex`/`mimalloc` not required. 

If you use Linux with glibc (default), glibc is recommended; MUSL is about portability.

**Recommendation:**
- Use **glibc build** if available on your system (faster, recommended)
- Use **MUSL build** only if you need portability across different Linux distributions

## Comparison with previous implementation

This version improves my other existing tool written in C++ at [Danixu/ziso_compressor](https://github.com/Danixu/ziso_compressor) in areas such as:

- Multithreaded processing with better thread coordination
- Cleaner worker/reader/writer separation
- Improved error handling and cancellation
- More consistent padding and index handling for ZSO files
- Written in Rust for a better and safer resources usage.

## Benchmarks: Original C++ ZISO vs Rust ZISO

These benchmarks compare the original single-threaded C++ implementation with this multithreaded Rust version compiled with glibc. Testing was performed on a Slimbook Elemental 15 with an Intel i7-1355U processor and 32GB RAM running Kubuntu 26.04. Each benchmark was run 3 times and the best result is reported. The speedup column shows the performance improvement ratio of the Rust version over the C++ version.

### Compression

| PS2 Game Title | Original Size | Compressed Size | C++ ZISO Time | Rust ZISO Time | Speedup |
|----------------|---------------|-----------------|---------------|----------------|---------|
| 24 - The Game | 5.8GB | 5.2GB | 59.40s | 10.90s | 5.4x |
| Arcade Action - 30 Games | 358MB | 290MB | 4.50s | 0.81s | 5.6x |
| Arcade Classics Volume 1 | 188MB | 165MB | 2.41s | 0.50s | 4.8x |
| Armored Core - Last Raven | 3.8GB | 3.2GB | 37.65s | 6.61s | 5.7x |
| Armored Core - Nexus (Disc 1) | 4.3GB | 3.6GB | 41.96s | 8.66s | 4.8x |
| Silent Line - Armored Core | 1.8GB | 1.4GB | 25.42s | 4.19s | 6.1x |

### Decompression

| PS2 Game Title | Original Size | C++ ZISO Time | Rust ZISO Time | Speedup |
|----------------|---------------|---------------|----------------|---------|
| 24 - The Game | 5.8GB | 4.77s | 3.46s | 1.4x |
| Arcade Action - 30 Games | 358MB | 0.26s | 0.33s | 0.8x |
| Arcade Classics Volume 1 | 188MB | 0.14s | 0.18s | 0.8x |
| Armored Core - Last Raven | 3.8GB | 3.39s | 2.00s | 1.7x |
| Armored Core - Nexus (Disc 1) | 4.3GB | 3.88s | 2.31s | 1.7x |
| Silent Line - Armored Core | 1.8GB | 1.48s | 0.97s | 1.5x |

In this case the bottleneck is the NVME disk, so with small files the threads overhead is bigger than the performance improvement.

## Usage

```bash
ziso [OPTIONS] <INPUT> [OUTPUT]
```

### Arguments

- `<INPUT>`: Input file path. Example: `game.iso`
- `[OUTPUT]`: Optional output path. If omitted, the tool generates a file name using the appropriate extension (`.zso` for compression, `.iso` for decompression)

### Options

- `-f, --force`
  - Overwrite the output file if it already exists.

- `-t, --threads <THREADS>`
  - Number of threads used for compression or decompression.
  - Default: number of available CPU cores.

- `-l, --level <LEVEL>`
  - LZ4 compression level (1-12).
  - Default: `12`.

- `--nohc`
  - Disable LZ4HC compression and use standard LZ4 acceleration.

- `--block-size <BLOCK_SIZE>`
  - Block size for the ZSO file.
  - Valid range: `2048` to `131072`.
  - Recommended: `2048` for HDL compatibility.

- `--hdl-fix`
  - Apply HDL fix alignment to avoid a bug in `hdl_dump`.

- `--queue-size <N>`
  - Number of in-flight messages per queue (default `32`, minimum `1`). Memory scales with `queue_size * 2 MiB`.

- `-q, --quiet`
  - Suppress info logs and the progress line; only errors are printed.

- `--check`
  - Validate a ZSO without extracting it (decompresses to a throwaway sibling file, then removes it).

- `--verify`
  - After (de)compressing, verify the result by an inverse roundtrip and byte comparison before publishing the output.

- `-h, --help`
  - Display command help.

- `-V, --version`
  - Display version information.

## Examples

Compress an ISO to ZSO using defaults:

```bash
ziso game.iso
```

Compress with a custom output name and force overwrite:

```bash
ziso game.iso game.zso --force
```

Compress with a lower LZ4 level and disable HC mode:

```bash
ziso game.iso game.zso --level 6 --nohc
```

Compress with HDL fix support:

```bash
ziso game.iso game.zso --hdl-fix
```

Decompress a ZSO file back to ISO:

```bash
ziso game.zso
```

## Build

Requires Rust toolchain installed.

```bash
cargo build --release
```

To build for a specific target:

```bash
cargo build --release --target x86_64-unknown-linux-musl
```

## Release Workflow

The repository includes a GitHub Actions workflow that triggers on new tags matching `v*`. It builds release binaries for:

- Linux x86_64 MUSL
- Linux x86_64 glibc
- Windows x64
- macOS ARM64
- macOS x64

The workflow packages each binary as a ZIP file and creates a GitHub release with the artifacts.

## License

Apache License 2.0

## Changelog

### 1.0.1

Bugfix release. No output format changes; previously-valid files are unaffected.

- **Fix silent output corruption in out-of-order reordering** (P0): a `Vec` ring indexed by `id % queue_size` could overwrite a still-needed block when several workers were in flight; now a `HashMap` keyed by real ID. `tests/reorder_corruption.rs`.
- **Fix ZSO index overflow on very large files** (P0): checked `u32::try_from(pos >> pos_shift)` instead of an unchecked `as u32` cast.
- **Fix 1–3 byte inputs** (P1): a short magic read is treated as a raw ISO instead of an opaque EOF error.
- **Fix `--quiet`** (P3): it was declared but ignored; it now sets an `error`-only log filter and suppresses the progress line. `tests/ux_options.rs`.
- **Fix `--verify`** (P3): no longer a no-op during decompression (re-compress + decompress + byte compare), and it now runs **before** the atomic rename so a failed verification cannot replace the real output. Scratch files are protected and removed.
- **Harden `--check`** (P3): its throwaway temp is checked for path collisions and registered for Ctrl+C cleanup.
- **Make the Ctrl+C handler async-signal-safe** (P1): only `unlink`, `write` and `_exit` are called from the signal context.
- **Replace the dangerous `/dev/full` writer test** (P0): it could rename over the device node as root; it now forces a failure with a directory at `<output>.tmp`.
- **Extend header-validation tests** (P1): stored size above `block_size + alignment`, and an index entry pointing past the file data.
- **Complete UX docs** (P3): `--quiet`, `--check`, `--verify` and `--queue-size` in Options; release asset names match `release.yml`.
- **Fix `--hdl-fix`**: pad at the end of the data instead of at `24 + index_size`, which overwrote block 0. Seek to `outfile_current_pos`, pad `(2048 - pos % 2048) % 2048`, propagate seek/write errors.
- **Fix reading files whose first block is stored uncompressed**: mask index bit 31. Added `INDEX_UNCOMPRESSED_FLAG` (`0x80000000`) and `INDEX_POSITION_MASK` (`0x7FFFFFFF`).
- **Fix files >2 GB**: alignment padding on stored blocks (including a raw last block) no longer leaks into the output; emit only `min(block_size, original_size - i*block_size)`. `decompress_partial` retries possible real compressed sizes for padded compressed blocks.
- **Fix `padding_calculator`**: align to `1 << pos_shift`, not `pos_shift`; invalid shift no longer panics.
- **Fix decompressor not seeking to compressed-data start** after the index, which misaligned every read when `pos_shift=3/4`.
- **Fix `input == output` destroying the input**: canonicalize input and output and reject when they refer to the same file, before truncating output (with or without `--force`).
- **Fix `--threads 0` hanging or producing invalid output**: `threads` must be `>= 1` (clap `value_parser`, plus a guard before any worker is started).
- **Fix panics when thread creation fails**: `thread::Builder::spawn(...).map_err(...)?` for worker/reader/writer/reporter threads; removed `is_err()` + `unwrap()`; `reporter_thread.join()` no longer `unwrap()`. (The reporter thread now uses `thread::Builder`, since `thread::spawn` panics if the OS cannot create a thread.)
- **Fix writer errors not being propagated**: activate `kill_switch` on failure to rewind/write the index, `HDL` seek/padding write, and `flush` (compressor + decompressor); the final `kill_switch` check returns `Err`; a failed header `write_all` is propagated (`let _` removed). `kill_switch` is checked before printing success.
- **Validate `--block-size` multiple of 2048** (P1): `parse_block_size` clap value parser, `2048..=131072` and `% 2048 == 0`. `tests/block_size.rs`. 
- **Force compress/decompress** (P1): `--compress` / `--decompress` (`conflicts_with`); an ISO starting with `ZISO` can be forced to compress; `is_compressed_file` is still called (reject empty + rewind) but its result is overridden; forced `--decompress` still requires a valid ZSO. `tests/force_compress_decompress.rs`. 
- **No truncating `u64 as usize`** (P1): `total_blocks` via `u64::div_ceil` + `usize::try_from`; `read_bytes_left` (u64) -> `usize::try_from(..).unwrap_or(usize::MAX)`; reserve-index `(total_blocks + 1) * 4` checked + `i64::try_from`. 
- **Fix `--nohc` with level 12** (P1): `lz4_acceleration(level)` (single source, `types.rs`) maps level 1-12 to `1..=LZ4_MAX_ACCELERATION`, `clamp(1, MAX)`; never 0 (LZ4 would use 1 anyway) and nothing wrong displayed; `compressor` + `print_operation_info`. 
- **`ToDo.md` in English** + comments/logs now all English and typo-free (P3); `Config` + `anyhow`. 
- **P3 cleanup**: `#[derive(Debug)]`, `InputChunk`/`OutputChunk`, `clippy -D warnings`, `Cargo.toml`, `ci.yml`, `rust-toolchain.toml`, `README ******`. 
- **`README.md` `******` fixed** (P3). 
- **`InputChunk`/`OutputChunk`** (P3): `MessageBlock` split. 
- **`Config`** (P3 #3): `CompressConfig`/`DecompressConfig`; `compressor`/`decompressor` take only what they need. 
- **`anyhow`** (P3 #2): `anyhow::Result`, `anyhow::Error`, `anyhow::anyhow!`, `anyhow::Error::msg`; no `Result<_,String>`/`Box<dyn Error>`. (`thiserror` not used.) 
- **P3 #1 `progress.rs`**: shared `Progress`. 
- **P2 #8 corrected**: runtime MUSL vs glibc, not `cargo build`; 12x not reproduced; `cargo bench --target`. MUSL **P2** note in MUSL section. 
- **`criterion` benchmarks** (P2 #8): `criterion` dev-dependency; `benches/compress_bench.rs` (`harness=false`); `cargo bench`. (`ziso` is binary-only; drives `CARGO_BIN_EXE_ziso`.) MUSL glibc-vs-musl not measured here; `lz4_flex`/`mimalloc` not evaluated. 
- **MPMC via `crossbeam-channel`** (P2 #1): `std::sync::mpsc` -> `crossbeam_channel`; `bounded`; `recv`/`recv_timeout`; **no `Mutex<Receiver>`**; `RecvTimeoutError`. 
- **Configurable queue memory** (P2 #2): `--queue-size` (`QUEUE_SIZE` default 32, `>=1`) for both crossbeam queues; memory ~ `queue_size * QUEUE_TRANSFER_SIZE`. 
- **Bigger `BufReader`/`BufWriter`** (P2): `with_capacity(QUEUE_TRANSFER_SIZE, ...)` (2 MiB) instead of 8 KiB. 
- **Out-of-order reordering** (P2 corrected): the `Vec<Option<Chunk>>` ring indexed by `id % queue_size` could overwrite a live block and silently corrupt output; replaced by a `HashMap` keyed by the real block ID. `tests/reorder_corruption.rs`. 
- **P2 #3b pool of buffers (benchmarked, rejected)**: a real recycle-channel prototype (input + output `Vec`s) was measured with `criterion`; no pool ships. 8 MiB: `106.67 ms` without vs `106.28 ms` with (~0.4%, noise). 64 MiB: `114.09 ms` without vs `116.27 ms` with (**~1.9% slower**, non-overlapping CIs). The channel round-trip costs more than the `mmap`/`munmap` it saves; `with_capacity` is kept. 
- **`with_capacity` on message buffers** (P2): `out_message.data` reserved. 
- **`u32_to_disk_u8(&[u32])` + `with_capacity`** (P2): take a slice, preallocate `len*4`. 
- **Consistent `kill_switch` ordering** (P1): `Ordering::SeqCst` for every `store`/`load` (was `store(Release)` + `load(Relaxed)`); no `Relaxed`/`Release`/`Acquire` remain. `kill_switch` is one-way; `SeqCst` removes the need to reason about ordering (cheap vs I/O). 
- **Reject empty (0-byte) input with a specific error** (P1): `is_compressed_file` checks `metadata().len()==0`, `compressor` rejects empty; no 0-byte ZSO, no `.tmp`; clear message instead of `read_exact` EOF. `tests/empty_input.rs`. 
- **Atomic output / no partial file on error** (P1): write `<output>.tmp` (sibling, same filesystem, not `/tmp`), `sync_all`, `rename`; real output is never truncated; `.tmp` removed on error; reject `input == temp`. Ctrl+C uses async-signal-safe `unlink`/`write`/`_exit`. `--verify` runs before the rename. `tests/atomic_output.rs`, `tests/ux_options.rs`.
- **Fuzzing without external crate** (P1): `tests/fuzz_decompressor.rs`; mutate/malformed input; assert no `panicked`, no `.tmp`. (`cargo-fuzz` isn't installed/vendored; `libfuzzer-sys`/`arbitrary` not cached.)
- **Ctrl+C cleanup of `<output>.tmp`** (P1): `libc::signal(SIGINT, handler)`, `AtomicPtr<CString>`, `libc::unlink`, `libc::_exit(130)` — only async-signal-safe calls in the handler. `libc = "0.2"`, `unsafe`, Unix.
- **Shared `Progress` reporter** (P1): extracted `src/progress.rs`; `Progress` (clonable, shared counters) + `ProgressGuard` (RAII, `spawn`, `stop(success)`, `Drop`); removes the duplicated reporter thread. `total_blocks.max(1)`, no `x/100` overflow, `original==0 -> 0`, `let _ =` on `write!/writeln!/flush`, `thread::Builder`+`io::Result`, `join` not `unwrap`; **no final "100%" on error / early return**. Unit tests in `src/progress.rs`. 
- **Fix possible deadlock on error paths** (P1): `drop(shared_rx_in)` after spawning workers so `tx_in.send` fails when workers die instead of `reader_thread.join()` hanging. 
- **Use ZSO header block size for the decompressor queue** (P1): `queue_max_blocks` uses `block_size` from the header, not CLI `--block-size`, with `.max(1)`; `print_operation_info` reports the real block size for decompression (`peek_zso_block_size`). 
- **Validate ZSO header** (P1): `header_size==24`, `version==1`, `block_size != 0`, `pos_shift <= 4`, `original_size` cannot cause `original_size + block_size - 1` overflow or a huge index allocation (`blocks_count` bounded by file size, checked arithmetic), index entries are monotonic, stored size `<= block_size + alignment`, `try_into` errors are not `unwrap()`. `blocks_count` uses `div_ceil`.
- Add regression tests (`tests/`, unit tests) and run `cargo fmt`/`clippy`.

### 1.0.0

- Initial release of `ziso`.
