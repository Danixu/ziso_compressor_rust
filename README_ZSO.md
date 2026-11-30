# ZSO Format information

ZSO is a custom compressed disc image format similar to CSO version 1. It uses LZ4-based blocks and an index table encoded with a shift value to support larger files.

- Magic bytes: `ZISO`
- Preferred extension: `.zso`
- Header size: `24` bytes
- Format version: `1`

## File structure

The file is composed of:

1. 24-byte header
2. Index table with `N + 1` little-endian `uint32` entries
3. Alignment gap of up to `(1 << pos_shift) - 1` bytes
4. `N` stored data blocks, each padded to the `1 << pos_shift` alignment
5. Optional 2048-byte HDL padding at the end (`--hdl-fix`)

## Header

The header is always `24` bytes and uses little-endian encoding.

| Offset | Size | Type     | Description |
|-------:|------|----------|-------------|
| `0x00` | 4    | `char[4]` | Magic bytes: `ZISO` |
| `0x04` | 4    | `uint32`  | Header size: `24` |
| `0x08` | 8    | `uint64`  | Original ISO size |
| `0x10` | 4    | `uint32`  | Block size in bytes |
| `0x14` | 1    | `uint8`   | Format version (`1`) |
| `0x15` | 1    | `uint8`   | Position shift (`pos_shift`) |
| `0x16` | 2    | reserved  | Reserved bytes, normally zero |

## Index table

The index table contains `N + 1` entries, where `N` is the number of data blocks.

- `N = ceil(original_size / block_size)`
- Entry `i` (`0 <= i < N`) is the start of block `i`; for `i < N - 1`, entry `i + 1` is its end
- The extra final entry (index `N`) is the end of the last data block

Each index entry is a `uint32` little-endian value. Entries must be monotonically nondecreasing; a reader validates them and rejects a stored block larger than `block_size + (1 << pos_shift)`.

### Index entry format

- Bit `31` (highest bit): `1` = uncompressed block, `0` = compressed block
- Bits `0..30`: shifted block start position (`entry & 0x7FFF_FFFF`)

The stored position is:

```text
stored_position = block_offset >> pos_shift
```

And the real file offset is recovered with:

```text
block_offset = (entry & 0x7FFF_FFFF) << pos_shift
```

The shift value is used so large offsets can still fit in a 31-bit field. The uncompressed flag is bit 31 of the entry; it is not part of the position and must be masked out before shifting.

### Position shift values

The tool chooses the smallest `pos_shift` in `0..=4` that can represent **every output offset**, including the 24-byte header, the `(N + 1) * 4`-byte index table, the alignment gap before the data, and up to `(1 << pos_shift) - 1` padding bytes per stored block:

- `0`: alignment `1`, stored positions `0..0x7FFF_FFFF`, offsets up to `0x7FFF_FFFF` (~2 GiB)
- `1`: alignment `2`, stored positions `0..0x7FFF_FFFF`, offsets up to `0xFFFF_FFFE` (~4 GiB)
- `2`: alignment `4`, stored positions `0..0x7FFF_FFFF`, offsets up to `0x1_FFFF_FFFC` (~8 GiB)
- `3`: alignment `8`, stored positions `0..0x7FFF_FFFF`, offsets up to `0x3_FFFF_FFF8` (~16 GiB)
- `4`: alignment `16`, stored positions `0..0x7FFF_FFFF`, offsets up to `0x7_FFFF_FFF0` (~32 GiB)

The shift is therefore derived from the **ZSO** size, not just the input size. An incompressible ~2 GiB input can need `pos_shift = 1` because the index and alignment push the last offsets past `0x7FFF_FFFF`. The reference `ziso.py` instead uses `align = original_size >> 31`; that is only a writer heuristic. Readers take the shift from the header. This tool writes only `0..=4` and rejects larger values; external readers do not necessarily impose that limit.

### Example

If `pos_shift = 1`, the data starts at offset `0x12345678` and the block is stored raw, the entry is:

```text
entry_value = 0x8000_0000 | (0x12345678 >> 1)
```

To recover the offset, mask the flag and shift back:

```text
offset = (entry_value & 0x7FFF_FFFF) << 1
```

## Data blocks

Data blocks follow the index table and contain one or more compressed or raw blocks in file order.

For each block:

- Blocks are usually compressed with LZ4HC by default
- If the compressed block is not smaller than the original block, the raw block is stored instead
- The index bit `0x8000_0000` marks raw/uncompressed blocks
- Block boundaries are inferred from consecutive index entries

### Block padding and alignment

The CSO/ZSO format permits padding between blocks with any byte (NUL is recommended). This writer uses trailing zeroes **up to** the next multiple of `1 << pos_shift` (a multiple needs no padding). The index table itself is followed by a gap of up to `(1 << pos_shift) - 1` bytes so that the first data block is aligned too; the first index entry must match that aligned start position. This reader only retries compression sizes obtained by removing trailing zeroes, so third-party ZSO files with non-zero padding may not be readable here.

This means:

- The offset of each block starts at an aligned position
- The index entry stores the aligned offset divided by `2^pos_shift` with bit 31 used for the raw-block flag
- The last entry in the index table marks the end of the data, before HDL padding
- The index gives the **stored** size; the real size of the final block comes from the header's original size, because its alignment padding is not part of the ISO

With `--hdl-fix`, the final file is padded at the end to a full `2048`-byte boundary after the index table and data blocks are written. Readers accept either the exact index end offset or its `2048`-byte-rounded value. This is useful for compatibility with some HDL tools.

## Compression mode

Compression uses LZ4HC by default (`-l 12`); `--nohc` selects the fast LZ4 path, where `-l 1..12` maps to LZ4 acceleration `64..1`. The compression level is a writer choice and is not stored in the header.

The format supports decompression of both LZ4-compressed blocks and raw blocks. PCSX2 requires a power-of-two `block_size >= 2048`; the OPL PC helper documents `2048-8192`, while OPL's in-console reader assumes `2048`. This tool accepts powers of two in `2048..=131072` (default `2048`) and rejects other values before allocating buffers. The `131072` upper bound is an implementation limit, not a format limit. Use `2048` for OPL/`hdl_dump` compatibility. When decoding a padded compressed block, a reader must ignore the padding indicated by the index and require the LZ4 output to equal the block's real unpadded size.

Reserved header bytes (`0x16..0x17`) are written as zero and are not interpreted by this version.

## Compatibility notes

- The format is shared with other ZSO readers/writers; it is not specific to this tool.
- `pos_shift` is not a generic LZ4 feature; it is part of the CSO/ZSO index encoding.
- The index stores absolute file offsets, not relative block sizes.
- The final index entry is required to compute the size of stored blocks, but the real size of the last block must be taken from the header's original ISO size because of alignment padding.
- `hdl_dump` recognises the `ZISO` magic and copies the file in 2048-byte sectors, so `--hdl-fix` only makes the final partial sector complete.

External references used for this description:

- [maxcso — CSO format](https://github.com/unknownbrackets/maxcso/blob/master/README_CSO.md)
- [Open PS2 Loader — `pc/ziso.py`](https://github.com/ps2homebrew/Open-PS2-Loader/blob/master/pc/ziso.py)
- [Open PS2 Loader — `modules/isofs/zso.c`](https://github.com/ps2homebrew/Open-PS2-Loader/blob/master/modules/isofs/zso.c)
- [PCSX2 — `CsoFileReader.cpp`](https://github.com/PCSX2/pcsx2/blob/master/pcsx2/CDVD/CsoFileReader.cpp)
- [hdl-dump — `iin_iso.c`](https://github.com/ps2homebrew/hdl-dump/blob/master/iin_iso.c)
