//! Resumable file/folder transfer engine, BLAKE3 verification, path sanitization, and RTT pacing.

pub mod clipboard_files;
pub mod engine;
pub mod pacer;
pub mod protocol;
pub mod sanitize;
pub mod share;

pub use clipboard_files::{
    MAX_BATCH_FILES, MAX_BATCH_MANIFEST_BYTES, MAX_BATCH_ROOTS, ReceivedFileBatch, plan_file_batch,
    receive_file_batch, send_file_batch, validate_file_batch_manifest,
};
pub use engine::{
    TransferPolicy, compute_file_blake3_streaming, plan_outgoing_path, receive_file_stream,
    receive_file_stream_checked, send_file_stream, send_file_stream_with_policy,
};
pub use pacer::{RTT_INFLATION_THRESHOLD_US, TransferPacer};
pub use protocol::{
    CHUNK_TAG_ABORT, CHUNK_TAG_DATA, CHUNK_TAG_EOF, ClipboardFileManifest,
    DEFAULT_FILE_CHUNK_BYTES, FileBatchKind, MAX_FILE_CHUNK_BYTES, MAX_OFFER_HEADER_BYTES,
    TransferAccept, TransferError, TransferOffer, TransferReceipt, read_json_frame,
    read_json_frame_capped, write_chunk_marker, write_data_chunk, write_json_frame,
    write_json_frame_capped,
};
pub use sanitize::{
    MAX_RELATIVE_PATH_BYTES, MAX_RELATIVE_PATH_DEPTH, sanitize_file_name, sanitize_relative_path,
};
pub use share::{
    BrowseEntry, CachedPeerShares, MAX_BROWSE_ENTRIES, MAX_PREVIEW_IMAGE_BYTES,
    MAX_PREVIEW_TEXT_BYTES, MAX_REMOTE_SHARE_OWNERS, MAX_SHARE_ALLOWED_PEERS, MAX_SHARE_DIRS,
    MAX_SHARE_FILES, MAX_SHARE_FRAME_BYTES, MAX_SHARE_NAME_BYTES, MAX_SHARE_TOTAL_BYTES,
    MAX_SHARED_ITEMS, RemoteShareCache, SHARE_PROTOCOL_VERSION, ShareList, ShareMessage,
    SharePreview, ShareRegistry, SharedItemInfo, authorize_browse, authorize_download,
    authorize_preview, browse_shared_item, preview_shared_item, read_share_message,
    receive_shared_item, resolve_shared_subpath, scan_shared_path, serve_shared_download,
    serve_shared_item, validate_browse_entries, validate_download_offer, validate_share_list,
    validate_share_preview, validate_share_rel_path, validate_shared_item,
    validate_subpath_download_item, write_share_message,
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
