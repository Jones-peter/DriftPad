#![no_main]

use driftpad_protocol::{
    ClipboardPayload, ControlStreamDecoder, MotionDatagram, decode_control_payload,
    encode_control_vec,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(dg) = MotionDatagram::decode(data) {
        let reencoded = dg.encode();
        let _ = MotionDatagram::decode(&reencoded);
    }

    if let Ok(frame) = decode_control_payload(data) {
        let _ = encode_control_vec(&frame);
    }

    let _ = ClipboardPayload::decode(data);

    let mut decoder = ControlStreamDecoder::new();
    for chunk in data.chunks(7) {
        if decoder.feed(chunk, |_| {}).is_err() {
            break;
        }
    }
});
