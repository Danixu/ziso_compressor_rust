use super::args::Args;
use super::types::{
    INDEX_POSITION_MASK, INDEX_UNCOMPRESSED_FLAG, MessageBlock, QUEUE_SIZE, QUEUE_TRANSFER_SIZE,
};
use super::utils::{padding_calculator, u8_from_disk_to_u32};
use log::{debug, error, info, trace};
use lzzzz::lz4;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self};
use std::time::Duration;

/// Decompresses a stored block that may be padded with zeroes up to the
/// alignment. `LZ4_decompress_safe_partial` needs the exact compressed size, so
/// try the possible sizes from the longest to the shortest.
fn decompress_padded_block(
    comp_data: &[u8],
    stored_size: usize,
    expected_size: usize,
    max_padding: usize,
    buffer: &mut [u8],
) -> Option<usize> {
    let max_padding = max_padding.min(stored_size);
    for padding in 0..=max_padding {
        let compressed_end = stored_size - padding;
        match lz4::decompress_partial(&comp_data[..compressed_end], buffer, expected_size) {
            Ok(size) if size == expected_size => return Some(size),
            _ => {}
        }
    }
    None
}

/// Returns the real (unpadded) size of a block. The stored block may include
/// alignment padding, so the size cannot be taken from the index alone.
fn expected_block_size(original_size: u64, block_size: u32, block_index: usize) -> usize {
    let block_offset = (block_index as u64).saturating_mul(block_size as u64);
    original_size
        .saturating_sub(block_offset)
        .min(block_size as u64) as usize
}

pub fn decompressor(args: Args, input_file: File, output_file: File) -> Result<(), String> {
    info!("The input file is a ZSO file. Decompressing...");

    let input_metadata = input_file
        .metadata()
        .map_err(|e| format!("Error reading the input file metadata: {}", e))?;

    let mut input_file = BufReader::new(input_file);
    let mut output_file = BufWriter::new(output_file);

    // Getting the header
    debug!("Reading the ZSO header");
    let mut header: [u8; 24] = [0; 24];
    input_file
        .read_exact(&mut header)
        .map_err(|e| format!("Cannot read the ZSO header: {}", e))?;
    trace!("ZSO header: {:?}", &header);
    // Check the magic string
    if &header[0..4] != b"ZISO" {
        return Err("The input file is not a valid ZSO file (invalid magic string)".to_string());
    }

    // Header validation (ZSO v1).
    let header_size = u32::from_le_bytes(
        header[4..8]
            .try_into()
            .map_err(|_| "Invalid ZSO header".to_string())?,
    );
    if header_size != 24 {
        return Err(format!(
            "Invalid ZSO header size: expected 24, got {}",
            header_size
        ));
    }

    let version = header[20];
    if version != 1 {
        return Err(format!(
            "Unsupported ZSO format version: expected 1, got {}",
            version
        ));
    }

    // Get the original file size, block size and alignment
    let original_size = u64::from_le_bytes(
        header[8..16]
            .try_into()
            .map_err(|_| "Invalid ZSO header".to_string())?,
    );
    let block_size = u32::from_le_bytes(
        header[16..20]
            .try_into()
            .map_err(|_| "Invalid ZSO header".to_string())?,
    );
    let pos_shift = header[21];
    debug!("Original size: {}", original_size);
    debug!("Block size: {}", block_size);
    debug!("Position shift: {}", pos_shift);

    // `block_size == 0` would cause a division by zero; `pos_shift > 4` is not
    // valid for ZSO v1 and would make shifts/alignment invalid.
    if block_size == 0 {
        return Err("Invalid ZSO block size: 0".to_string());
    }
    if pos_shift > 4 {
        return Err(format!("Invalid ZSO position shift: {}", pos_shift));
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
        .ok_or_else(|| "Invalid ZSO index table size".to_string())?;
    if 24u64
        .checked_add(index_table_raw_size as u64)
        .map(|end| end > real_file_size)
        .unwrap_or(true)
    {
        return Err(format!(
            "Index table does not fit in the file: {} index bytes + 24 header > {} file size",
            index_table_raw_size, real_file_size
        ));
    }

    let mut index_table_bytes = vec![0u8; index_table_raw_size];
    input_file
        .read_exact(&mut index_table_bytes)
        .map_err(|e| format!("Cannot read the index table: {}", e))?;

    let index_table: Vec<u32> = u8_from_disk_to_u32(&index_table_bytes);
    if index_table.is_empty() {
        return Err("Index table is empty".to_string());
    }

    // Index integrity: entries are monotonic positions (`pos >> pos_shift`,
    // bit 31 = uncompressed), stored sizes are `end - start`, and a stored
    // block is at most `block_size` plus alignment padding.
    {
        let alignment = 1u64 << pos_shift;
        for window in index_table.windows(2) {
            let start = (window[0] & INDEX_POSITION_MASK) as u64;
            let end = (window[1] & INDEX_POSITION_MASK) as u64;
            if end < start {
                return Err(format!("Non-monotonic index table: {} then {}", start, end));
            }
            let stored_size = (end - start) << pos_shift;
            if stored_size > block_size as u64 + alignment {
                return Err(format!(
                    "Invalid index table: block stored size {} exceeds block_size {} + alignment {}",
                    stored_size, block_size, alignment
                ));
            }
        }
    }

    // Verify the index table integrity
    debug!("Verifying the index table integrity");
    let mut current_pos = input_file
        .stream_position()
        .map_err(|e| format!("Cannot get the current position in the input file: {}", e))?;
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

    let first_block_position = index_table[0] & INDEX_POSITION_MASK;
    if first_block_position != (current_pos >> pos_shift) as u32 {
        return Err(format!(
            "The first entry of the index table must match the compressed data start position: {}",
            (current_pos >> pos_shift) as u32
        ));
    } else {
        let index_calculated_size =
            ((index_table[index_table.len() - 1] & INDEX_POSITION_MASK) as u64) << pos_shift;
        let rounded_size = ((index_calculated_size + 2047) / 2048) * 2048;

        if real_file_size != index_calculated_size && real_file_size != rounded_size {
            return Err(format!(
                "The file size doesn't matches the expected size in the index table: must be ({}) or the HDL fix size ({}): got {}",
                index_calculated_size, rounded_size, real_file_size
            ));
        }
    }

    // Skip the alignment padding between the index table and the compressed
    // data. The compressor leaves a hole of up to `(1 << pos_shift) - 1` bytes
    // there; without this seek every read starts too early and all blocks are
    // misaligned.
    input_file
        .seek(SeekFrom::Start(current_pos))
        .map_err(|e| format!("Cannot seek to the compressed data start: {}", e))?;

    // A way to stop all the threads if any of them has failed
    let kill_switch = Arc::new(AtomicBool::new(false));

    // Contador de bloques procesados para el progreso
    let processed_blocks = Arc::new(AtomicUsize::new(0));
    // Contadores de bytes para calcular el ratio de compresión
    let compressed_bytes = Arc::new(AtomicU64::new(0));
    let original_bytes = Arc::new(AtomicU64::new(0));
    // Kill switch para el hilo de reporte
    let reporter_kill_switch = Arc::new(AtomicBool::new(false));

    // Hilo para reportar el progreso
    let reporter_processed_blocks = Arc::clone(&processed_blocks);
    let reporter_compressed_bytes = Arc::clone(&compressed_bytes);
    let reporter_original_bytes = Arc::clone(&original_bytes);
    let reporter_total_blocks = (index_table.len() - 1) as usize;
    let reporter_kill_switch_clone = Arc::clone(&reporter_kill_switch);
    let reporter_thread = thread::Builder::new()
        .name("Reporter".to_string())
        .spawn(move || {
            let mut last_percentage = 0;
            loop {
                if reporter_kill_switch_clone.load(Ordering::Relaxed) {
                    // Asegurarse de que se imprima el 100% antes de terminar
                    let final_comp = reporter_compressed_bytes.load(Ordering::Relaxed);
                    let final_orig = reporter_original_bytes.load(Ordering::Relaxed);
                    let ratio = if final_comp > 0 {
                        (final_comp as f64 / final_orig as f64) * 100.0
                    } else {
                        0.0
                    };
                    print!("\rProcessed: 100% | Compression ratio: {:.2}%", ratio);
                    std::io::Write::flush(&mut std::io::stdout()).unwrap();
                    println!(); // Nueva línea al final
                    break;
                }
                let current_processed = reporter_processed_blocks.load(Ordering::Relaxed);
                let percentage = if current_processed >= reporter_total_blocks {
                    100
                } else {
                    (current_processed * 100) / reporter_total_blocks
                };

                let comp = reporter_compressed_bytes.load(Ordering::Relaxed);
                let orig = reporter_original_bytes.load(Ordering::Relaxed);
                let ratio = if comp > 0 {
                    (comp as f64 / orig as f64) * 100.0
                } else {
                    0.0
                };

                if percentage > last_percentage {
                    print!(
                        "\rProcessed: {}% | Compression ratio: {:.2}%",
                        percentage, ratio
                    );
                    std::io::Write::flush(&mut std::io::stdout()).unwrap();
                    last_percentage = percentage;
                }

                thread::sleep(Duration::from_millis(100));
            }
        })
        .map_err(|e| {
            kill_switch.store(true, Ordering::Relaxed);
            format!("There was an error creating the reporter thread: {e}")
        })?;

    // We get the max number of blocks to read. In case that they are uncompressed, will almost fit the buffer.
    // Will keep the size under control in the output buffer. Use the block size
    // from the ZSO header, not the CLI `--block-size`. At least one block per
    // message, or the reader would loop forever.
    let queue_max_blocks: usize = (QUEUE_TRANSFER_SIZE / block_size as usize).max(1);

    // Stored blocks are padded with zeroes up to this alignment.
    let alignment = 1usize
        .checked_shl(pos_shift as u32)
        .ok_or_else(|| format!("Invalid position shift in the ZSO header: {}", pos_shift))?;

    // Using sync_channel to limit the number of items
    // Threads will wait until there's space on the queue.
    let (tx_in, rx_in) = mpsc::sync_channel::<MessageBlock>(QUEUE_SIZE);
    let (tx_out, rx_out) = mpsc::sync_channel::<MessageBlock>(QUEUE_SIZE);

    // Protect the rx_in with a mutex to allow multiple workers to read from it.
    // Arc (Atomic Reference Counting) allows to share it between threads securely.
    let shared_rx_in = Arc::new(Mutex::new(rx_in));

    // Initialize the workers (compression threads)
    debug!("Initializing the workers");
    let mut workers = vec![];

    for i in 0..args.threads {
        let rx = Arc::clone(&shared_rx_in);
        let tx = tx_out.clone();
        // Clone the kill_switch
        let worker_kill_switch = kill_switch.clone();
        // Clone the processed_blocks counter
        let worker_processed_blocks = Arc::clone(&processed_blocks);
        // Clone the byte counters for compression ratio
        let worker_compressed_bytes = Arc::clone(&compressed_bytes);
        let worker_original_bytes = Arc::clone(&original_bytes);

        debug!("Spawning the new thread");
        let worker: Result<thread::JoinHandle<()>, std::io::Error> = thread::Builder::new()
            .name(format!("Worker-{}", i))
            .spawn(move || {
                // Thread worker
                debug!("Worker thread started");
                debug!("Creating the decompression buffer with a size of {}", block_size);
                let mut decomp_buffer = vec![0u8; block_size as usize];

                loop {
                    // If the kill_switch was activated, break the loop
                    if worker_kill_switch.load(Ordering::Relaxed) {
                        debug!("Kill switch activated. Returning...");
                        return;
                    }

                    // Pull a block from the shared receiver.
                    debug!("Getting a new rx message");
                    let message = {
                        trace!("Getting the rx lock");
                        let lock = rx.lock().unwrap();
                        trace!("Pulling the rx queue message");
                        match lock.recv_timeout(Duration::from_millis(100)) {
                            Ok(message) => message,
                            Err(mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    };

                    debug!("Received a message. Processing...");
                    let blocks_number: usize = message.compressed.len();
                    debug!("Processing the block id {} with {} blocks", message.id, blocks_number);
                    let mut out_message = MessageBlock {
                        id: message.id,
                        start_block: message.start_block,
                        compressed: Vec::new(),
                        blocksize: Vec::new(),
                        data: Vec::new(),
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
                            worker_kill_switch.store(true, Ordering::Release);
                            return;
                        };
                        if data_end > message.data.len() {
                            error!(
                                "Block {} exceeds the message data ({} > {})",
                                global_block,
                                data_end,
                                message.data.len()
                            );
                            worker_kill_switch.store(true, Ordering::Release);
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
                            worker_kill_switch.store(true, Ordering::Release);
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
                                    worker_kill_switch.store(true, Ordering::Release);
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
                                worker_kill_switch.store(true, Ordering::Release);
                                return;
                            }
                            out_message
                                .data
                                .extend_from_slice(&comp_data[..expected_size]);
                        }

                        // Update byte counters
                        worker_compressed_bytes.fetch_add(stored_size as u64, Ordering::Relaxed);
                        worker_original_bytes.fetch_add(expected_size as u64, Ordering::Relaxed);

                        // Update processed blocks counter
                        worker_processed_blocks.fetch_add(1, Ordering::Relaxed);
                        current_data_offset = data_end;
                    }

                    debug!("Finished processing the block id {}. Sending to the output queue...", out_message.id);
                    match tx.send(out_message) {
                        Ok(_) => {}
                        Err(_) => {
                            error!("Writer channel disconnected. Aborting decompression");
                            worker_kill_switch.store(true, Ordering::Release);
                            return;
                        }
                    }
                }
            });
        let worker = worker.map_err(|e| {
            kill_switch.store(true, Ordering::Relaxed);
            format!("There was an error creating the workers threads: {e}")
        })?;
        workers.push(worker);
    }

    // Drop the output queue. This will allow the writer to detect when there's no more data (workers will drop the tx_out too).
    drop(tx_out);

    // Clone the kill_switch
    let reader_kill_switch = Arc::clone(&kill_switch);
    // Initialize the reader thread
    let reader_thread = thread::Builder::new()
        .name("Reader".to_string())
        .spawn(move || {
            // Reader thread
            let mut current_block: usize = 0;
            let mut id = 0;
            // The number of blocks is equal to the index table entries minus 1
            // (the last one is the end of the last block, not a real block).
            let index_entries = index_table.len() - 1;

            while current_block < index_entries as usize {
                // If the kill_switch was activated, break the loop
                if reader_kill_switch.load(Ordering::Relaxed) {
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
                debug!("Number of blocks that can be readed: {}", readable_blocks);

                // Read the max number of blocks that fits the buffers
                debug!(
                    "Reading the blocks {} to {}",
                    current_block,
                    current_block + readable_blocks
                );
                let starting_position =
                    ((index_table[current_block] & INDEX_POSITION_MASK) as usize) << pos_shift;
                let ending_position = ((index_table[current_block + readable_blocks]
                    & INDEX_POSITION_MASK) as usize)
                    << pos_shift;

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
                    reader_kill_switch.store(true, Ordering::Relaxed);
                    return;
                }

                debug!("Setting the block info (compression and blocksize)");
                for i in 0..readable_blocks {
                    // Set the compressed state
                    cb_compressed[i] =
                        (index_table[current_block + i] & INDEX_UNCOMPRESSED_FLAG) == 0;

                    // Calculate the block size
                    let start_offset_raw: u64 =
                        ((index_table[current_block + i] & INDEX_POSITION_MASK) as u64)
                            << pos_shift;
                    let end_offset_raw: u64 =
                        ((index_table[current_block + i + 1] & INDEX_POSITION_MASK) as u64)
                            << pos_shift;
                    cb_blocksize[i] = (end_offset_raw - start_offset_raw) as u32;
                }

                // Send to the input channel with better error handling
                debug!("Sending the block ID {} to the workers", id);
                match tx_in.send(MessageBlock {
                    id: id,
                    start_block: current_block,
                    compressed: cb_compressed,
                    blocksize: cb_blocksize,
                    data: data,
                }) {
                    Ok(_) => {
                        id += 1;
                        current_block += readable_blocks;
                    }
                    Err(_) => {
                        error!("Workers channel disconnected. Workers may have panicked.");
                        reader_kill_switch.store(true, Ordering::Relaxed);
                        return;
                    }
                }
            }
        });

    // Clone the kill_switch
    let writer_kill_switch = Arc::clone(&kill_switch);
    // Initialize the writter
    let writer_thread = thread::Builder::new()
        .name("Writer".to_string())
        .spawn(move || {
            // Variable to keep the blocks order
            let mut expected_id = 0;
            // Temporal buffer for the block ordering
            let mut out_of_order_buffer: HashMap<usize, MessageBlock> = HashMap::new();

            // The loop works until all the workers tx_out are closed, pausing when there is no data.
            loop {
                // If the kill_switch was activated, break the loop
                if writer_kill_switch.load(Ordering::Relaxed) {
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
                                writer_kill_switch.store(true, Ordering::Release);
                                break;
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
                                    writer_kill_switch.store(true, Ordering::Release);
                                    return;
                                }
                                expected_id += 1;
                            }
                        } else {
                            debug!(
                                "The received block ({}) was not expected right now (expected: {})",
                                block.id, expected_id
                            );
                            // If the block doesn't matches the expected block then store it in the ordering buffer.
                            out_of_order_buffer.insert(block.id, block);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        // Timeout occurred, loop will check kill_switch again
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        // All workers have finished, channel is closed
                        debug!("Output channel closed. All workers finished processing.");
                        break;
                    }
                }
            }

            // Flush the output file to ensure all data is written to disk
            if let Err(e) = output_file.flush() {
                error!("Error flushing output file: {}", e);
                writer_kill_switch.store(true, Ordering::Release);
            }
        });

    let writer_thread = writer_thread.map_err(|e| {
        kill_switch.store(true, Ordering::Relaxed);
        format!("Error creating writer thread: {e}")
    })?;

    // Wait for every thread and then finalize the program
    // Wait for the reader thread to finish
    let reader_result = reader_thread
        .map_err(|e| {
            kill_switch.store(true, Ordering::Relaxed);
            format!("Error creating reader thread: {e}")
        })?
        .join()
        .map_err(|_| "Reader thread panicked".to_string());

    if reader_result.is_err() {
        kill_switch.store(true, Ordering::Release);
        return reader_result.map(|_| ());
    }

    debug!("Reader thread finished successfully");

    // Wait for all worker threads to finish
    for (idx, w) in workers.into_iter().enumerate() {
        match w.join() {
            Ok(_) => debug!("Worker thread {} finished successfully", idx),
            Err(_) => {
                kill_switch.store(true, Ordering::Release);
                return Err(format!("Worker thread {} panicked", idx));
            }
        }
    }

    // Wait for the writer thread to finish
    match writer_thread.join() {
        Ok(_) => debug!("Writer thread finished successfully"),
        Err(_) => {
            kill_switch.store(true, Ordering::Release);
            return Err("Writer thread panicked".to_string());
        }
    }

    // Ensure the reporter thread is stopped
    reporter_kill_switch.store(true, Ordering::Relaxed);
    let _ = reporter_thread.join();

    // Check if any thread failed during processing
    if kill_switch.load(Ordering::Relaxed) {
        return Err(
            "Decompression failed due to an error in one of the worker threads".to_string(),
        );
    }

    info!("File decompressed succesfully!");

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{decompress_padded_block, expected_block_size};
    use lzzzz::{lz4, lz4_hc};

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
}
