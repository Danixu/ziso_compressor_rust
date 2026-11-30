use super::config::CompressConfig;
use super::progress::ProgressGuard;
use super::types::{
    INDEX_POSITION_MASK, INDEX_UNCOMPRESSED_FLAG, InputChunk, OutputChunk, QUEUE_TRANSFER_SIZE,
    lz4_acceleration,
};
use super::utils::{padding_calculator, write_u32_table};
use log::{debug, error, info, trace};
use lzzzz::{lz4, lz4_hc};
use std::cmp;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

/// Builds a ZSO index entry. Bit 31 is the "stored uncompressed" flag, so a
/// shifted output position must never use it.
fn index_entry(position: u64, pos_shift: u8, uncompressed: bool) -> Option<u32> {
    let shifted = position >> pos_shift;
    let entry = u32::try_from(shifted).ok()?;
    if entry > INDEX_POSITION_MASK {
        return None;
    }
    Some(
        entry
            | if uncompressed {
                INDEX_UNCOMPRESSED_FLAG
            } else {
                0
            },
    )
}

fn padding_to_alignment(size: usize, alignment: usize) -> usize {
    (alignment - (size % alignment)) % alignment
}

/// Smallest `pos_shift` able to represent every *output* offset in the index.
/// The header, the index table and per-block alignment make the `.zso` larger
/// than the input; deriving the shift from the input alone can set bit 31 on
/// the last entries of a ~2 GiB incompressible file.
fn choose_pos_shift(original_size: u64, block_size: u32) -> anyhow::Result<u8> {
    let blocks = original_size.div_ceil(block_size as u64);
    for shift in 0..=4u8 {
        let alignment = 1u64 << shift;
        let Some(index_bytes) = blocks.checked_add(1).and_then(|n| n.checked_mul(4)) else {
            continue;
        };
        let Some(data_start) = index_bytes
            .checked_add(24)
            .and_then(|n| n.checked_add(alignment - 1))
            .map(|n| n & !(alignment - 1))
        else {
            continue;
        };
        let Some(padding_bound) = blocks.checked_mul(alignment - 1) else {
            continue;
        };
        let Some(max_end) = data_start
            .checked_add(original_size)
            .and_then(|n| n.checked_add(padding_bound))
        else {
            continue;
        };
        if (max_end >> shift) <= u64::from(INDEX_POSITION_MASK) {
            return Ok(shift);
        }
    }
    Err(anyhow::anyhow!(
        "Input size {} bytes is too large for the ZSO index",
        original_size
    ))
}

pub fn compressor(
    config: CompressConfig,
    input_file: File,
    output_file: File,
) -> anyhow::Result<()> {
    info!("The input file is a image file. Compressing...");

    let input_metadata = input_file
        .metadata()
        .map_err(|e| anyhow::Error::msg(format!("Error reading the input file metadata: {}", e)))?;

    let original_size = input_metadata.len();
    let mut input_file = BufReader::with_capacity(QUEUE_TRANSFER_SIZE, input_file);
    let mut output_file = BufWriter::with_capacity(QUEUE_TRANSFER_SIZE, output_file);

    debug!("Getting input metadata");

    // Reject empty input; never produce a 0-byte ZSO.
    if original_size == 0 {
        return Err(anyhow::anyhow!(
            "The input file is empty (0 bytes); nothing to compress."
        ));
    }

    // Calculate the number of blocks in the file. `block_size` is `u32`, but
    // `original_size` is `u64`; `div_ceil` on `u64`, then `usize::try_from`.
    // Never `original_size as usize` (truncates on 32-bit targets).
    let total_blocks_u64 = original_size.div_ceil(config.block_size as u64);
    let total_blocks: usize = usize::try_from(total_blocks_u64).map_err(|_| {
        anyhow::Error::msg(format!(
            "The input file is too large: {} blocks does not fit in usize on this platform",
            total_blocks_u64
        ))
    })?;
    debug!("Number of blocks: {:?}", total_blocks);
    debug!("Last block size: {:?}", {
        if (original_size % config.block_size as u64) == 0 {
            config.block_size as u64
        } else {
            original_size % config.block_size as u64
        }
    });

    // Index table
    trace!("Generating the index data");
    let mut index_table: Vec<u32> = vec![0; total_blocks + 1];

    // The position shift must account for the archive overhead, not just the
    // input size: output offsets include the header, the index table and the
    // alignment padding of every block.
    let pos_shift = choose_pos_shift(original_size, config.block_size)?;
    debug!("The index shifting will be {} for this iso", pos_shift);

    // Data block alignment variables
    let alignment = 1usize << pos_shift;
    debug!("The alignment will be {}", alignment);

    // Generate the ZSO header
    debug!("Generating the ZSO header");
    let mut header = [0u8; 24];
    header[0..4].copy_from_slice(b"ZISO"); // Magic string
    header[4..8].copy_from_slice(&24u32.to_le_bytes()); // Header size (always 24)
    header[8..16].copy_from_slice(&original_size.to_le_bytes()); // Original size without compress
    header[16..20].copy_from_slice(&config.block_size.to_le_bytes()); // Block size
    header[20] = 1; // Format version (v1)
    header[21] = pos_shift; // Index alignment
    // The 22th and 23th bytes are reserved
    trace!("ZSO Header {:?}", header);

    // Write the header
    debug!("Writing the ZSO header into the output file");
    output_file
        .write_all(&header)
        .map_err(|e| anyhow::Error::msg(format!("Error writing the ZSO header: {e}")))?;

    // Write the empty index to reserve the space
    debug!("Reserving the index data space in the output file");
    output_file
        .seek(SeekFrom::Current(
            i64::try_from(
                total_blocks
                    .checked_add(1)
                    .and_then(|n| n.checked_mul(4))
                    .ok_or_else(|| anyhow::anyhow!("Index table size overflow"))?,
            )
            .map_err(|_| anyhow::anyhow!("Index table size does not fit in i64"))?,
        ))
        .map_err(|e| {
            anyhow::Error::msg(format!("Error reserving the output index space: {}", e))
        })?;

    // Align the file to the pos_shift
    debug!("Aligning the file to the nearest indexable position");
    let output_current_pos = output_file.stream_position().map_err(|e| {
        anyhow::Error::msg(format!(
            "There was an error getting the output file position: {}",
            e
        ))
    })?;

    let padded_pos = padding_calculator(pos_shift, output_current_pos);
    if padded_pos != output_current_pos {
        debug!(
            "Padding the output file with {} bytes",
            padded_pos - output_current_pos
        );
        output_file
            .seek(SeekFrom::Start(padded_pos))
            .map_err(|e| anyhow::Error::msg(format!("Error aligning the output file: {}", e)))?;
    }

    // A way to stop all the threads if any of them has failed
    let kill_switch = Arc::new(AtomicBool::new(false));
    // Spawn/join failures are collected instead of returning early: every
    // successfully spawned handle must be joined before leaving.
    let mut errors: Vec<String> = Vec::new();

    // Shared progress reporter (single implementation; see `progress.rs`).
    let progress_guard = ProgressGuard::spawn(total_blocks, config.quiet).map_err(|e| {
        kill_switch.store(true, Ordering::SeqCst);
        anyhow::Error::msg(format!(
            "There was an error creating the reporter thread: {e}"
        ))
    })?;
    let progress = progress_guard.progress();

    // We get the real number of bytes to read. In case that the block_size is modified, it can differ from the QUEUE_TRANSFER_SIZE.
    // 1MB / 2KB = 512, but 1MB / 3KB = 341,33333... and partial blocks must not be read.
    let queue_real_size: usize =
        QUEUE_TRANSFER_SIZE - (QUEUE_TRANSFER_SIZE % config.block_size as usize);

    // Using sync_channel to limit the number of items
    // Threads will wait until there's space on the queue.
    let (tx_in, rx_in) = crossbeam_channel::bounded::<InputChunk>(config.queue_size);
    let (tx_out, rx_out) = crossbeam_channel::bounded::<OutputChunk>(config.queue_size);

    // `Receiver` is cloned into a shared `Arc` so all workers can pull from it
    // without a mutex (crossbeam is MPMC).
    let shared_rx_in = Arc::new(rx_in);

    // Map compression level (1-12) to LZ4 acceleration 1..=LZ4_MAX_ACCELERATION
    let lz4_acceleration = lz4_acceleration(config.level);
    debug!("LZ4 acceleration set to {}", lz4_acceleration);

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
                let mut comp_buffer = vec![0u8; lz4::max_compressed_size(config.block_size as usize)];

                loop {
                    // If the kill_switch was activated, break the loop
                    if worker_kill_switch.load(Ordering::SeqCst) {
                        debug!("Kill switch activated. Returning...");
                        return;
                    }

                    // Pull the next block from the shared input queue.
                    debug!("Getting a new rx message");
                    let message_opt = {
                        trace!("Pulling the rx queue message");
                        match rx.recv_timeout(Duration::from_millis(100)) {
                            Ok(message) => Some(message),
                            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => None,
                        }
                    };

                    match message_opt {
                        Some(message) => {
                            debug!("Received a message. Processing...");

                            // Determine the number of received blocks
                            let blocks_number: usize = message.data.len().div_ceil(config.block_size as usize);

                            // Processing the data block by block
                            debug!("Processing {} blocks", blocks_number);
                            // Each block can grow by at most `alignment - 1`
                            // padding bytes. Reserve that up front so the
                            // per-block `resize` never reallocates the ~2 MiB
                            // buffer. (No buffer pool: it was benchmarked and
                            // rejected in an earlier audit.)
                            let output_capacity = queue_real_size
                                .saturating_add(blocks_number.saturating_mul(alignment - 1));
                            let mut out_message = OutputChunk {
                                id: message.id,
                                start_block: 0,
                                compressed: vec![false; blocks_number],
                                blocksize: vec![0; blocks_number],
                                data: Vec::with_capacity(output_capacity),
                            };
                            for i in 0..blocks_number {
                                trace!("Working on block {}", i);
                                // Reference the block
                                let current_block_size = if i == blocks_number - 1 {
                                    // The last block can be smaller than the block size, so we need to calculate the real size.
                                    message.data.len() - (i * config.block_size as usize)
                                } else {
                                    config.block_size as usize
                                };
                                let raw_block: &[u8] = &message.data[(i * config.block_size as usize)
                                    ..((i * config.block_size as usize) + current_block_size)];

                                // Compress the block
                                let res = if config.disable_hc {
                                    trace!("Compressing using LZ4");
                                    lz4::compress(raw_block, &mut comp_buffer, lz4_acceleration)
                                } else {
                                    trace!("Compressing using LZ4HC");
                                    lz4_hc::compress(raw_block, &mut comp_buffer, config.level)
                                };

                                match res {
                                    Ok(comp_size) => {
                                        // Compare the bytes actually written, including alignment
                                        // padding, and require the configured minimum saving.
                                        let raw_len = raw_block.len();
                                        let raw_stored_size = raw_len + padding_to_alignment(raw_len, alignment);
                                        let comp_stored_size =
                                            comp_size + padding_to_alignment(comp_size, alignment);
                                        let worth_compressing = config
                                            .min_savings
                                            .is_met(raw_stored_size, comp_stored_size);

                                        if worth_compressing {
                                            // Extend the message block data with the buffer data
                                            trace!("Compressed from {} to {} bytes", raw_len, comp_size);
                                            out_message
                                                .data
                                                .extend_from_slice(&comp_buffer[..comp_size]);
                                            // Setting the block as compressed and storing the final size.
                                            out_message.compressed[i] = true;
                                            out_message.blocksize[i] = comp_size as u32;
                                        } else {
                                            // Use the original data and set the size to the original one
                                            trace!(
                                                "Data was not compressed because stored size {} does not meet minimum savings vs original {}",
                                                comp_stored_size,
                                                raw_stored_size
                                            );
                                            out_message.data.extend_from_slice(raw_block);
                                            // Setting the block as non compressed and storing the real size.
                                            out_message.compressed[i] = false;
                                            out_message.blocksize[i] = raw_len as u32;
                                        }
                                    }

                                    Err(reason) => {
                                        error!("There was an error compressing the block: {:?}", reason);
                                        worker_kill_switch.store(true, Ordering::SeqCst);
                                        return;
                                    }
                                }

                                // Time to fix the data block to ensure that matches the alignment.
                                // Calculate the alignment using the data size
                                let padding_needed =
                                    (alignment - (out_message.blocksize[i] as usize % alignment)) % alignment;

                                // If the data does not match the required position, pad the data with zeroes and correct the size.
                                if padding_needed > 0 {
                                    trace!("Padding the block with {} bytes", padding_needed);
                                    out_message.blocksize[i] += padding_needed as u32;
                                    let data_size = out_message.data.len() + padding_needed;
                                    out_message
                                        .data
                                        .resize(data_size, 0);
                                }

                                // Update byte counters for compression ratio
                                progress.add_original(current_block_size as u64);
                                progress.add_compressed(out_message.blocksize[i] as u64);

                                // Update processed blocks counter
                                progress.inc_block();
                            }

                            debug!("Finished processing the block {} with a size {}. Sending to the output queue...", out_message.id, out_message.data.len());

                            // Send the compressed data to the output queue to be processed by the writer.
                            let sent = tx.send(out_message);
                            if sent.is_err() {
                                error!(
                                    "There was an error sending the processed data to the writer"
                                );
                                worker_kill_switch.store(true, Ordering::SeqCst);
                                return;
                            }
                        }
                        None => {
                            debug!(
                                "There are no more messages in the queue. Closing the thread..."
                            );
                            break; // The reading channel was closed so the worker stops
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
            // Use the single length snapshot taken before the threads started.
            // Re-statting here could read a different size if the file grew or
            // shrank concurrently and produce an invalid archive.
            let file_size = original_size;
            debug!("Total input file size: {} bytes", file_size);
            let mut read_bytes_left = file_size;
            let mut id = 0;

            while read_bytes_left > 0 {
                // If the kill_switch was activated, break the loop
                if reader_kill_switch.load(Ordering::SeqCst) {
                    debug!("Kill switch activated. Returning...");
                    return;
                }

                let remaining = usize::try_from(read_bytes_left).unwrap_or(usize::MAX);
                let to_read: usize = cmp::min(remaining, queue_real_size);
                let mut data = vec![0; to_read];

                debug!("Reading the {} block with a size of {}", id, to_read);
                if let Err(e) = input_file.read_exact(&mut data) {
                    error!("Error reading data from input file: {}", e);
                    reader_kill_switch.store(true, Ordering::SeqCst);
                    return;
                }

                // Send to the input channel
                if let Err(e) = tx_in.send(InputChunk { id, data }) {
                    error!("Error sending data to workers: {}", e);
                    reader_kill_switch.store(true, Ordering::SeqCst);
                    return;
                }

                id += 1;
                let current_pos = input_file.stream_position();
                match current_pos {
                    Ok(position) => read_bytes_left = file_size - position,
                    Err(value) => {
                        error!(
                            "There was an error reading the input file position{:?}",
                            value
                        );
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
            // Out-of-order blocks, keyed by their real ID. A `Vec` indexed by
            // `id % queue_size` is NOT safe: with several workers the ID window
            // can be wider than `queue_size`, so two live blocks may share a
            // slot and one gets silently overwritten (corrupt output).
            let mut out_of_order_buffer: HashMap<usize, OutputChunk> = HashMap::new();

            // Variable to know the current header position
            let mut index_pos = 0;
            let Ok(mut outfile_current_pos) = output_file.stream_position() else {
                error!("There was an error getting the output position");
                writer_kill_switch.store(true, Ordering::SeqCst);
                return;
            };

            // The loop works until all the workers tx_out are closed, pausing when there is no data.
            loop {
                // If the kill_switch was activated, break the loop
                if writer_kill_switch.load(Ordering::SeqCst) {
                    debug!("Kill switch activated. Returning...");
                    break;
                }

                match rx_out.recv_timeout(Duration::from_millis(100)) {
                    Ok(block) => {
                        // Check if the received block is the expected one
                        if block.id == expected_id {
                            debug!("Writing the block {} from queue with size {}", expected_id, block.data.len());
                            // If the order matches then write it to the file
                            if let Err(e) = output_file.write_all(&block.data) {
                                error!("Error writing block {} to output file: {}", expected_id, e);
                                writer_kill_switch.store(true, Ordering::SeqCst);
                                return;
                            }
                            expected_id += 1;

                            // Also write the index table data
                            for i in 0..block.blocksize.len() {
                                trace!("Generating the index entry {}", index_pos);
                                // Set the position in the index
                                let Some(entry) =
                                    index_entry(outfile_current_pos, pos_shift, !block.compressed[i])
                                else {
                                    error!("Output position {} is too large for the ZSO index", outfile_current_pos);
                                    writer_kill_switch.store(true, Ordering::SeqCst);
                                    return;
                                };
                                index_table[index_pos] = entry;
                                // Update the current position with the new one
                                outfile_current_pos += block.blocksize[i] as u64;

                                trace!("Added a block of size {} to the output file. Current position is {}", block.blocksize[i], outfile_current_pos);
                                trace!("Current index entry {}: {:08X}", index_pos, index_table[index_pos]);

                                index_pos += 1;
                            }

                            // Check if the next blocks are in the ordering buffer
                            while let Some(buffered_data) = out_of_order_buffer.remove(&expected_id)
                            {
                                debug!("Writing the block {} from the buffer with size {}", expected_id, buffered_data.data.len());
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

                                // Also write the index table data
                                for i in 0..buffered_data.blocksize.len() {
                                    trace!("Generating the index entry {}", index_pos);
                                    // Set the position in the index
                                    let Some(entry) = index_entry(
                                        outfile_current_pos,
                                        pos_shift,
                                        !buffered_data.compressed[i],
                                    ) else {
                                        error!("Output position {} is too large for the ZSO index", outfile_current_pos);
                                        writer_kill_switch.store(true, Ordering::SeqCst);
                                        return;
                                    };
                                    index_table[index_pos] = entry;
                                    // Update the current position with the new one
                                    outfile_current_pos += buffered_data.blocksize[i] as u64;

                                    trace!("Added a block of size {} to the output file. Current position is {}", buffered_data.blocksize[i], outfile_current_pos);
                                    trace!("Current index entry {}: {:08X}", index_pos, index_table[index_pos]);

                                    index_pos += 1;
                                }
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
                        // Timeout occurred, continue checking for kill_switch
                        continue;
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                        // All workers have finished, channel is closed
                        debug!("Output channel closed. All workers finished processing.");
                        break;
                    }
                }
            }

            if index_pos != total_blocks {
                error!(
                    "Index table has {} entries, expected {}",
                    index_pos, total_blocks
                );
                writer_kill_switch.store(true, Ordering::SeqCst);
                return;
            }

            // Set the last block position as EOF
            let Some(entry) = index_entry(outfile_current_pos, pos_shift, false) else {
                error!("Output position {} is too large for the ZSO index", outfile_current_pos);
                writer_kill_switch.store(true, Ordering::SeqCst);
                return;
            };
            index_table[index_pos] = entry;

            // Rewind to the index position
            if let Err(e) = output_file.seek(SeekFrom::Start(24)) {
                error!("There was an error rewinding to the index position: {}", e);
                writer_kill_switch.store(true, Ordering::SeqCst);
                return;
            }

            // Write the new index incrementally: no full-size `Vec<u8>`
            // duplicate of the `Vec<u32>` table.
            if let Err(e) = write_u32_table(&mut output_file, &index_table) {
                error!("Error writing index table: {}", e);
                writer_kill_switch.store(true, Ordering::SeqCst);
                return;
            }

            // HDL Fix: Add padding at the end of the file if enabled and necessary.
            // The index was just written at offset 24, so the stream is not at the
            // end of the data. Move to the real end of the data before padding.
            if config.hdl_fix {
                if let Err(e) = output_file.seek(SeekFrom::Start(outfile_current_pos)) {
                    error!("Error seeking to the end of the data for HDL Fix: {}", e);
                    writer_kill_switch.store(true, Ordering::SeqCst);
                    return;
                }

                let hdl_padding = (2048 - (outfile_current_pos % 2048)) % 2048;
                if hdl_padding > 0 {
                    debug!(
                        "HDL Fix: Adding {} bytes of padding to output file",
                        hdl_padding
                    );
                    let padding = vec![0u8; hdl_padding as usize];
                    if let Err(e) = output_file.write_all(&padding) {
                        error!("Error writing HDL Fix padding: {}", e);
                        writer_kill_switch.store(true, Ordering::SeqCst);
                        return;
                    }
                }
            }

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
            "Compression failed due to an error in one of the worker threads"
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{choose_pos_shift, index_entry};
    use crate::types::{INDEX_POSITION_MASK, INDEX_UNCOMPRESSED_FLAG};

    #[test]
    fn pos_shift_covers_index_overhead() {
        // Just under 2 GiB of incompressible data: the ~4 MB index table
        // pushes the output past 2 GiB, so shift 0 would corrupt the index.
        assert_eq!(choose_pos_shift(2_146_435_072, 2048).unwrap(), 1);
        assert_eq!(choose_pos_shift(1024, 2048).unwrap(), 0);
        assert_eq!(choose_pos_shift(3 * 1024 * 1024 * 1024, 2048).unwrap(), 1);
        assert_eq!(choose_pos_shift(10 * 1024 * 1024 * 1024, 2048).unwrap(), 3);
    }

    #[test]
    fn index_entry_never_uses_bit_31_as_position() {
        assert_eq!(index_entry(32, 0, false), Some(32));
        assert_eq!(index_entry(32, 0, true), Some(32 | INDEX_UNCOMPRESSED_FLAG));
        assert_eq!(
            index_entry(u64::from(INDEX_POSITION_MASK), 0, false),
            Some(INDEX_POSITION_MASK)
        );
        assert_eq!(
            index_entry(u64::from(INDEX_POSITION_MASK) + 1, 0, false),
            None
        );
        assert_eq!(index_entry(2_150_625_308, 0, true), None);
        let shifted = (2_150_625_308_u64 >> 1) as u32 | INDEX_UNCOMPRESSED_FLAG;
        assert_eq!(index_entry(2_150_625_308, 1, true), Some(shifted));
    }
}
