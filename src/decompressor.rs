use super::config::DecompressConfig;
use super::progress::ProgressGuard;
use super::types::{
    INDEX_POSITION_MASK, INDEX_UNCOMPRESSED_FLAG, OutputChunk, QUEUE_TRANSFER_SIZE,
    is_valid_block_size,
};
use super::utils::{padding_calculator, read_u32_table};
use log::{debug, error, info, trace};
use lzzzz::lz4;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self};
use std::time::Duration;

/// Number of trailing zero bytes that may actually be alignment padding.
/// Trying every `0..=max_padding` candidate costs up to 16 full LZ4 decodes
/// per corrupt block; the padding is always a suffix of zeroes, so only that
/// suffix needs to be considered. The compressed stream itself may also end
/// in zeroes, which is why the result is capped but not reduced further.
fn padding_candidates(stored: &[u8], max_padding: usize) -> usize {
    stored
        .iter()
        .rev()
        .take_while(|&&byte| byte == 0)
        .take(max_padding)
        .count()
}

/// Decompresses a stored block that may be padded with zeroes up to the
/// alignment. LZ4 needs the exact compressed size, so try only the possible
/// sizes obtained by removing trailing padding.
///
/// The destination is limited to `expected_size` with `LZ4_decompress_safe`
/// (not `..._partial`): a stream that would expand further gets an error
/// instead of being silently truncated.
fn decompress_padded_block(
    comp_data: &[u8],
    stored_size: usize,
    expected_size: usize,
    max_padding: usize,
    buffer: &mut [u8],
) -> Option<usize> {
    let stored = comp_data.get(..stored_size)?;
    let dst = buffer.get_mut(..expected_size)?;
    let candidates = padding_candidates(stored, max_padding.min(stored.len()));
    for padding in 0..=candidates {
        let compressed_end = stored.len() - padding;
        match lz4::decompress(&stored[..compressed_end], &mut dst[..]) {
            Ok(size) if size == expected_size => return Some(size),
            _ => {}
        }
    }
    None
}

/// Absolute byte position encoded by an index entry (`bit 31` is a flag, not
/// part of the position). Keeping this in `u64` avoids overflowing `usize` on
/// 32-bit targets when `pos_shift > 0`.
fn entry_position(entry: u32, pos_shift: u8) -> u64 {
    u64::from(entry & INDEX_POSITION_MASK) << pos_shift
}

/// Checks index monotonicity and per-block stored size before any worker
/// reads data. Positions are absolute bytes; shifting them twice here would
/// reject valid archives with `pos_shift > 0`.
fn validate_index_table(index_table: &[u32], pos_shift: u8, block_size: u32) -> anyhow::Result<()> {
    let alignment = 1u64 << pos_shift;
    for window in index_table.windows(2) {
        let start = entry_position(window[0], pos_shift);
        let end = entry_position(window[1], pos_shift);
        if end < start {
            return Err(anyhow::anyhow!(
                "Non-monotonic index table: {} then {}",
                start,
                end
            ));
        }
        // `entry_position` already applied `<< pos_shift`; shifting again
        // would report 4096 for a 2048-byte stored block.
        let stored_size = end - start;
        if stored_size > u64::from(block_size) + alignment {
            return Err(anyhow::anyhow!(
                "Invalid index table: block stored size {} exceeds block_size {} + alignment {}",
                stored_size,
                block_size,
                alignment
            ));
        }
    }
    Ok(())
}

/// Returns the real (unpadded) size of a block. The stored block may include
/// alignment padding, so the size cannot be taken from the index alone.
fn expected_block_size(original_size: u64, block_size: u32, block_index: usize) -> usize {
    let block_offset = (block_index as u64).saturating_mul(block_size as u64);
    let size = original_size
        .saturating_sub(block_offset)
        .min(block_size as u64);
    // `size <= block_size (u32)`, so this is lossless on 32/64-bit.
    usize::try_from(size).unwrap_or(usize::MAX)
}

pub fn decompressor(
    config: DecompressConfig,
    input_file: File,
    output_file: File,
) -> anyhow::Result<()> {
    info!("The input file is a ZSO file. Decompressing...");

    let input_metadata = input_file
        .metadata()
        .map_err(|e| anyhow::Error::msg(format!("Error reading the input file metadata: {}", e)))?;

    let mut input_file = BufReader::with_capacity(QUEUE_TRANSFER_SIZE, input_file);
    let mut output_file = BufWriter::with_capacity(QUEUE_TRANSFER_SIZE, output_file);

    // Getting the header
    debug!("Reading the ZSO header");
    let mut header: [u8; 24] = [0; 24];
    input_file
        .read_exact(&mut header)
        .map_err(|e| anyhow::Error::msg(format!("Cannot read the ZSO header: {}", e)))?;
    trace!("ZSO header: {:?}", header);
    // Check the magic string
    if &header[0..4] != b"ZISO" {
        return Err(anyhow::anyhow!(
            "The input file is not a valid ZSO file (invalid magic string)"
        ));
    }

    // Header validation (ZSO v1).
    let header_size = u32::from_le_bytes(
        header[4..8]
            .try_into()
            .map_err(|_| anyhow::anyhow!("Invalid ZSO header"))?,
    );
    if header_size != 24 {
        return Err(anyhow::anyhow!(
            "Invalid ZSO header size: expected 24, got {}",
            header_size
        ));
    }

    let version = header[20];
    if version != 1 {
        return Err(anyhow::anyhow!(
            "Unsupported ZSO format version: expected 1, got {}",
            version
        ));
    }

    // Get the original file size, block size and alignment
    let original_size = u64::from_le_bytes(
        header[8..16]
            .try_into()
            .map_err(|_| anyhow::anyhow!("Invalid ZSO header"))?,
    );
    let block_size = u32::from_le_bytes(
        header[16..20]
            .try_into()
            .map_err(|_| anyhow::anyhow!("Invalid ZSO header"))?,
    );
    let pos_shift = header[21];
    debug!("Original size: {}", original_size);
    debug!("Block size: {}", block_size);
    debug!("Position shift: {}", pos_shift);

    // `block_size` is used to size a decompression buffer per worker and to
    // bound every stored block. An untrusted u32 must be range-checked before
    // any allocation (a 4 GiB value aborted the process on a 33-byte file).
    if !is_valid_block_size(block_size) {
        return Err(anyhow::anyhow!(
            "Invalid ZSO block size: {} (expected 2048..=131072, multiple of 2048)",
            block_size
        ));
    }
    // `pos_shift > 4` is not valid for ZSO v1 and would make alignment invalid.
    if pos_shift > 4 {
        return Err(anyhow::anyhow!("Invalid ZSO position shift: {}", pos_shift));
    }

    let real_file_size = input_metadata.len();

    // Determine the original blocks count. `div_ceil` avoids `original_size +
    // block_size - 1` overflowing; `original_size == 0` -> 0 blocks.
    let blocks_count = original_size.div_ceil(block_size as u64);
    debug!("Blocks count: {}", blocks_count);

    // Read the index table. Bound `blocks_count` by the actual file size so a
    // corrupt `original_size` cannot trigger a huge allocation, and check all
    // arithmetic for overflow.
    debug!("Reading the index table");
    let index_table_raw_size: usize = blocks_count
        .checked_add(1)
        .and_then(|n| n.checked_mul(4))
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| anyhow::anyhow!("Invalid ZSO index table size"))?;
    if 24u64
        .checked_add(index_table_raw_size as u64)
        .map(|end| end > real_file_size)
        .unwrap_or(true)
    {
        return Err(anyhow::anyhow!(
            "Index table does not fit in the file: {} index bytes + 24 header > {} file size",
            index_table_raw_size,
            real_file_size
        ));
    }

    let index_table = read_u32_table(&mut input_file, index_table_raw_size / 4)
        .map_err(|e| anyhow::Error::msg(format!("Cannot read the index table: {e}")))?;
    if index_table.is_empty() {
        return Err(anyhow::anyhow!("Index table is empty"));
    }

    // Index integrity: entries are monotonic positions (`pos >> pos_shift`,
    // bit 31 = uncompressed), stored sizes are `end - start`, and a stored
    // block is at most `block_size` plus alignment padding.
    validate_index_table(&index_table, pos_shift, block_size)?;

    // Verify the index table integrity
    debug!("Verifying the index table integrity");
    let mut current_pos = input_file.stream_position().map_err(|e| {
        anyhow::Error::msg(format!(
            "Cannot get the current position in the input file: {}",
            e
        ))
    })?;
    debug!(
        "Current position after reading the index table: {}",
        current_pos
    );
    // Calculate the padding to ensure that the compressed data starts at the correct alignment
    current_pos = padding_calculator(pos_shift, current_pos);

    debug!("First entry of the index table: {}", index_table[0]);
    debug!(
        "Last entry of the index table: {}",
        index_table[index_table.len() - 1]
    );

    if entry_position(index_table[0], pos_shift) != current_pos {
        return Err(anyhow::anyhow!(
            "The first entry of the index table must match the compressed data start position: {}",
            current_pos
        ));
    } else {
        let index_calculated_size = entry_position(index_table[index_table.len() - 1], pos_shift);
        let rounded_size = index_calculated_size
            .checked_add(2047)
            .ok_or_else(|| anyhow::anyhow!("Index end position is too large"))?
            / 2048
            * 2048;

        if real_file_size != index_calculated_size && real_file_size != rounded_size {
            return Err(anyhow::anyhow!(
                "The file size does not match the expected size in the index table: must be ({}) or the HDL fix size ({}): got {}",
                index_calculated_size,
                rounded_size,
                real_file_size
            ));
        }
    }

    // Skip the alignment padding between the index table and the compressed
    // data. The compressor leaves a hole of up to `(1 << pos_shift) - 1` bytes
    // there; without this seek every read starts too early and all blocks are
    // misaligned.
    input_file.seek(SeekFrom::Start(current_pos)).map_err(|e| {
        anyhow::Error::msg(format!("Cannot seek to the compressed data start: {}", e))
    })?;

    // A way to stop all the threads if any of them has failed
    let kill_switch = Arc::new(AtomicBool::new(false));
    // Collect spawn/join failures; never return before every handle is joined.
    let mut errors: Vec<String> = Vec::new();

    // Shared progress reporter (single implementation; see `progress.rs`).
    let total_blocks = index_table.len() - 1;
    let progress_guard = ProgressGuard::spawn(total_blocks, config.quiet).map_err(|e| {
        kill_switch.store(true, Ordering::SeqCst);
        anyhow::Error::msg(format!(
            "There was an error creating the reporter thread: {e}"
        ))
    })?;
    let progress = progress_guard.progress();

    // We get the max number of blocks to read. In case that they are uncompressed, will almost fit the buffer.
    // Will keep the size under control in the output buffer. Use the block size
    // from the ZSO header, not the CLI `--block-size`. At least one block per
    // message, or the reader would loop forever.
    let queue_max_blocks: usize = (QUEUE_TRANSFER_SIZE / block_size as usize).max(1);

    // Stored blocks are padded with zeroes up to this alignment.
    let alignment = 1usize.checked_shl(pos_shift as u32).ok_or_else(|| {
        anyhow::anyhow!("Invalid position shift in the ZSO header: {}", pos_shift)
    })?;

    // Using sync_channel to limit the number of items
    // Threads will wait until there's space on the queue.
    let (tx_in, rx_in) = crossbeam_channel::bounded::<OutputChunk>(config.queue_size);
    let (tx_out, rx_out) = crossbeam_channel::bounded::<OutputChunk>(config.queue_size);

    // `Receiver` is cloned into a shared `Arc` so all workers can pull from it
    // without a mutex (crossbeam is MPMC).
    let shared_rx_in = Arc::new(rx_in);

    // Initialize the workers (compression threads)
    debug!("Initializing the workers");
    let mut workers: Vec<Result<thread::JoinHandle<()>, std::io::Error>> = Vec::new();

    for i in 0..config.threads {
        let rx = Arc::clone(&shared_rx_in);
        let tx = tx_out.clone();
        // Clone the kill_switch
        let worker_kill_switch = kill_switch.clone();
        // Share progress counters
        let progress = progress.clone();

        debug!("Spawning the new thread");
        let worker: Result<thread::JoinHandle<()>, std::io::Error> = thread::Builder::new()
            .name(format!("Worker-{}", i))
            .spawn(move || {
                crate::block_sigint_in_thread();
                // Thread worker
                debug!("Worker thread started");
                debug!("Creating the decompression buffer with a size of {}", block_size);
                let mut decomp_buffer = vec![0u8; block_size as usize];

                loop {
                    // If the kill_switch was activated, break the loop
                    if worker_kill_switch.load(Ordering::SeqCst) {
                        debug!("Kill switch activated. Returning...");
                        return;
                    }

                    // Pull a block from the shared receiver.
                    debug!("Getting a new rx message");
                    let message = {
                        trace!("Pulling the rx queue message");
                        match rx.recv_timeout(Duration::from_millis(100)) {
                            Ok(message) => message,
                            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        }
                    };

                    debug!("Received a message. Processing...");
                    let blocks_number: usize = message.compressed.len();
                    debug!("Processing the block id {} with {} blocks", message.id, blocks_number);
                    let mut out_message = OutputChunk {
                        id: message.id,
                        start_block: message.start_block,
                        compressed: Vec::new(),
                        blocksize: Vec::new(),
                        // Decompressed data is never larger than the stored data.
                        data: Vec::with_capacity(message.data.len()),
                    };
                    let mut current_data_offset: usize = 0;

                    for i in 0..blocks_number {
                        trace!(
                            "Working on block {} with offset {} and size {}",
                            i, current_data_offset, message.blocksize[i]
                        );

                        let global_block = message.start_block + i;
                        let stored_size = message.blocksize[i] as usize;
                        let Some(data_end) = current_data_offset.checked_add(stored_size) else {
                            error!("Block {} has an invalid stored size", global_block);
                            worker_kill_switch.store(true, Ordering::SeqCst);
                            return;
                        };
                        if data_end > message.data.len() {
                            error!(
                                "Block {} exceeds the message data ({} > {})",
                                global_block,
                                data_end,
                                message.data.len()
                            );
                            worker_kill_switch.store(true, Ordering::SeqCst);
                            return;
                        }
                        let comp_data: &[u8] = &message.data[current_data_offset..data_end];

                        // The stored block may include alignment padding. The real
                        // uncompressed size is known from the original file size.
                        let expected_size =
                            expected_block_size(original_size, block_size, global_block);

                        if expected_size == 0 {
                            error!(
                                "Invalid block {}: the expected uncompressed size is zero",
                                global_block
                            );
                            worker_kill_switch.store(true, Ordering::SeqCst);
                            return;
                        }

                        if message.compressed[i] {
                            trace!("Decompressing using LZ4");
                            // The stored block may be padded with zeroes up to
                            // `alignment`; the padding is not part of the LZ4
                            // stream.
                            let max_padding = alignment.saturating_sub(1).min(stored_size);
                            match decompress_padded_block(
                                comp_data,
                                stored_size,
                                expected_size,
                                max_padding,
                                &mut decomp_buffer,
                            ) {
                                Some(decomp_size) => {
                                    trace!(
                                        "The block was decompressed successfully with a size of {}.",
                                        decomp_size
                                    );
                                    out_message
                                        .data
                                        .extend_from_slice(&decomp_buffer[..decomp_size]);
                                }
                                None => {
                                    error!(
                                        "Could not decompress block {} (stored size {}, expected {})",
                                        global_block, stored_size, expected_size
                                    );
                                    worker_kill_switch.store(true, Ordering::SeqCst);
                                    return;
                                }
                            }
                        } else {
                            trace!("Copying the uncompressed data");
                            if stored_size < expected_size {
                                error!(
                                    "Stored block {} is too small: {} < {}",
                                    global_block, stored_size, expected_size
                                );
                                worker_kill_switch.store(true, Ordering::SeqCst);
                                return;
                            }
                            out_message
                                .data
                                .extend_from_slice(&comp_data[..expected_size]);
                        }

                        // Update byte counters
                        progress.add_compressed(stored_size as u64);
                        progress.add_original(expected_size as u64);

                        // Update processed blocks counter
                        progress.inc_block();
                        current_data_offset = data_end;
                    }

                    debug!("Finished processing the block id {}. Sending to the output queue...", out_message.id);
                    match tx.send(out_message) {
                        Ok(_) => {}
                        Err(_) => {
                            error!("Writer channel disconnected. Aborting decompression");
                            worker_kill_switch.store(true, Ordering::SeqCst);
                            return;
                        }
                    }
                }
            });
        if let Err(e) = &worker {
            error!("There was an error creating worker {}: {}", i, e);
            kill_switch.store(true, Ordering::SeqCst);
            errors.push(format!("Error creating worker {i}: {e}"));
        }
        workers.push(worker);
    }

    // Drop our `Receiver` handle after spawning workers. Otherwise, if all
    // workers die, `tx_in.send` would still block (no `Receiver` dropped) and
    // `reader_thread.join()` would hang forever. Workers keep their `Arc`s.
    drop(shared_rx_in);

    // Drop the output queue. This will allow the writer to detect when there's no more data (workers will drop the tx_out too).
    drop(tx_out);

    // Clone the kill_switch
    let reader_kill_switch = Arc::clone(&kill_switch);
    // Initialize the reader thread
    let reader_thread = thread::Builder::new()
        .name("Reader".to_string())
        .spawn(move || {
            crate::block_sigint_in_thread();
            // Reader thread
            let mut current_block: usize = 0;
            let mut id = 0;
            // The number of blocks is equal to the index table entries minus 1
            // (the last one is the end of the last block, not a real block).
            let index_entries = index_table.len() - 1;

            while current_block < index_entries as usize {
                // If the kill_switch was activated, break the loop
                if reader_kill_switch.load(Ordering::SeqCst) {
                    debug!("Kill switch activated. Returning...");
                    return;
                }

                let readable_blocks = {
                    if (index_entries as usize - current_block) < queue_max_blocks {
                        index_entries as usize - current_block
                    } else {
                        queue_max_blocks
                    }
                };
                debug!("Number of blocks that can be read: {}", readable_blocks);

                // Read the max number of blocks that fits the buffers
                debug!(
                    "Reading the blocks {} to {}",
                    current_block,
                    current_block + readable_blocks
                );
                let starting_raw = entry_position(index_table[current_block], pos_shift);
                let ending_raw =
                    entry_position(index_table[current_block + readable_blocks], pos_shift);
                if ending_raw < starting_raw {
                    error!("Non-monotonic index table at block {}", current_block);
                    reader_kill_switch.store(true, Ordering::SeqCst);
                    return;
                }
                let Ok(starting_position) = usize::try_from(starting_raw) else {
                    error!(
                        "Block {} starts beyond usize on this platform",
                        current_block
                    );
                    reader_kill_switch.store(true, Ordering::SeqCst);
                    return;
                };
                let Ok(ending_position) = usize::try_from(ending_raw) else {
                    error!("Block {} ends beyond usize on this platform", current_block);
                    reader_kill_switch.store(true, Ordering::SeqCst);
                    return;
                };

                debug!("Starting position: {}", starting_position);
                debug!("Ending position: {}", ending_position);

                // Data to read
                let to_read = ending_position - starting_position;
                let mut data = vec![0; to_read];
                let mut cb_compressed: Vec<bool> = vec![false; readable_blocks];
                let mut cb_blocksize: Vec<u32> = vec![0; readable_blocks];

                debug!("Reading the block ID {} with a size of {}", id, to_read);
                if let Err(e) = input_file.read_exact(&mut data) {
                    error!("Error reading data from input file: {}", e);
                    reader_kill_switch.store(true, Ordering::SeqCst);
                    return;
                }

                debug!("Setting the block info (compression and blocksize)");
                for i in 0..readable_blocks {
                    // Set the compressed state
                    cb_compressed[i] =
                        (index_table[current_block + i] & INDEX_UNCOMPRESSED_FLAG) == 0;

                    // Calculate the block size
                    let start_offset_raw =
                        entry_position(index_table[current_block + i], pos_shift);
                    let end_offset_raw =
                        entry_position(index_table[current_block + i + 1], pos_shift);
                    cb_blocksize[i] = match u32::try_from(end_offset_raw - start_offset_raw) {
                        Ok(size) => size,
                        Err(_) => {
                            error!(
                                "Stored block {} is too large for the ZSO index",
                                current_block + i
                            );
                            reader_kill_switch.store(true, Ordering::SeqCst);
                            return;
                        }
                    };
                }

                // Send to the input channel with better error handling
                debug!("Sending the block ID {} to the workers", id);
                match tx_in.send(OutputChunk {
                    id,
                    start_block: current_block,
                    compressed: cb_compressed,
                    blocksize: cb_blocksize,
                    data,
                }) {
                    Ok(_) => {
                        id += 1;
                        current_block += readable_blocks;
                    }
                    Err(_) => {
                        error!("Workers channel disconnected. Workers may have panicked.");
                        reader_kill_switch.store(true, Ordering::SeqCst);
                        return;
                    }
                }
            }
        });

    // Clone the kill_switch
    let writer_kill_switch = Arc::clone(&kill_switch);
    // Initialize the writer
    let writer_thread = thread::Builder::new()
        .name("Writer".to_string())
        .spawn(move || {
            crate::block_sigint_in_thread();
            // Variable to keep the blocks order
            let mut expected_id = 0;
            // Out-of-order blocks keyed by real ID (see compressor): a ring
            // buffer indexed by `id % queue_size` can overwrite a live block.
            let mut out_of_order_buffer: HashMap<usize, OutputChunk> = HashMap::new();

            // The loop works until all the workers tx_out are closed, pausing when there is no data.
            loop {
                // If the kill_switch was activated, break the loop
                if writer_kill_switch.load(Ordering::SeqCst) {
                    debug!("Kill switch activated. Returning...");
                    break;
                }

                match rx_out.recv_timeout(Duration::from_millis(500)) {
                    Ok(block) => {
                        // Check if the received block is the expected one
                        if block.id == expected_id {
                            debug!(
                                "Writing {} bytes from the block {} from queue",
                                block.data.len(),
                                expected_id
                            );
                            // If the order matches then write it to the file
                            if let Err(e) = output_file.write_all(&block.data) {
                                error!("Error writing block {} to output file: {}", expected_id, e);
                                writer_kill_switch.store(true, Ordering::SeqCst);
                                return;
                            }
                            expected_id += 1;

                            // Check if the next blocks are in the ordering buffer
                            while let Some(buffered_data) = out_of_order_buffer.remove(&expected_id)
                            {
                                debug!(
                                    "Writing {} bytes from the block {} from the buffer",
                                    buffered_data.data.len(),
                                    expected_id
                                );
                                // If the next block was waiting in the buffer, then write it into the file
                                if let Err(e) = output_file.write_all(&buffered_data.data) {
                                    error!(
                                        "Error writing buffered block {} to output file: {}",
                                        expected_id, e
                                    );
                                    writer_kill_switch.store(true, Ordering::SeqCst);
                                    return;
                                }
                                expected_id += 1;
                            }
                        } else {
                            debug!(
                                "The received block ({}) was not expected right now (expected: {})",
                                block.id, expected_id
                            );
                            // If the block does not match the expected block then store it in the ordering buffer.
                            let block_id = block.id;
                            out_of_order_buffer.insert(block_id, block);
                        }
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                        // Timeout occurred, loop will check kill_switch again
                        continue;
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                        // All workers have finished, channel is closed
                        debug!("Output channel closed. All workers finished processing.");
                        break;
                    }
                }
            }

            // Flush the output file to ensure all data is written to disk
            if let Err(e) = output_file.flush() {
                error!("Error flushing output file: {}", e);
                writer_kill_switch.store(true, Ordering::SeqCst);
            }
        });

    // Join EVERY handle, even if an earlier one failed, so no thread is left
    // detached waiting on a channel that will never be closed.
    match reader_thread {
        Ok(handle) => {
            if let Err(e) = handle.join() {
                errors.push(format!("Reader thread panicked: {e:?}"));
            }
        }
        Err(e) => errors.push(format!("Error creating reader thread: {e}")),
    }
    for (idx, worker) in workers.into_iter().enumerate() {
        match worker {
            Ok(handle) => {
                if let Err(e) = handle.join() {
                    errors.push(format!("Worker {} panicked: {e:?}", idx));
                }
            }
            Err(e) => errors.push(format!("Error creating worker {idx}: {e}")),
        }
    }
    match writer_thread {
        Ok(handle) => {
            if let Err(e) = handle.join() {
                errors.push(format!("Writer thread panicked: {e:?}"));
            }
        }
        Err(e) => errors.push(format!("Error creating writer thread: {e}")),
    }

    // Ensure the reporter thread is stopped on every exit path.
    let success = errors.is_empty() && !kill_switch.load(Ordering::SeqCst);
    progress_guard.stop(success);

    if !errors.is_empty() {
        return Err(anyhow::anyhow!(errors.join("; ")));
    }
    // Check if any thread failed during processing
    if kill_switch.load(Ordering::SeqCst) {
        return Err(anyhow::anyhow!(
            "Decompression failed due to an error in one of the worker threads"
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        decompress_padded_block, entry_position, expected_block_size, validate_index_table,
    };
    use crate::types::{INDEX_POSITION_MASK, INDEX_UNCOMPRESSED_FLAG};
    use lzzzz::{lz4, lz4_hc};

    #[test]
    fn entry_position_ignores_flag_and_keeps_u64() {
        assert_eq!(entry_position(32, 0), 32);
        assert_eq!(entry_position(32 | INDEX_UNCOMPRESSED_FLAG, 1), 64);
        assert_eq!(
            entry_position(INDEX_POSITION_MASK, 4),
            u64::from(INDEX_POSITION_MASK) << 4
        );
    }

    #[test]
    fn validates_uncompressed_entries_with_pos_shift() {
        // Bit 31 marks a stored (uncompressed) block; it is not part of the
        // position. Entries are shifted by 1, so a raw delta of 1024 means a
        // 2048-byte stored block.
        let table = [0x8000_0010u32, 0x8000_0410u32];
        validate_index_table(&table, 1, 2048).unwrap();

        // 2052 bytes is one byte over `block_size + alignment` (2048 + 2).
        let too_large = [0x8000_0010u32, 0x8000_0426u32];
        assert!(validate_index_table(&too_large, 1, 2048).is_err());
    }

    #[test]
    fn padding_candidates_only_include_trailing_zeroes() {
        assert_eq!(super::padding_candidates(&[1, 2, 3], 15), 0);
        assert_eq!(super::padding_candidates(&[1, 0, 0, 0], 15), 3);
        assert_eq!(super::padding_candidates(&[0; 20], 15), 15);
        assert_eq!(super::padding_candidates(&[0; 4], 2), 2);
    }

    #[test]
    fn decompresses_block_with_zero_padding() {
        let original = vec![0u8; 2048];
        let mut compressed = vec![0u8; lz4::max_compressed_size(original.len())];
        let compressed_size = lz4_hc::compress(&original, &mut compressed, 12).unwrap();
        assert!(compressed_size < original.len());

        // Pad the stored block like the compressor does.
        let alignment = 8;
        let padded_size = compressed_size.div_ceil(alignment) * alignment;
        compressed.resize(padded_size, 0);

        let mut buffer = vec![0u8; original.len()];
        let size = decompress_padded_block(
            &compressed,
            padded_size,
            original.len(),
            alignment - 1,
            &mut buffer,
        );

        assert_eq!(size, Some(original.len()));
        assert_eq!(buffer, original);
    }

    #[test]
    fn decompresses_block_without_padding() {
        let original: Vec<u8> = (0..2048).map(|i| (i % 251) as u8).collect();
        let mut compressed = vec![0u8; lz4::max_compressed_size(original.len())];
        let compressed_size = lz4_hc::compress(&original, &mut compressed, 12).unwrap();
        compressed.truncate(compressed_size);

        let mut buffer = vec![0u8; original.len()];
        let size =
            decompress_padded_block(&compressed, compressed_size, original.len(), 7, &mut buffer);

        assert_eq!(size, Some(original.len()));
        assert_eq!(buffer, original);
    }

    #[test]
    fn last_block_size_ignores_alignment_padding() {
        // 2,147,484,583 bytes with 2048-byte blocks. The last block holds 935
        // real bytes but is stored padded to the 2-byte alignment (936). The
        // decompressor must not emit the padding.
        let original_size = 2_147_484_583u64;
        let block_size = 2048u32;
        let last_block = original_size.div_ceil(block_size as u64) as usize - 1;

        assert_eq!(last_block, 1_048_576);
        assert_eq!(
            expected_block_size(original_size, block_size, last_block),
            935
        );
        assert_eq!(expected_block_size(original_size, block_size, 0), 2048);
        assert_eq!(
            expected_block_size(original_size, block_size, last_block + 1),
            0
        );
    }

    #[test]
    fn padded_block_decodes_exact_size() {
        let raw = vec![0x5a; 1024];
        let mut compressed = vec![0u8; lz4::max_compressed_size(raw.len())];
        let n = lz4::compress(&raw, &mut compressed, 1).unwrap();
        let mut buffer = vec![0u8; raw.len() + 1];
        assert_eq!(
            decompress_padded_block(&compressed[..n], n, raw.len(), 0, &mut buffer),
            Some(raw.len())
        );
        assert_eq!(&buffer[..raw.len()], &raw[..]);
    }

    #[test]
    fn overlong_lz4_stream_is_rejected() {
        // The stream expands to 2048 bytes while the header would claim 1024.
        let raw = vec![0u8; 2048];
        let mut compressed = vec![0u8; lz4::max_compressed_size(raw.len())];
        let n = lz4::compress(&raw, &mut compressed, 1).unwrap();
        let mut buffer = vec![0u8; 1025];
        assert_eq!(
            decompress_padded_block(&compressed[..n], n, 1024, 0, &mut buffer),
            None
        );
    }
}
