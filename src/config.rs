//! Minimal configuration handed to `compressor` / `decompressor`, instead of the
//! whole CLI `Args` (P3 #3). Only the fields each stage needs.
use super::args::Args;

/// Compressor needs this subset.
#[derive(Clone, Copy, Debug)]
pub struct CompressConfig {
    pub block_size: u32,
    pub level: i32,
    pub disable_hc: bool,
    pub threads: usize,
    pub hdl_fix: bool,
    pub queue_size: usize,
}

/// Decompressor needs this subset.
#[derive(Clone, Copy, Debug)]
pub struct DecompressConfig {
    pub threads: usize,
    pub block_size: u32,
    pub queue_size: usize,
}

impl CompressConfig {
    pub fn from_args(args: &Args) -> Self {
        Self {
            block_size: args.block_size,
            level: args.level,
            disable_hc: args.disable_hc,
            threads: args.threads,
            hdl_fix: args.hdl_fix,
            queue_size: args.queue_size,
        }
    }
}

impl DecompressConfig {
    pub fn from_args(args: &Args) -> Self {
        Self {
            threads: args.threads,
            block_size: args.block_size,
            queue_size: args.queue_size,
        }
    }
}
