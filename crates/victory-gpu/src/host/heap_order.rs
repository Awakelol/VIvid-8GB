//! The heap buffer pass's refreshes put in the order lists are submitted, not
//! the order they were translated (`VICTORY_THIN_HEAP_ORDER=1`, off by
//! default; only with thin lists, `crate::list::thin`).
//!
//! The mechanism (ported, GPL-3.0), on the queue of `crate::texture::hoist`:
//! the buffer ranges the frame's heap buffer pass (`crate::draw::heap_buffer_pass`)
//! finds go in the pass list, which the next submission runs ahead of its own
//! lists, instead of in the list that happened to run the pass.
//!
//! Why: the pass runs once a frame (`HostHeap::buffer_frame`), in whichever
//! list is translated first to run a shader that picks buffers by index; every
//! other list of the frame relies on it. With thin lists a list translated
//! after the pass but submitted before the pass's list ran on host copies the
//! pass had not brought up to date yet (a frame old, or never filled for a
//! buffer new in this frame).

use std::sync::OnceLock;

/// Whether `VICTORY_THIN_HEAP_ORDER=1` is asked for.
fn wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        victory_core::env::var_os("VICTORY_THIN_HEAP_ORDER").is_some_and(|v| v == "1")
    })
}

/// Whether the heap buffer pass's refreshes go in a pass list the next
/// submission claims (`VICTORY_THIN_HEAP_ORDER=1` with `VICTORY_THIN=1`).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let asked = wanted();
        let on = asked && crate::list::thin::on();
        if on {
            tracing::info!(
                limit_us = crate::texture::hoist::wait_limit().as_micros() as u64,
                "thin lists: heap buffer pass refreshes go in a pass list the next submission runs first (VICTORY_THIN_HEAP_ORDER=1)"
            );
        } else if asked {
            tracing::warn!("VICTORY_THIN_HEAP_ORDER=1 needs VICTORY_THIN=1: the heap buffer pass refreshes in its list, as before");
        }
        on
    })
}
