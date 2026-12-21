//! Resumable file/folder transfer engine, BLAKE3 verification, path sanitization, and RTT pacing.

pub mod engine;
pub mod pacer;
pub mod protocol;
pub mod sanitize;

pub use engine::{
    TransferPolicy, compute_file_blake3_streaming, plan_outgoing_path, receive_file_stream,
    send_file_stream, send_file_stream_with_policy,
};
pub use pacer::{RTT_INFLATION_THRESHOLD_US, TransferPacer};
pub use protocol::{
    CHUNK_TAG_ABORT, CHUNK_TAG_DATA, CHUNK_TAG_EOF, ClipboardFileManifest,
    DEFAULT_FILE_CHUNK_BYTES, MAX_FILE_CHUNK_BYTES, MAX_OFFER_HEADER_BYTES, TransferAccept,
    TransferError, TransferOffer, TransferReceipt, read_json_frame, write_chunk_marker,
    write_data_chunk, write_json_frame,
};
pub use sanitize::{
    MAX_RELATIVE_PATH_BYTES, MAX_RELATIVE_PATH_DEPTH, sanitize_file_name, sanitize_relative_path,
};

/// Direction policy for clipboard or file transfers between paired devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransferPolicyDirection {
    /// Transfers disabled completely.
    Off,
    /// Only outgoing transfers are permitted.
    SendOnly,
    /// Only incoming transfers are permitted.
    ReceiveOnly,
    /// Transfers allowed in both directions.
    Bidirectional,
}
