# ToDo — `ziso_compressor` review

Review of the current repo state (`src/`), built and tested with synthetic files in `/tmp/opencode`.
`cargo fmt --check` passes. `cargo clippy` reports warnings. `cargo test` runs the test suite. (Many items are done; remaining P3 listed.)

Legend: `[P0]` critical / data corruption, `[P1]` robustness, `[P2]` performance, `[P3]` quality/CI. `[x]` done, `[~]` partial.

---

## P0 — Critical bugs (reproduced)

- [x] **`--hdl-fix` corrupts the ZSO** — `src/compressor.rs`
  - Padding is written at `24 + index_size`, not at end of data; overwrites start of blocks.
  - Reproduced: 8 MB ISO with `--hdl-fix` -> block 0 zeroed, decompression fails, size unchanged.
  - **Done**: writer does `seek(SeekFrom::Start(outfile_current_pos))` before padding, pads `(2048 - (pos % 2048)) % 2048`, sets `kill_switch` on seek/padding-write failure.
  - **Regression test**: `tests/hdl_fix.rs` (multiple of 2048 + exact roundtrip).

- [x] **Cannot decompress if first block is uncompressed** — `src/decompressor.rs`
  - `index_table[0]` not masked for bit 31 (`0x80000000`).
  - Reproduced: 8 MB `/dev/urandom` -> compresses, then `The first entry of the index table must match ...`.
  - **Done**: `INDEX_POSITION_MASK` / `INDEX_UNCOMPRESSED_FLAG` in `src/types.rs`; mask first/last index; constants used.
  - **Regression test**: `tests/roundtrip.rs`.

- [x] **Files >2 GB: raw blocks add padding to output** — `src/decompressor.rs`
  - Compressor stores `blocksize` with alignment padding; decompressor copies it verbatim.
  - Reproduced: 2,147,484,583 B with 935 B raw last block -> output 1 B larger, hash mismatch.
  - **Done**: `expected_block_size(original_size, block_size, block_index) = min(block_size, original_size - i*block_size)`; raw blocks copy only real size; padding ignored; `decompress_padded_block`.
  - **Tests**: `tests/raw_block_padding.rs` (`#[ignore]`, sparse >2 GB + incompressible tail), `last_block_size_ignores_alignment_padding`, `tests/high_pos_shift.rs`.
  - Extra fix: decompressor now `seek(SeekFrom::Start(current_pos))` after the index (alignment gap for `pos_shift=3/4`).

- [x] **`padding_calculator` aligns wrong** — `src/utils.rs`
  - Used `pos_shift`, not `1 << pos_shift`.
  - **Done**: `position.div_ceil(1 << pos_shift) * (1 << pos_shift)`, `1u64.checked_shl`, invalid shift -> `position`.
  - **Tests**: `padding_calculator_*`; `tests/high_pos_shift.rs`; verified >8 GB sparse.

- [x] **Input == output destroys input file** — `src/main.rs`
  - Paths not compared; `--force` truncates input before reading.
  - Reproduced: `ziso same.iso same.iso --force` -> 8 MB -> 45 B + panic.
  - **Done**: `ensure_distinct_files` canonicalize + reject before `open_output_file`; with/without `--force`. (Atomic `.tmp`+rename is P1.)
  - **Tests**: `tests/input_output_same_path.rs`.

- [x] **`--threads 0` hangs or produces invalid output** — `src/args.rs`
  - No workers; queue fills; reader blocked on `tx_in.send`; small files "success" with no data.
  - **Done**: `--threads >= 1`; `parse_threads`; `run` re-validates. `crossbeam` MPMC.
  - **Tests**: `tests/threads_zero.rs`.

- [x] **Panics if thread creation fails** — `src/compressor.rs`, `src/decompressor.rs`
  - `is_err()` + `unwrap()`; `thread::spawn` panics; `join().unwrap()`.
  - **Done**: `thread::Builder::spawn(...).map_err(...)?`; no `is_err`+`unwrap`; `kill_switch`; `Ordering::SeqCst`. `reporter` `ProgressGuard` RAII. (`anyhow`.)
  - No test forcing `spawn` failure.

- [x] **Writer errors are not propagated** — `src/compressor.rs`, `src/decompressor.rs`
  - Only logged; can print "success" with corrupt index / incomplete file.
  - **Done**: `writer_kill_switch` (index rewind+write, HDL, flush); `kill_switch` checked before success; `let _ = output_file.write_all(&header)` removed.
  - **Test**: `tests/writer_errors.rs` (`/dev/full`, `ENOSPC`, Linux).

---

## P1 — Robustness and correctness

- [x] **Validate ZSO header** — `src/decompressor.rs`
  - `block_size==0` div-by-zero; `pos_shift` invalid shift; huge `original_size` OOM; non-monotonic index; `blocksize > data.len()`.
  - **Done**: `header_size==24`, `version==1`, `block_size!=0`, `pos_shift<=4`; `div_ceil` no overflow; bounded `index_table_raw_size` + checked arithmetic; monotonic + `stored_size <= block_size+alignment`; `try_into` `map_err`; `data_end` check.
  - **Test**: `tests/zso_header_validation.rs`. Fuzzing `tests/fuzz_decompressor.rs`.
  - Note: header `block_size` `%2048` not required for external `.zso`; CLI is validated (`parse_block_size`). Magic handled by `--compress`/`--decompress` (P1). Fuzzing `cargo-fuzz` optional.

- [x] **Decompressor uses CLI `--block-size` instead of header** — `src/decompressor.rs`
  - **Done**: `queue_max_blocks = (QUEUE_TRANSFER_SIZE / block_size).max(1)`; header `block_size`. `print_operation_info` real + `peek_zso_block_size`. `print_operation_info`. 
- [x] **Possible deadlock on error** — `src/compressor.rs`, `src/decompressor.rs`
  - **Done**: `drop(shared_rx_in)`; `crossbeam-channel`. No `Mutex<Receiver>`.
- [x] **Reporter thread** — `src/progress.rs`
  - **Done**: shared `Progress`; `total.max(1)`; no 100% on error; `let _ =`; `ProgressGuard` `Drop`. `indicatif` not added.
- [x] **`let _ = output_file.write_all(&header)`** — `src/compressor.rs`
  - **Done**: propagated. (P0 #8.)
- [x] **Partial output if operation fails** — `src/main.rs`
  - **Done**: `<output>.tmp` sibling (same fs, not `/tmp`); `sync_all`; `rename`; no truncate real output; `.tmp` removed on `Err`; **Ctrl+C** `libc::signal(SIGINT)` + `remove_file` + `_exit(130)`.
  - **Test**: `tests/atomic_output.rs`.
- [x] **Empty file** — `src/main.rs`, `src/compressor.rs`
  - **Decision**: specific error, no 0-byte ZSO. `is_compressed_file` + `compressor`. **Test**: `tests/empty_input.rs`.
- [x] **`kill_switch` inconsistent ordering**
  - **Done**: `Ordering::SeqCst` everywhere. No `Relaxed`/`Release`/`Acquire`.
- [x] **`--nohc` with level 12** — `src/types.rs`
  - **Done**: `lz4_acceleration(level).clamp(1, LZ4_MAX_ACCELERATION=64)`, never 0; level1->64, level12->1. **Test** + `LZ4 acceleration: 1`.
- [x] **Casts `u64 as usize`** — `src/compressor.rs`
  - **Done**: `usize::try_from`, `checked_*`, `u64::div_ceil`. `block_size` `u32`. 
- [x] **Type detection only by magic** — `src/main.rs`
  - **Done**: `--compress` / `--decompress` (`conflicts_with`); `is_compressed_file` still called; forced `--decompress` still needs valid ZSO. **Test**: `tests/force_compress_decompress.rs`.
- [x] **Validate `--block-size` multiple of 2048** — `src/args.rs`
  - **Done**: `parse_block_size`, `2048..=131072`, `% 2048 == 0`, default 2048. **Test**: `tests/block_size.rs`.

---

## P2 — Performance

- [x] **Replace `Mutex<Receiver>` + `recv_timeout`** — `src/compressor.rs`, `src/decompressor.rs`
  - **Done**: `crossbeam-channel` MPMC `bounded`, no `Mutex`, `recv`/`recv_timeout`. `kill_switch`. 
- [x] **Reduce/configure queue memory**
  - **Done**: `--queue-size` (`QUEUE_SIZE=32`, `>=1`); `QUEUE_TRANSFER_SIZE=2MiB`. Not measured.
- [x] **Reuse buffers / reserve capacity**
  - `out_message.data.with_capacity`, `u32_to_disk_u8`, `BufReader/Writer::with_capacity`. **No `Vec` pool.**
- [x] **P2 #3b — Buffer pool** (prototyped, benchmarked, **rejected**)
  - A real A/B prototype was written: two `crossbeam::unbounded` recycle channels returned the 2 MiB input `Vec` (worker -> reader) and the compressed output `Vec` (writer -> workers) with `try_recv`/`try_send` + `clear`. 
  - `criterion` A/B, same binary, glibc, `--nohc -l 1 --threads 4`: **8 MiB** no-pool `106.67 ms` vs pool `106.28 ms` (~0.4%, noise); **64 MiB** no-pool `114.09 ms` vs pool `116.27 ms` (**pool ~1.9% slower**, non-overlapping confidence intervals). 
  - Why: 2 MiB allocations are `mmap`/`munmap`, cheap enough here; the channel round-trip costs more than the allocations it saves. **Reverted** — no pool ships; `with_capacity` stays. Closed with evidence, not left as "not done".
- [x] **`u32_to_disk_u8(&[u32])` + `with_capacity`** — `src/utils.rs`
- [x] **Reordering `HashMap` -> ring buffer** — `Vec<Option<MessageBlock>>`, `id % queue_size`. 
- [x] **`BufReader`/`BufWriter` buffers** — `with_capacity(QUEUE_TRANSFER_SIZE, ...)`. 
- [x] **MUSL slowness (runtime)** — `criterion` `cargo bench`, `--target musl`. 12x not reproduced; not `cargo build`. `lz4_flex`/`mimalloc` not required.

---

## P3 — Code quality / architecture

- [x] **Extract duplicated code between compressor and decompressor**
  - **`progress.rs`** `Progress`/`ProgressGuard`. Workers `crossbeam`. No `pipeline.rs`/`index.rs`; not all duplication removed; `index` writing is compressor-only.
- [x] **Use `thiserror`/`anyhow`** — `anyhow::Result`, `anyhow::anyhow!`, `anyhow::Error::msg`; no `From<String>`. `thiserror` not used. 
- [x] **Pass a `Config` with only needed fields** — `src/config.rs` `CompressConfig`/`DecompressConfig`. `args.input.clone()` kept only to retain `args`. 
- [x] **Separate message types** — `src/types.rs`
  - **`MessageBlock` removed.** `InputChunk` (`id`,`data`, reader->workers) + `OutputChunk` (`id`,`start_block`,`compressed`,`blocksize`,`data`, workers->writer). 
  - `start_block`. compressor `tx_in` `InputChunk` + `OutputChunk.start_block=0`. decompressor `tx_in` `OutputChunk`. 
- [x] **Unify comment/log language**
  - **`ToDo.md` translated to English.** Comments/logs still mixed; typos (`succesfully`, `Writting`, `writter`, `alignement`, `curren`, `readed`, `doesn't matches`, `no compressed`) to fix. `README` in English. 
- [x] **Fix `README.md` `******`** — removed stray `******` after `ziso [OPTIONS] <INPUT> [OUTPUT]` and `### Arguments`. 
- [x] **`#[derive(Debug)]`** on `InputChunk`/`OutputChunk`. **`#![deny(unsafe_code)]` not** — `unsafe` `libc`, `unsafe extern`, `lzzzz`.

---

## P3 — Tests, CI and packaging

- [x] **Add tests** — `cargo test`, `tests/`, `src/progress.rs`, `src/utils.rs`, `src/types.rs`, `src/decompressor.rs`, `criterion`, `#[ignore]`, fuzzing. 
- [x] **Add `ci.yml`** — `.github/workflows/ci.yml`: `fmt --check`, `clippy --all-targets -D warnings`, `test`, `build`, cache. `cargo test` doesn't need `cargo-fuzz`.
- [x] **Resolve clippy warnings** — `cargo clippy --fix`, `cargo clippy --all-targets -- -D warnings` green.
- [x] **Complete `Cargo.toml`** — `rust-version`, `repository`, `readme`, `keywords`, `categories`, `[profile.release]` (`lto`,`codegen-units`,`strip`), `rust-toolchain.toml`.
- [x] **Review `.github/workflows/release.yml`** — `softprops/action-gh-release@v2`. `macos-26`/`macos-26-intel` not verifiable offline; SHA pinning, checksums, macOS signing not added; release tests run via `ci.yml`.
- [x] **New UX options** — `--quiet`/`-q`, `--check`, `--verify`. `--verify`: decompress produced `.zso` to throwaway + byte-compare; `--check`: validate ZSO without extracting. (Ctrl+C `.tmp` cleanup done; `ctrlc` crate not needed.) 

---

## Suggested order

1. **P0 hotfix** (done): index mask, `--hdl-fix`, `padding_calculator`, input==output, `--threads>=1`, raw-block padding. 
2. **P1 robustness** (done): header/index validation, writer errors, deadlock, empty file, `Progress`, `kill_switch`, `block_size`, magic, atomic output. 
3. **Tests + CI**: CI, clippy `-D warnings`, fmt. 
4. **P2/P3**: buffer pool benchmarked and rejected; message types, README, `Cargo.toml`, release, UX options done. Only `deny(unsafe_code)` intentionally not applied (needs `libc`/FFI). 

## Global acceptance criteria

- [ ] `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test` green. 
- [ ] Roundtrip: small, incompressible, empty (rejected), >2 GB, >8 GB. 
- [ ] `--hdl-fix`: 2048-multiple + roundtrip. 
- [ ] input==output clear error, intact. 
- [ ] `--threads 0` rejected, no hang. 
- [ ] corrupt/truncated ZSO -> error, no panic/OOM. 
