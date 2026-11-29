use crate::types::QUEUE_SIZE;
use clap::Parser;
use std::path::PathBuf;
use std::thread;

#[derive(Parser, Debug, Clone)]
#[command(author, version, about, long_about = None)]
pub struct Args {
    /// Input file. Example: game.iso
    pub input: PathBuf,

    /// Output file. Example: game.zso (optional)
    pub output: Option<PathBuf>,

    /// Force to overwrite the output file if exists
    #[arg(short, long, default_value_t = false)]
    pub force: bool,

    /// Threads number used to compress, by default the CPU cores.
    ///
    /// At least 1: with 0 workers the reader would block forever on a full
    /// queue (or emit empty output and "succeed").
    #[arg(short = 't', long, default_value_t = default_threads(), value_parser = parse_threads)]
    pub threads: usize,

    /// LZ4 compression level (1-12)
    #[arg(short = 'l', long, default_value_t = 12, value_parser = clap::value_parser!(i32).range(1..=12))]
    pub level: i32,

    /// Disable the LZ4HC compression
    #[arg(long = "nohc", default_value_t = false)]
    pub disable_hc: bool,

    /// The size of every block in the ZSO file (2048-131072, multiple of 2048)(recommended 2048 for HDL).
    #[arg(long, default_value_t = 2048, value_parser = parse_block_size)]
    pub block_size: u32,

    /// Quiet: only errors (suppress info/progress).
    #[arg(short = 'q', long, default_value_t = false)]
    pub quiet: bool,

    /// `--check`: validate a ZSO without extracting. Implies decompression source.
    #[arg(long, default_value_t = false)]
    pub check: bool,

    /// `--verify`: after (de)compressing, decompress to a temp and compare bytes.
    #[arg(long, default_value_t = false)]
    pub verify: bool,

    /// HDL Fix to avoid a bug in the hdl_dump
    #[arg(long, default_value_t = false)]
    pub hdl_fix: bool,

    /// Number of in-flight messages per queue (default `QUEUE_SIZE`). Memory scales
    /// ~ `queue_size * QUEUE_TRANSFER_SIZE`. Must be >= 1.
    #[arg(long, default_value_t = QUEUE_SIZE, value_parser = parse_queue_size)]
    pub queue_size: usize,

    /// Force compression, even if the input starts with the `ZISO` magic.
    /// Overrides automatic magic detection. Conflicts with `--decompress`.
    #[arg(long, default_value_t = false, conflicts_with = "decompress")]
    pub compress: bool,

    /// Force decompression. Overrides automatic magic detection
    /// (`main::is_compressed_file`). Conflicts with `--compress`.
    /// The input still has to be a valid ZSO.
    #[arg(long, default_value_t = false, conflicts_with = "compress")]
    pub decompress: bool,
}

/// Clap value parser: `--block-size` must be `2048..=131072` AND a multiple of 2048.
fn parse_block_size(value: &str) -> Result<u32, String> {
    let size: u32 = value
        .parse()
        .map_err(|_| format!("'{value}' is not a valid block size"))?;

    if !(2048..=131072).contains(&size) {
        return Err("block size must be between 2048 and 131072".to_string());
    }
    if !size.is_multiple_of(2048) {
        return Err("block size must be a multiple of 2048".to_string());
    }

    Ok(size)
}

/// Clap value parser: `--queue-size` must be `>= 1`.
fn parse_queue_size(value: &str) -> Result<usize, String> {
    let n: usize = value
        .parse()
        .map_err(|_| format!("'{value}' is not a valid queue size"))?;
    if n == 0 {
        return Err("queue size must be at least 1".to_string());
    }
    Ok(n)
}

// Simple function to return the number of available cores in the system
pub fn default_threads() -> usize {
    thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

/// Clap value parser: `--threads` must be a number `>= 1`.
fn parse_threads(value: &str) -> Result<usize, String> {
    let threads: usize = value
        .parse()
        .map_err(|_| format!("'{value}' is not a valid number of threads"))?;

    if threads == 0 {
        return Err("must be at least 1 thread".to_string());
    }

    Ok(threads)
}
