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
  - `header_size==24`, `version==1`, `block_size!=0`, `pos_shift<=4`, bounded `index_table_raw_size`, checked arithmetic, monotonic index, `stored_size <= block_size + alignment`, `data_end` within the message. `tests/zso_header_validation.rs` covers all of these; `tests/fuzz_decompressor.rs` checks no panic on corrupt input. Header `block_size` uses the same validator as the CLI: a power of two in `2048..=131072`, matching PCSX2's rule.

- [x] **Decompressor uses CLI `--block-size` instead of header** — `src/decompressor.rs`
  - **Done**: `queue_max_blocks` from the header `block_size`; `peek_zso_block_size` reports the real value in `print_operation_info`.

- [x] **Possible deadlock on error** — both stages
  - **Done**: `drop(shared_rx_in)`, crossbeam MPMC, no `Mutex<Receiver>`.

- [x] **Reporter thread** — `src/progress.rs`
  - **Done**: shared `Progress`/`ProgressGuard`, `total.max(1)`, live elapsed time, final summary (elapsed time, blocks, ratio) only on success, `Drop` stops/joins, `--quiet` suppresses stdout. `indicatif` not added.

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

- [x] **Validate `--block-size`** — `src/args.rs`
  - **Done**: `parse_block_size`, `2048..=131072`, power of two, default 2048. `tests/block_size.rs` rejects non-powers such as `6144` that PCSX2 rejects.

- [x] **Minimum compression savings** — `src/args.rs`, `src/types.rs`, `src/compressor.rs`
  - **Done**: mutually exclusive `--min-savings-bytes` (default `1`, `< --block-size`) and `--min-savings-percent` (`< 100`); raw fallback unless actual padded LZ4 output meets the requested saving; startup log reports the selected threshold/unit. `tests/min_savings.rs`.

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

- [x] **MUSL slowness at HC ≥ 10 (runtime)** — the earlier 1.6–2.5x figure was incomplete. Real 4 GiB / 12-thread run: glibc 8.33 s vs MUSL 53.7 s (6.4x); 256 MiB / 12-thread reproduction: 0.70 s vs 4.50 s (6.4x). `strace -f -c` on 64 MiB showed MUSL making 32,881 `mmap` + 32,876 `munmap` calls for 32,768 blocks versus glibc's 79 + 58: LZ4HC's optimal parser allocates ~64 KiB with C `malloc()` per block, and musl malloc maps/unmaps it every time (425,927 vs 65,700 minor faults, 377% vs 857% CPU). **Fixed** by enabling `mimalloc` with the `override` feature only on `target_env = "musl"`: C `malloc()` is replaced too (a plain Rust `#[global_allocator]` was ineffective because the allocation is inside liblz4). After the fix the same 64 MiB run makes 19 `mmap` + 14 `munmap` calls with 6,558 minor faults; 256 MiB / 12 threads takes 0.82 s and 4 GiB / 12 threads 7.65 s. A full 4 GiB `--verify` roundtrip passed. Levels ≤ 9 and `--nohc` were already equivalent (MUSL 0.50 s / 0.30 s on 256 MiB / 12 threads). The old 12x figure was `cargo build` time only.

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

- [x] **Resolve clippy warnings** — `cargo clippy --all-targets -- -D warnings` green on the declared MSRV 1.100.1; the earlier 1.100 lints that broke CI (`useless_borrows_in_formatting`, `chunks_exact_to_as_chunks`) were fixed.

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
- [ ] Roundtrip >8 GB: **missing test coverage, not a format limit**. Generating 8+ GiB inputs in CI is expensive, so no automated roundtrip exists. `pos_shift` is now chosen from a worst-case **output**-size bound (header + index + alignment + blocks; shifts 0–4 cover up to ~32 GiB), so 8–16 GiB inputs use shift 3 and inputs >= 16 GiB use shift 4. Typical ISO-sized files (<10 GB) are well inside that range. Any position above `INDEX_POSITION_MASK` is rejected instead of silently corrupting the index.
- [x] `--hdl-fix`: 2048-multiple + exact roundtrip.
- [x] External ZSO cross-check: generated files verified with independent readers (`cso.py` following maxcso's spec and OPL's `ziso.py`) for raw/LZ4 blocks, `pos_shift` 0/1/3, 2 GiB/8 GiB offsets and `--hdl-fix`; `README_ZSO.md` now cites the external sources. Non-power-of-two block sizes are rejected because PCSX2/reference readers reject them.
- [x] `input == output` clear error, input intact; writer/open errors leave no partial output.
- [x] `--threads 0` rejected, no hang.
- [x] Corrupt/truncated ZSO -> error, no panic/OOM (fuzz + header tests). The 33-byte ZSO with `block_size=0xFFFFFFFF` that aborted before the 2026-11-30 audit is now rejected cleanly (audit P0 #4 below).


---

## Independent audit — 2026-11-30 (P0 CLOSED; P1/P2/P3 pending)

Method: code + tests only; `ToDo.md` and `README.md` were deliberately ignored as evidence. Four parallel static reviews (compressor, decompressor, CLI/support, tests/CI) plus empirical checks against the real `target/release/ziso`. Baseline: 835 header/index/data mutations produced 0 panics, 0 aborts and 0 timeouts, so the normal malformed-input path is sound. The items below are the remaining gaps.

### P0 — data loss / corruption (CLOSED 2026-11-30)

- [x] **Bit 31 of the index collides with the output size** — `src/compressor.rs:64-73`, `:429-441`, `:468-480`, `:511-516`. `pos_shift` is chosen from the *input* length, but entries store *output* offsets (header + index + alignment + blocks). Reproduced: 2,146,435,072 B random input -> 2,150,627,356 B `.zso`, `pos_shift=0`; last entry `0x802ff81c` masks to `3,141,660` instead of `2,150,625,308`. Compression reports success; decompression fails with `Non-monotonic index table`. Fix: choose `pos_shift` from a worst-case output-size bound (recompute when the shift changes) **and** reject any entry `> INDEX_POSITION_MASK` via `kill_switch`. **Fixed:** `choose_pos_shift()` uses the output bound and `index_entry()` validates every write. **Verified:** 2,146,435,072 B input -> `pos_shift=1`, last entry `0x4017fc0e` = 2,150,627,356 = EOF; byte-exact roundtrip.
- [x] **`--check` can truncate its own input via a hardlinked `<input>.tmp`** — `src/main.rs:87-103`, `:412-421`. Reproduced: 65,692-byte ZSO + `ln input.zso input.zso.tmp` -> `ziso input.zso --check` leaves `input.zso` at **0 bytes** and deletes the hardlink. **Fixed:** unique sibling temp + `create_new`. **Verified:** `--check` succeeds with the planted hardlink; input and hardlink keep their bytes.
- [x] **Predictable `.tmp` names follow symlinks and clobber arbitrary files** — `src/main.rs:146-160`, `:202-235`, `:376-387`, `:412-421`. Reproduced: `out.zso.tmp -> victim.txt`, compress to `out.zso` -> `victim.txt` replaced by `ZISO` data. `validate_output_file` uses `exists()` (false for dangling symlinks) and `open_output_file` truncates without `O_NOFOLLOW`/`create_new`. Fix for all temp/scratch paths: unique sibling name (pid + nonce), `create_new(true)`, Unix `O_NOFOLLOW`, `symlink_metadata()` requiring a regular file, mode `0o600`, cleanup only of the path we created. **Fixed:** `temp_sibling_path()` adds pid/nanos/counter, `create_temp_file()` applies `symlink_metadata` + `create_new` + `O_NOFOLLOW` + `0o600`. **Verified:** planted `.tmp` symlink/hardlink untouched, victim intact, no temp left on success or failure.
- [x] **Header `block_size` is not range-validated -> abort/OOM on a 33-byte file** — `src/decompressor.rs:114-118`, `:255`, `:290`, `:319`, `:491`. Reproduced: structurally valid ZSO with `original_size=1`, `block_size=0xFFFFFFFF` -> `exit 134`, `memory allocation of 4294967295 bytes failed`. Fix: require `2048..=131072` and a power of two (as the CLI does), plus `usize::try_from` and checked arithmetic for every derived allocation. **Fixed:** shared `is_valid_block_size()` in both CLI and ZSO reader; checked stored-size conversion. **Verified:** the 33-byte crafted header exits 1 with `Invalid ZSO block size: 4294967295` (no abort).
- [x] **Overlong LZ4 streams are silently truncated** — `src/decompressor.rs:20-35`, `:350-382`. `lz4::decompress_partial` is `LZ4_decompress_safe_partial`, which stops on reaching `expected_size`; a stream that would expand further is reported as a successful block. Fix: decode into `expected_size + 1` (or exact `decompress` per padding candidate) and accept only `Ok(n) if n == expected_size`. **Fixed:** exact `decompress` per padding candidate, with padded-block decoding also covered by unit tests. **Verified:** a real 2048-byte LZ4 stream decodes normally; the same stream declared as 1024 bytes is rejected.

**P0 closure evidence:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (17 unit tests + all integration suites) and `cargo build --release` are green with rustc 1.100.1. The five original reproductions and the final 2 GB roundtrip were re-run against the release binary. Regression tests: `src/compressor.rs`, `src/decompressor.rs`, `src/main.rs`, `tests/temp_file_safety.rs`, `tests/zso_header_validation.rs`.

### P1 — correctness / robustness

- [x] **Two metadata snapshots during compression** — `src/compressor.rs`. `total_blocks`/`original_size` came from the first `metadata()`, the reader re-statted the file. Growth wrote past `index_table`; shrink published trailing zero entries. **Fixed:** one `original_size` snapshot is captured before spawning threads and passed to the reader; `index_pos == total_blocks` is required before the EOF entry. **Verified:** 2 GiB roundtrip with `pos_shift=1`, last entry equal to EOF.
- [x] **Temp file leaks on verify/publish failure** — `src/main.rs:169-185`. `verify_roundtrip(...)?` and `sync_and_rename(...)?` run before cleanup. Reproduced: verify scratch as a directory -> `out.zso.tmp` (4,132 B) left behind; rename over a directory -> same leak. Fix: wrap both in a closure and clear cleanup + remove temp on every exit path. **Fixed along with P0 #3**; rename-over-directory regression now asserts no unique temp is left.
- [x] **Index arithmetic casts in the decompressor** — `src/decompressor.rs`. `(entry as usize) << pos_shift` could overflow on 32-bit targets and the first-entry check truncated with `as u32`. **Fixed:** `entry_position()` masks bit 31 and keeps positions in `u64`; `validate_index_table()` uses absolute positions (no second shift); per-block bounds use `usize::try_from` with monotonicity checks. **Verified:** regression with uncompressed flag + `pos_shift=1`; old and new 2 GiB archives decode byte-identically.
- [x] **Shutdown is not unconditional** — `src/compressor.rs`, `src/decompressor.rs`. Early returns on join errors detached the remaining handles. **Fixed:** spawn/join failures are collected while every handle is joined; compressor workers use `recv_timeout(100 ms)` so they observe `kill_switch`; progress stops on every path. **Verified:** `cargo clippy --all-targets -- -D warnings` and full `cargo test`.
- [x] **Writer finalization after a failed block write** — `src/compressor.rs`, `src/decompressor.rs`. **Fixed:** both writers `return` on `write_all` failure instead of falling through to index/HDL/flush; the compressor also rejects an incomplete index before writing the EOF entry. **Verified:** writer-error and atomic-output regressions, plus 2 GiB roundtrip.
- [x] **`padding_calculator` overflow** — `src/utils.rs`. **Fixed:** `checked_add(alignment - 1)` + mask, with invalid shifts left unchanged. **Verified:** new `u64::MAX` boundary unit test.
- [x] **SIGINT handler portability/lifetime** — `src/main.rs`. **Fixed:** `sigaction` replaces legacy `signal()`; SIGINT is blocked during pointer swap and in every worker thread, so the only handler thread never races with a freed `CString`; all handler state is `cfg(unix)`-gated with no-op stubs elsewhere. **Verified:** `unix::sigint_removes_temp_and_does_not_publish` exits 130, leaves no temp and publishes no output.

### P2 — performance / memory

- [x] **Index is materialised twice** — `src/compressor.rs`, `src/decompressor.rs`, `src/utils.rs`. The `Vec<u32>` used to be copied into a second full `Vec<u8>` (~4 MiB per 2 GiB at 2 KiB blocks, ~134 MiB at 32 GiB). **Fixed:** `write_u32_table()` serializes entries to the `BufWriter` in 64 KiB chunks and `read_u32_table()` appends directly into the `Vec<u32>`; the raw `Vec<u8>` no longer exists. **Verified:** chunk-boundary roundtrip and truncation unit tests, plus 2 GiB old/new archive roundtrips.
- [x] **`resize()` on ~2 MiB chunk buffers can reallocate** — `src/compressor.rs`. **Fixed:** each worker reserves `queue_real_size + blocks_number * (alignment - 1)` up front, so per-block padding `resize()` never reallocates. **Verified:** 2 GiB compress/decompress cycles completed without regressions; no buffer pool was reintroduced (it was benchmarked and rejected earlier).
- [x] **Blocking `recv()` delays shutdown** — covered by P1 #4; compressor workers now use the existing `recv_timeout(100 ms)` pattern.
- [x] **Padding retry loop** — `src/decompressor.rs`. `LZ4_decompress_safe` rejects trailing padding bytes, so up to 16 full decodes were attempted per block. **Fixed:** `padding_candidates()` only tries suffixes that are actually zero, capped by `max_padding`; non-zero suffixes need a single decode. **Verified:** candidate-count unit test and unchanged byte-identical 2 GiB roundtrip.

### P3 — tests / CI

- [x] **Fuzz test did not exercise decompression** — `tests/fuzz_decompressor.rs`. Mutations used auto-detection, so breaking the magic turned the test into a compression run. **Fixed:** every child gets explicit `--decompress`, a 10 s timeout, and assertions on output size/no leftover temp/no panic; there are now two baselines (one raw stored block and one real LZ4-compressed block), 200 deterministic mutations each. **Verified:** both suites pass on every full `cargo test` run.
- [x] **Benchmark discarded the child status** — `benches/compress_bench.rs`. A failing binary could look faster. **Fixed:** both compression and decompression iterations assert success, fixtures use `tempfile::TempDir`, and a final assertion checks the restored size. **Verified:** `cargo bench --locked --no-run` compiles cleanly.
- [x] Missing tests: block corruption under `--check`, partial last block and `--block-size` in the header. **Added:** `check_rejects_block_corruption` (corrupt data, valid header/index, no panic and no temp), `partial_last_block_roundtrips` (2 full + 777-byte block, exact EOF entry and byte-identical restore), and a header assertion for every accepted `--block-size`. Failed `--verify`, failed `sync_and_rename` and SIGINT cleanup are covered by `tests/temp_file_safety.rs`.
- [x] **Reordering regression depended on scheduling** — `tests/reorder_corruption.rs`. **Fixed:** the test uses 16 MiB of incompressible data, a one-slot queue and 8 workers, enables debug logs, and requires an observed out-of-order delivery before accepting a byte-identical roundtrip; it retries up to 8 attempts. **Verified:** the reorder log message was observed manually and the test passes in the full suite.
- [x] **`RUST_LOG` could override `--quiet`** — `tests/ux_options.rs`. **Fixed:** every child command removes `RUST_LOG` from its environment, so the assertions test the flag and not the host shell.
- [x] CI hardening — `.github/workflows/ci.yml`, `release.yml`, `schedule.yml`. **Fixed:** all builds use `--locked`, a new job checks the declared MSRV 1.100.1, a weekly/dispatchable job runs the ignored >2 GB test, tag releases require a `verify` job (fmt/clippy/test/build) and a `--version`/`--help` smoke test on every published artifact. **Verified:** all three workflows parse as YAML and no locked dependency declares an MSRV above 1.100.1.
- [x] **Test temp dirs leaked on panic** — all integration suites and the benchmark. **Fixed:** every fixture now uses `tempfile::TempDir`, so multi-MiB/GB inputs are removed by RAII even when an assertion fails; the manual `create_dir_all`/`remove_dir_all` pairs are gone.

### Verified sound in this audit

- 835 malformed ZSO mutations: no panic, abort or hang.
- Index monotonicity, `stored_size <= block_size + alignment`, first entry vs. aligned data start, last entry vs. EOF/HDL, `HashMap` reordering, channel shutdown, `ProgressGuard` and cleanup on open/parse errors.

**P1 closure evidence:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (20 unit tests + all integration suites, including 5 `temp_file_safety` tests) and `cargo build --release` are green with rustc 1.100.1. The 2 GiB roundtrip was re-run against the release binary both with the archive produced before the P1 changes and with a freshly generated one: `cmp` byte-identical in both cases.

**P2 closure evidence:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (23 unit tests + all integration suites) and `cargo build --release` are green with rustc 1.100.1. Against the pre-P2 release binary on the same 2 GiB input, compression went from 1.40–1.77 s to 1.10–1.20 s and decompression stayed in the 1.01–1.39 s range (baseline 1.25–1.31 s); no degradation was measured. Both the pre-P2 and freshly generated archives decode byte-identically with `cmp`.

**P3 closure evidence:** `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked` (23 unit tests + all integration suites, including the new `--check` corruption, partial-block and deterministic reorder regressions) and `cargo build --locked --release` are green with rustc 1.100.1; `cargo bench --locked --no-run` also compiles. All three workflows parse as YAML. No dependency in `Cargo.lock` requires a Rust version newer than the declared 1.100.1. Dependencies were refreshed to their latest stable releases (`libc` 0.2.191, `clap` 4.6.10, `log` 0.4.35, `env_logger` 0.11.12, plus compatible transitive updates) with `cargo update`, which locked 32 packages to their highest Rust 1.100.1-compatible versions; direct requirements now use plain `x.y` (Cargo's default caret semantics) so future `cargo update` runs automatically pick the newest compatible minor/patch release within the declared line; CI actions were updated to `actions/checkout@v7.0.1` and `Swatinem/rust-cache@v2.9.3`; the full suite and release build remain green and the ZSO format is unchanged.

**Implementation order:** P0 #1 -> P0 #2/#3 -> P0 #4 -> P0 #5 -> (P1 #2 leak, same code path) -> remaining P1 -> P2 -> P3. All P0, P1, P2 and P3 findings have regression tests and `README.md` changelog entries. The audit is complete: no open findings remain; the only unchecked criterion is the optional >8 GB automated roundtrip, which is a coverage gap (documented above), not a format limit.
