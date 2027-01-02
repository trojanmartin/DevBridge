//! Shared near-bottom scroll arming for lazy result lists.
//!
//! Rune exposes scroll geometry through `El::on_scroll_offset` (no state access) and near-end
//! changes through `El::on_scroll_tail_gap_if` (state access, fires on transitions). A list arms
//! itself from an actual near-bottom scroll offset and the tail callback consumes that arming
//! before starting a page, so layout changes or filtering can never trigger network work on
//! their own.

use std::cell::Cell;
use std::rc::Rc;

use rune::{ScrollPos, ScrollSource};

/// Distance from the bottom of a list viewport that starts loading the next page.
pub const LOAD_MORE_MARGIN: f32 = 160.0;

/// Per-list scroll arming shared by the view's scroll observer and the state's tail callback.
#[derive(Clone, Debug, Default)]
pub struct AutoLoadScroll {
    armed: Rc<Cell<bool>>,
    position: Rc<Cell<Option<ScrollPos>>>,
}

impl AutoLoadScroll {
    /// Build an `on_scroll_offset` observer for a scroll viewport. Only a real scroll that lands
    /// near the bottom arms the next page; initial layout and size changes leave it unarmed.
    pub fn watch(&self, margin: f32) -> impl Fn(ScrollPos) + 'static {
        let armed = Rc::clone(&self.armed);
        let position = Rc::clone(&self.position);
        move |pos| {
            position.set(Some(pos));
            let near = pos.max[1] - pos.offset[1] <= margin;
            if pos.source != ScrollSource::None && near {
                armed.set(true);
            }
        }
    }

    /// Consume the near-bottom scroll arming, if any.
    pub fn take_armed(&self) -> bool {
        self.armed.replace(false)
    }

    /// Drop any pending arming, for example on a filter, tab or query change.
    pub fn disarm(&self) {
        self.armed.set(false);
    }

    /// Forget both arming and the last reported geometry.
    pub fn reset(&self) {
        self.armed.set(false);
        self.position.set(None);
    }
}
