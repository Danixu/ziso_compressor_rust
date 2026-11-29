# ToDo — `ziso_compressor` review

Full audit of `src/`, `tests/` and workflows (2026-11-29). Verified locally:
`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`
(16 suites, 1 ignored) and `cargo build --release` all pass. Functional checks
in `/tmp/opencode` covered roundtrip, `--hdl-fix`, `--verify`, `--check`,
`--quiet`, Ctrl+C cleanup, `input == output`, `--threads 0`, empty/short input
and corrupt/truncated ZSO. The `#[ignore]` >2 GB test was also run manually
and passes. No open functional issues are known.

Legend: `[P0]` critical / data corruption, `[P1]` robustness, `[P2]` performance,
`[P3]` quality/CI. `[x]` done, `[~]` partial, `[ ]` open.

---

## P0 — Critical bugs (reproduced and fixed)

- [x] **`--hdl-fix` corrupts the ZSO** — `src/compressor.rs`
  - Padding was written at `24 + index_size`, overwriting the start of block 0.
  - **Done**: writer seeks to `outfile_current_pos`, pads `(2048 - (pos % 2048)) % 2048`, sets `kill_switch` on seek/write failure. `tests/hdl_fix.rs`.

- [x] **Cannot decompress if the first block is uncompressed** — `src/decompressor.rs`
  - Index bit 31 was not masked. **Done**: `INDEX_POSITION_MASK` / `INDEX_UNCOMPRESSED_FLAG` in `src/types.rs`, applied to first and last entries. `tests/roundtrip.rs`.

- [x] **Files >2 GB: raw blocks add padding to output** — `src/decompressor.rs`
  - **Done**: `expected_block_size(original_size, block_size, block_index)`, raw blocks copy only real size, `decompress_padded_block` retries real compressed sizes, and the reader seeks past the index alignment gap. `tests/raw_block_padding.rs` (`#[ignore]`, run manually), `last_block_size_ignores_alignment_padding`, `tests/high_pos_shift.rs`.

- [x] **`padding_calculator` aligns wrong** — `src/utils.rs`
  - **Done**: `position.div_ceil(1 << pos_shift) * (1 << pos_shift)`, `checked_shl`, invalid shift returns `position`. Unit tests + `tests/high_pos_shift.rs`.

- [x] **`input == output` destroys input** — `src/main.rs`
  - **Done**: `ensure_distinct_files` canonicalizes and rejects before opening output (with and without `--force`). `tests/input_output_same_path.rs`.

- [x] **`--threads 0` hangs / produces invalid output** — `src/args.rs`
  - **Done**: `parse_threads` enforces `>= 1`, `run` re-checks hand-built `Args`. `tests/threads_zero.rs`.

- [x] **Panics if thread creation fails** — `src/compressor.rs`, `src/decompressor.rs`
  - **Done**: `thread::Builder::spawn(...).map_err(...)?` everywhere, no `unwrap()` on joins, `kill_switch` + `ProgressGuard` RAII. No test can force an OS thread-creation failure.

- [x] **Writer errors are not propagated** — `src/compressor.rs`, `src/decompressor.rs`
  - **Done**: `writer_kill_switch` on index rewind/write, HDL padding and flush; success requires no kill switch. Header `write_all` propagated. `tests/writer_errors.rs` forces a failure by making `<output>.tmp` a directory (the old `/dev/full` version could rename over the device node when run as root).

- [x] **Out-of-order buffer overwrites live blocks (silent corruption)** — both stages
  - The ring buffer indexed by `id % queue_size` loses blocks when the in-flight ID window is wider than `queue_size` (e.g. `--queue-size 1` with 8 workers). **Done**: replaced by `HashMap<usize, OutputChunk>` keyed by the real ID. `tests/reorder_corruption.rs` verifies an exact roundtrip with queue size 1.

- [x] **ZSO index position truncates on huge files** — `src/compressor.rs`
  - **Done**: every index entry uses checked `u32::try_from(pos >> pos_shift)`; an overflow sets `kill_switch` instead of writing a silently wrong offset.

---

## P1 — Robustness and correctness

- [x] **Validate ZSO header** — `src/decompressor.rs`
  - `header_size==24`, `version==1`, `block_size!=0`, `pos_shift<=4`, bounded `index_table_raw_size`, checked arithmetic, monotonic index, `stored_size <= block_size + alignment`, `data_end` within the message. `tests/zso_header_validation.rs` covers all of these; `tests/fuzz_decompressor.rs` checks no panic on corrupt input. Header `block_size` need not be a 2048 multiple for external ZSOs; the CLI validates its own `--block-size`.

- [x] **Decompressor uses CLI `--block-size` instead of header** — `src/decompressor.rs`
  - **Done**: `queue_max_blocks` from the header `block_size`; `peek_zso_block_size` reports the real value in `print_operation_info`.

- [x] **Possible deadlock on error** — both stages
  - **Done**: `drop(shared_rx_in)`, crossbeam MPMC, no `Mutex<Receiver>`.

- [x] **Reporter thread** — `src/progress.rs`
  - **Done**: shared `Progress`/`ProgressGuard`, `total.max(1)`, final 100% only on success, `Drop` stops/joins, `--quiet` suppresses stdout. `indicatif` not added.

- [x] **`let _ = output_file.write_all(&header)`** — `src/compressor.rs`
  - **Done**: propagated (also removed a double `anyhow::Error::msg` wrapper).

- [x] **Partial output if operation fails** — `src/main.rs`
  - **Done**: write `<output>.tmp` (sibling, same filesystem), `sync_all`, `rename`; real output untouched on error, `.tmp` removed. Verified before publishing, so a failed `--verify` also leaves the real output untouched. Ctrl+C handler uses only `unlink`/`write`/`_exit` (async-signal-safe) — verified by SIGINT during a large compression. `tests/atomic_output.rs`, `tests/ux_options.rs`.

- [x] **Empty file** — `src/main.rs`, `src/compressor.rs`
  - **Done**: specific error, no 0-byte ZSO. `tests/empty_input.rs`.

- [x] **1–3 byte input rejected with an opaque EOF error** — `src/main.rs`
  - **Done**: `UnexpectedEof` while reading the 4-byte magic is treated as "not a ZSO"; tiny raw files roundtrip.

- [x] **`kill_switch` inconsistent ordering**
  - **Done**: `Ordering::SeqCst` on every store/load; no `Relaxed`/`Release`/`Acquire`.

- [x] **`--nohc` with level 12** — `src/types.rs`
  - **Done**: `lz4_acceleration(level).clamp(1, 64)`, never 0. Unit test.

- [x] **Casts `u64 as usize`** — both stages
  - **Done**: `usize::try_from`, `checked_*`, `u64::div_ceil`; the bounded `u32 -> usize` conversions are documented as lossless.

- [x] **Type detection only by magic** — `src/main.rs`
  - **Done**: `--compress`/`--decompress` (`conflicts_with`), forced decompress still requires a valid ZSO. `tests/force_compress_decompress.rs`.

- [x] **Validate `--block-size` multiple of 2048** — `src/args.rs`
  - **Done**: `parse_block_size`, `2048..=131072`, `% 2048 == 0`, default 2048. `tests/block_size.rs`.

---

## P2 — Performance

- [x] **Replace `Mutex<Receiver>` + `recv_timeout`** — both stages
  - `crossbeam-channel` bounded MPMC, `recv`/`recv_timeout`, no `Mutex` around a receiver.

- [x] **Reduce/configure queue memory**
  - `--queue-size` (default 32, `>= 1`), `QUEUE_TRANSFER_SIZE = 2 MiB`; both queues respect it. Not separately benchmarked.

- [x] **Reuse buffers / reserve capacity**
  - `Vec::with_capacity` for compressor output and decompressor data, `u32_to_disk_u8` preallocates `len*4`, `BufReader`/`BufWriter` with 2 MiB. No `Vec` pool ships.

- [x] **P2 #3b — Buffer pool (benchmarked, rejected)**
  - A real prototype recycled the 2 MiB input and output `Vec`s via two `crossbeam::unbounded` channels. `criterion` A/B (glibc, `--nohc -l 1 --threads 4`): 8 MiB `106.67 ms` vs `106.28 ms` (noise); 64 MiB `114.09 ms` vs `116.27 ms` (**pool 1.9% slower**, non-overlapping CIs). Reverted: `mmap`/`munmap` is cheaper than the channel round-trip here.

- [x] **`u32_to_disk_u8(&[u32])` + `with_capacity`** — `src/utils.rs`

- [x] **Out-of-order reordering: ring buffer -> `HashMap`**
  - The ring buffer was a correctness regression (see P0 above) and was replaced with a `HashMap` keyed by real block ID. `tests/reorder_corruption.rs`.

- [x] **`BufReader`/`BufWriter` buffers** — `with_capacity(QUEUE_TRANSFER_SIZE, ...)`.

- [x] **MUSL slowness (runtime)** — re-tested with 1.0.1: MUSL ~2% faster on `--nohc`, equal on HC level 9 and decompression, but roughly 1.6–2.5x slower at default HC level 12 (musl `memcpy` in LZ4HC's optimal parser; identical generated code, difference is libc). The old 12x was `cargo build` time. `lz4_flex`/`mimalloc` not required.

---

## P3 — Code quality / architecture

- [x] **Extract duplicated code between compressor and decompressor**
  - Shared `progress.rs`; workers use crossbeam. No `pipeline.rs`/`index.rs`. Index writing stays compressor-only.

- [x] **Use `thiserror`/`anyhow`** — `anyhow::Result`, `anyhow!`, `Error::msg`; no application `Result<_, String>`, `Box<dyn Error>` or `From<String>`. clap value parsers use `String` by API design; `thiserror` not used.

- [x] **Pass a `Config` with only needed fields** — `CompressConfig`/`DecompressConfig` in `src/config.rs`, including `quiet`; no dead fields.

- [x] **Separate message types** — `src/types.rs`
  - `MessageBlock` removed; `InputChunk{id,data}` (reader -> workers) and `OutputChunk{id,start_block,compressed,blocksize,data}` (workers -> writer), both `#[derive(Debug)]`. Compressor sets `start_block=0`; decompressor uses it for global block IDs.

- [x] **Unify comment/log language**
  - `ToDo.md` and README in English; all listed typos fixed in `src/` (`succesfully`, `Writting`, `writter`, `alignement`, `aligment`, `curren`, `readed`, "doesn't matches", "no compressed") and stale `Mutex` comments removed. No Spanish strings remain in `src/`.

- [x] **Fix `README.md` `******`** — stray markers removed; options `--quiet`, `--check`, `--verify`, `--queue-size` documented; stale `MessageBlock` and "Ctrl+C not wired" text corrected; download names match `release.yml`.

- [x] **`#[derive(Debug)]` on chunks** — done. **`#![deny(unsafe_code)]` intentionally not applied**: the SIGINT handler needs `libc`/`unsafe extern`. This is a decision, not pending work.

---

## P3 — Tests, CI and packaging

- [x] **Add tests** — 16 integration suites + unit tests in `utils.rs`, `types.rs`, `progress.rs`, `decompressor.rs`; `criterion` bench; deterministic `tests/fuzz_decompressor.rs` (no `cargo-fuzz`); `#[ignore]` >2 GB test; new `tests/reorder_corruption.rs` and `tests/ux_options.rs`.

- [x] **Add `ci.yml`** — `fmt --check`, `clippy --all-targets -D warnings`, `test`, `build --release`, cache. Triggers: `pull_request`, `push` only on `main` (avoids duplicate runs on PR branches), `workflow_dispatch`. No `cargo-fuzz` needed.

- [x] **Resolve clippy warnings** — `cargo clippy --all-targets -- -D warnings` green on 1.94; code also fixed for the 1.100 lints that broke CI (`useless_borrows_in_formatting`, `chunks_exact_to_as_chunks`).

- [x] **Complete `Cargo.toml`** — `rust-version`, `repository`, `readme`, `keywords`, `categories`, `[profile.release]`, well-formed `rust-toolchain.toml`.

- [x] **Review `release.yml`** — `softprops/action-gh-release@v2`, valid YAML, all five targets. SHA pinning/checksums/signing not added (documented limitation).

- [x] **New UX options** — `--quiet`/`-q` (verified: zero stdout/stderr), `--check` (validates without extracting, no scratch left), `--verify` (real byte comparison; re-compresses for the decompression path; runs before rename). `tests/ux_options.rs`.

---

## Suggested order

1. **P0 hotfix** (done): index mask, `--hdl-fix`, `padding_calculator`, input==output, `--threads>=1`, raw-block padding, reorder corruption, index overflow.
2. **P1 robustness** (done): header/index validation, writer errors, deadlock, empty/short file, `Progress`, `kill_switch`, block size, magic, atomic output, signal-safe cleanup.
3. **Tests + CI** (done): CI, clippy `-D warnings`, fmt.
4. **P2/P3** (done): buffer pool benchmarked and rejected; `HashMap` reorder fix; message types, README, `Cargo.toml`, release, UX options.

## Global acceptance criteria

- [x] `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`, `cargo build --release` green.
- [x] Roundtrip: small, incompressible, 1–3 bytes, empty (rejected), >2 GB (`#[ignore]` test run manually).
- [ ] Roundtrip >8 GB: **missing test coverage, not a format limit**. Generating 8+ GiB inputs in CI is expensive, so no automated roundtrip exists. `pos_shift` is chosen from the input size (0 below 2 GiB, 1 below 4 GiB, 2 below 8 GiB, 3 below 16 GiB, 4 above), therefore 8–16 GiB inputs use shift 3 and inputs >= 16 GiB use shift 4: the `.zso` can represent up to ~32 GiB. Typical ISO-sized files (<10 GB) are well inside that range. The checked `u32::try_from` only rejects positions beyond that hard ceiling, instead of silently corrupting the index.
- [x] `--hdl-fix`: 2048-multiple + exact roundtrip.
- [x] `input == output` clear error, input intact; writer/open errors leave no partial output.
- [x] `--threads 0` rejected, no hang.
- [x] Corrupt/truncated ZSO -> error, no panic/OOM (fuzz + header tests).
