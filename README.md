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

The MUSL build is statically linked and more portable. Re-tested on 2026-11-30 with the current 1.0.1 code on an i7-1355U (both targets built locally with `lto="thin"`, `codegen-units=1`, `strip=true`; the 256 MiB/12-thread and 4 GiB runs were pinned to the same P-cores with `taskset`). The unpatched MUSL figures are kept to show the regression that was found and fixed:

| Workload | glibc | MUSL (before) | MUSL + mimalloc |
|---|---:|---:|---:|
| `--nohc -l 1` (LZ4 fast path), 64 MiB / 4 threads | 108–113 ms | 107–111 ms | — |
| HC level 9, 64 MiB / 4 threads | 208–213 ms | 208–212 ms | — |
| HC level 12 (default), 64 MiB / 4 threads | 209–310 ms | 508–607 ms | — |
| HC level 12 (default), 256 MiB / 12 threads | 0.70 s | 4.50 s | 0.82 s |
| HC level 12 (default), 4 GiB / 12 threads | 8.33 s | 53.7 s | 7.65 s |
| Decompression, 64 MiB | 115 ms | 113 ms | — |

`cargo bench --bench compress_bench` (8 MiB, `--nohc`) gave glibc `106.20–107.36 ms` vs MUSL `104.17–104.42 ms` in two runs each: MUSL is ~2% faster there. That bench only covers the fast LZ4 path, so it does **not** predict HC level 12.

**Why level 12 regressed on MUSL, and how it is fixed.** The earlier explanation (only musl `memcpy` in the optimal parser) was incomplete. LZ4HC levels ≥ 10 call `LZ4HC_compress_optimal()`, which allocates a ~64 KiB work buffer with C `malloc()` **for every 2 KiB block**. glibc malloc reuses that memory; musl malloc issued a fresh `mmap`/`munmap` pair each time. For 64 MiB (32,768 blocks) `strace -f -c` showed **32,881 `mmap` and 32,876 `munmap` calls** versus glibc's 79 and 58, plus 425,927 vs 65,700 minor page faults and 377% vs 857% CPU utilisation. MUSL builds now enable `mimalloc` with its `override` feature so the C `malloc()` is replaced too: the same 64 MiB run drops to 19 `mmap` and 14 `munmap` calls, 6,558 minor faults, and 4 GiB level-12 compression now takes 7.65 s instead of 53.7 s. A plain Rust `#[global_allocator]` is not enough because the allocation happens inside liblz4's C code. At level ≤ 9 and under `--nohc` this path is not taken, so both builds were already equivalent. The old **12x** figure was **`cargo build` time**, not runtime.

Requires `musl` toolchain (`musl-gcc`/`zig cc`/`rustup target`). MUSL builds link `mimalloc` with `override`; glibc builds keep the system allocator.

**Recommendation:**
- The default HC level 12 is now equally fast in both builds; prefer **glibc** if you do not need a static binary, and **MUSL** for portability across distributions.
- `--nohc`, HC level ≤ 9 and decompression remain equivalent (MUSL is already ~2% faster on the fast LZ4 path).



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
  - Valid values: powers of two from `2048` to `131072`.
  - Recommended: `2048` for OPL/HDL compatibility.

- `--min-savings-bytes <N>`
  - Store a block as LZ4 only if it saves at least `N` bytes compared with storing it raw, including alignment padding; otherwise store it raw.
  - `N` must be smaller than `--block-size`. Default: `1`. Mutually exclusive with `--min-savings-percent`.
- `--min-savings-percent <PCT>`
  - Store a block as LZ4 only if it saves at least `PCT` percent of the block's original size; otherwise store it raw.
  - `PCT` must be at least `0` and less than `100`. Mutually exclusive with `--min-savings-bytes`.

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

### 1.0.3

- **Version:** bumped package version to `1.0.3`; no output format changes.
- **Progress:** live progress now includes elapsed time, and successful compression/decompression prints a final summary with elapsed time, processed-block count and compression ratio. `--quiet` still suppresses progress output.
- **Success log:** compression now says `File compressed successfully!` and decompression says `File decompressed successfully!`; the two messages are no longer reversed.
- **Compression threshold:** added mutually exclusive `--min-savings-bytes` (default `1`, must be `< --block-size`) and `--min-savings-percent` (must be `< 100`); a block is stored raw unless its actual padded LZ4 size saves at least the requested amount. Startup logging reports the selected threshold and unit.
- **Startup logging:** operation, forced/automatic mode, source/destination, force, block size, threads, queue size, verify, quiet and HDL settings are reported; compression also reports minimum savings, level and LZ4HC/acceleration; `--check` reports its effective operation and queue/thread settings.

### 1.0.2

Bugfix release. No output format changes; files using externally valid power-of-two block sizes are unaffected. Archives made with a non-power-of-two `--block-size` are now rejected (see below).

- **Format compatibility and large files:** fixed index bit-31/overflow handling (`pos_shift` now derives from a worst-case output-size bound and every entry is range-checked), `pos_shift` alignment and seeking, padding of stored/raw blocks (including >2 GB, short last blocks and `--hdl-fix`), and checked `u64` -> `usize` conversions. Compression uses one size snapshot, so files that grow or shrink during processing can no longer produce a mismatched archive. The index is serialized/read in 64 KiB chunks instead of duplicating the whole table in memory.
- **External ZSO compatibility:** `--block-size` and the ZSO reader now accept only powers of two in `2048..=131072`; multiples such as `6144` are rejected because PCSX2 rejects them. `README_ZSO.md` now matches the external CSO/ZSO spec and documents reader-specific limits.
- **Silent corruption fixed:** out-of-order writer reordering uses real block IDs; overlong LZ4 streams are rejected instead of silently truncated; ZSO `block_size` is range-validated before allocating decompression buffers.
- **CLI/UX:** working `--quiet`, `--verify` (before publish) and `--check`; forced `--compress`/`--decompress`; validated `--block-size` and `--nohc` at level 12; `--threads >= 1`; clear errors for empty/1-3 byte inputs and `input == output`; success is logged only after the output is published.
- **Atomic output and temp safety:** writes go to a unique sibling temp (`create_new`, Unix `O_NOFOLLOW`, mode `0600`) published with `sync_all` + `rename`; hardlinks/symlinks are never truncated or followed, and temps are removed on every failure path.
- **Robustness and internals:** ZSO header/index validation, writer and thread-spawn errors propagated, all worker threads joined on every exit path, no deadlock or finalization after failed writes, overflow-safe padding, LZ4 padding retries limited to real trailing zeroes, bounded MPMC queues (`--queue-size`), 2 MiB buffered I/O and message buffers reserved with their maximum padding, deterministic Ctrl+C cleanup via `sigaction`; unified `Config`, `Progress`, `anyhow` and typed chunks.
- **Tests and CI:** deterministic fuzzing now forces `--decompress` on raw and LZ4-compressed inputs with timeouts and output checks; benchmarks assert success and cover decompression; new regressions for corrupt blocks under `--check`, short final blocks, `--block-size` in the header and real out-of-order delivery; RAII temp dirs in every fixture. CI uses `--locked` and MSRV 1.100.1, runs the >2 GB test weekly, and gates tagged releases behind tests plus a binary smoke test.
- **Build toolchain:** Rust 1.100.1 (latest stable) is now the declared minimum and the CI MSRV job; dependencies are refreshed (`libc` 0.2.191, `clap` 4.6.10, `log` 0.4.35, `env_logger` 0.11.12 and transitive crates), use plain `x.y` requirements (Cargo's default caret semantics) so `cargo update` picks the newest compatible minor/patch release within the declared line, and CI actions are updated (`checkout` v7.0.1, `rust-cache` v2.9.3). MUSL builds now enable `mimalloc` with `override` so LZ4HC's per-block C allocation reuses memory instead of doing `mmap`/`munmap` on every 2 KiB block; 4 GiB level-12 compression drops from ~53.7 s to 7.65 s, on par with glibc, with no format or CLI changes.

### 1.0.1

- **Progress output:** compression and decompression now report progress percentage and compression ratio; the shared progress thread is stopped and joined on every exit.
- **Error reporting:** success is no longer printed when worker threads failed; failures return an error instead.
- **Release workflow:** updated GitHub Actions (`actions/checkout` v4→v5, `actions/upload-artifact` v4→v5, `actions/download-artifact` v4→v5).
- **Documentation:** corrected a benchmark rounding (`1.38x`→`1.4x`) and simplified the `1.0.0` initial-release notes.

### 1.0.0

- Initial release of `ziso`.
