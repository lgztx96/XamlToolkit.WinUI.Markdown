//! Code-region predicates, ported from `code-block-utils.ts`.

use crate::scan::{Scan, is_code_at, is_complete_span_at};

/// A fence or inline span, open or complete.
pub fn is_inside_code_block(scan: &Scan<'_>, position: usize) -> bool {
    is_code_at(scan, position)
}

pub fn is_within_complete_inline_code(scan: &Scan<'_>, position: usize) -> bool {
    is_complete_span_at(scan, position)
}
