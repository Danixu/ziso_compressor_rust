//! Minimal configuration handed to `compressor` / `decompressor`, instead of the
//! whole CLI `Args` (P3 #3). Only the fields each stage needs.
use super::args::Args;
use super::types::MinSavings;

/// Compressor needs this subset.
#[derive(Clone, Copy, Debug)]
pub struct CompressConfig {
    pub block_size: u32,
    pub level: i32,
    pub disable_hc: bool,
    pub threads: usize,
    pub hdl_fix: bool,
    pub queue_size: usize,
    pub quiet: bool,
    pub min_savings: MinSavings,
}

/// Decompressor needs this subset.
#[derive(Clone, Copy, Debug)]
pub struct DecompressConfig {
    pub threads: usize,
    pub queue_size: usize,
    pub quiet: bool,
}

impl CompressConfig {
    pub fn from_args(args: &Args) -> anyhow::Result<Self> {
        let min_savings = match (args.min_savings_bytes, args.min_savings_percent) {
            (Some(_), Some(_)) => {
                anyhow::bail!(
                    "--min-savings-bytes and --min-savings-percent are mutually exclusive"
                )
            }
            (Some(bytes), None) => {
                if bytes >= u64::from(args.block_size) {
                    anyhow::bail!(
                        "--min-savings-bytes must be smaller than --block-size ({})",
                        args.block_size
                    );
                }
                MinSavings::Bytes(bytes)
            }
            (None, Some(percent)) => {
                if !percent.is_finite() || !(0.0..100.0).contains(&percent) {
                    anyhow::bail!("--min-savings-percent must be at least 0 and less than 100");
                }
                MinSavings::Percent(percent)
            }
            (None, None) => MinSavings::Bytes(1),
        };

        Ok(Self {
            block_size: args.block_size,
            level: args.level,
            disable_hc: args.disable_hc,
            threads: args.threads,
            hdl_fix: args.hdl_fix,
            queue_size: args.queue_size,
            quiet: args.quiet,
            min_savings,
        })
    }
}

impl DecompressConfig {
    pub fn from_args(args: &Args) -> Self {
        Self {
            threads: args.threads,
            queue_size: args.queue_size,
            quiet: args.quiet,
        }
    }
}
