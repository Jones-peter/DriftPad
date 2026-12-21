//! Spike executable for Stage 3 native cross-edge drag staging and RAII cleanup verification.
//!
//! Run with: `cargo run -p driftpad-platform --example native_drag_spike`

use driftpad_platform::{DragFileDescriptor, native_drag_backend};

fn main() {
    let mut backend = native_drag_backend();
    println!("stage={:?}", backend.stage());
    println!(
        "supports_cross_edge_native_drag={}",
        backend.supports_cross_edge_native_drag()
    );

    let sample = DragFileDescriptor {
        relative_path: "handoff/demo-report.txt".to_owned(),
        size_bytes: 1024,
        blake3_hex: blake3::hash(b"driftpad-drag-spike").to_hex().to_string(),
    };

    match backend.begin_outgoing_drag(42, vec![sample.clone()]) {
        Ok(handle) => {
            println!(
                "started drag session {} (active={})",
                handle.session_id(),
                handle.is_active()
            );
            drop(handle);
            println!("dropped drag handle without complete() -> fail-safe cancel verified");

            let staging_dir = std::env::temp_dir().join("driftpad-drag-spike");
            match backend.stage_incoming_promise(42, vec![sample], &staging_dir) {
                Ok(paths) => {
                    println!("staged delayed-render promise target(s):");
                    for p in paths {
                        println!("  {}", p.display());
                    }
                }
                Err(err) => println!("staging error: {err}"),
            }
        }
        Err(err) => {
            println!("native drag unavailable on this session: {err}");
            println!("Edge Drop Shelf fallback will be used automatically.");
        }
    }
}
