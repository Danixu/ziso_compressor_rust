// Constants
pub const QUEUE_SIZE: usize = 32;
pub const QUEUE_TRANSFER_SIZE: usize = 2 * 1024 * 1024;
pub const LZ4_MAX_ACCELERATION: i32 = 64;

// The highest bit of an index entry marks an uncompressed block. The lower 31
// bits store the block position shifted by the header's pos_shift.
pub const INDEX_POSITION_MASK: u32 = 0x7FFF_FFFF;
pub const INDEX_UNCOMPRESSED_FLAG: u32 = 0x8000_0000;

// Message block used to exchange data between threads
pub struct MessageBlock {
    pub id: usize,
    /// Index of the first block contained in this message. The decompressor uses
    /// it to calculate the real (unpadded) size of each block.
    pub start_block: usize,
    pub compressed: Vec<bool>,
    pub blocksize: Vec<u32>,
    pub data: Vec<u8>,
}
