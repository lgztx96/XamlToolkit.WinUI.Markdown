//! Delimiter scanning, CommonMark flanking and GFM strikethrough matching.
//!
//! This is a faithful port of `emphasis-delimiters.ts`. Every position is a
//! UTF-16 code-unit index. Object identity in the TypeScript maps and sets is
//! represented here by stable run ids: an id is an index into
//! [`DelimiterMatch::runs`], so maps keyed by a run are keyed by its id and
//! pairs reference their opener and closer by id.

use std::collections::{HashMap, HashSet};

use crate::inline_block::find_inline_block_start;
use crate::scan::{
    REGION_CODE_SPAN_OPEN, REGION_PROSE, Scan, in_autolink_at, in_html_tag_at, in_link_url_at,
    in_math_at, is_escaped, is_fence_at, skip_container_prefix,
};
use crate::text::{
    char_at, char_before, decode_char_at, is_js_whitespace, is_punctuation_or_symbol, rfind_unit,
};

pub const MARKER_ASTERISK: u16 = b'*' as u16;
pub const MARKER_UNDERSCORE: u16 = b'_' as u16;
pub const MARKER_TILDE: u16 = b'~' as u16;

/// One entry of `MARKERS` in `emphasis-delimiters.ts`.
#[inline]
pub fn is_marker(unit: u16) -> bool {
    matches!(unit, MARKER_ASTERISK | MARKER_UNDERSCORE | MARKER_TILDE)
}

/// The classification of one JavaScript "character" (a scalar value or, for
/// malformed UTF-16, a one- or two-code-unit slice) as far as emphasis cares.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CharInfo {
    /// `char === ""`, which the text edges produce
    pub empty: bool,
    pub whitespace: bool,
    pub punctuation: bool,
    /// `MARKERS.includes(char)`, only possible for a one-unit marker
    pub marker: bool,
}

impl CharInfo {
    #[inline]
    pub fn edge() -> Self {
        Self {
            empty: true,
            ..Self::default()
        }
    }

    /// Mirrors testing the JS character string with `/\s/`,
    /// `/[\p{P}\p{S}]/u` and `MARKERS.includes(char)`.
    #[inline]
    pub fn from_units(units: &[u16]) -> Self {
        let whitespace = units.iter().any(|unit| is_js_whitespace(*unit));
        let punctuation = decode_char_at(units, 0)
            .map(|(ch, _)| is_punctuation_or_symbol(ch))
            .unwrap_or(false);
        let marker = units.len() == 1 && is_marker(units[0]);
        Self {
            empty: units.is_empty(),
            whitespace,
            punctuation,
            marker,
        }
    }
}

#[inline]
fn char_info_before(text: &[u16], index: usize) -> CharInfo {
    match char_before(text, index) {
        Some(reference) => CharInfo::from_units(reference.units),
        None => CharInfo::edge(),
    }
}

#[inline]
fn char_info_at(text: &[u16], index: usize) -> CharInfo {
    match char_at(text, index) {
        Some(reference) => CharInfo::from_units(reference.units),
        None => CharInfo::edge(),
    }
}

/// `MarkerRun` in the TypeScript source, extended with the delimiter fields.
#[derive(Clone, Copy, Debug)]
pub struct Run {
    pub marker: u16,
    /// Index of the run's first unescaped marker
    pub index: usize,
    /// Unescaped length of the run before any were matched
    pub length: usize,
    /// Markers still unmatched
    pub count: usize,
    /// Whether the last opener this run closed is still partly open
    pub closes_partially: bool,
    pub can_close: bool,
    pub can_open: bool,
    pub next: CharInfo,
    pub prev: CharInfo,
    pub pairs_closed: usize,
    pub pairs_opened: usize,
    /// Start of the link label holding the run, or -1 outside any label
    pub scope: isize,
}

/// `DelimiterPair`: runs are referenced by their id in `DelimiterMatch::runs`.
#[derive(Clone, Copy, Debug)]
pub struct Pair {
    pub closer: usize,
    pub opener: usize,
    pub used: usize,
}

/// Port of `DelimiterMatch`.
pub struct DelimiterMatch {
    /// Markers that render as literal text
    pub literal: usize,
    /// Runs still open outside link labels, innermost first (by index)
    pub open: Vec<usize>,
    pub pairs: Vec<Pair>,
    pub runs: Vec<Run>,
}

#[inline]
fn is_whitespace_or_edge(info: CharInfo) -> bool {
    info.empty || info.whitespace
}

/// `applyFlanking`, with the stricter underscore rules and inert long tildes.
fn apply_flanking(run: &mut Run) {
    let marker = run.marker;
    let next = run.next;
    let prev = run.prev;
    // micromark treats every attention marker (* _ ~) as flanking punctuation,
    // so an asterisk or underscore run beside one can open or close that side
    let beside_marker = |info: CharInfo| marker != MARKER_TILDE && info.marker;
    let left_flanking = beside_marker(next)
        || !(is_whitespace_or_edge(next)
            || (next.punctuation && !is_whitespace_or_edge(prev) && !prev.punctuation));
    let right_flanking = beside_marker(prev)
        || !(is_whitespace_or_edge(prev)
            || (prev.punctuation && !is_whitespace_or_edge(next) && !next.punctuation));
    if marker == MARKER_UNDERSCORE {
        run.can_close = right_flanking && (!left_flanking || next.punctuation);
        run.can_open = left_flanking && (!right_flanking || prev.punctuation);
        return;
    }
    let inert = marker == MARKER_TILDE && run.length > 2;
    run.can_close = right_flanking && !inert;
    run.can_open = left_flanking && !inert;
}

#[allow(clippy::too_many_arguments)]
fn create_run(
    marker: u16,
    index: usize,
    length: usize,
    prev: CharInfo,
    next: CharInfo,
    scope: isize,
) -> Run {
    let mut run = Run {
        marker,
        index,
        length,
        count: length,
        closes_partially: false,
        can_close: false,
        can_open: false,
        next,
        prev,
        pairs_closed: 0,
        pairs_opened: 0,
        scope,
    };
    apply_flanking(&mut run);
    run
}

fn find_open_inline_math(scan: &Scan<'_>, inline_math: bool) -> usize {
    let text = scan.text;
    let mut start = text.len();
    while start > 0 && in_math_at(scan, start - 1, inline_math) {
        start -= 1;
    }
    let is_inline_dollar = start < text.len()
        && start > 0
        && text[start - 1] == b'$' as u16
        && text[start] != b'$' as u16;
    if is_inline_dollar { start } else { text.len() }
}

// An unclosed code span or inline math span renders as literal text, so its
// markers still count. Markers inside a bare URL are part of the link.
fn is_prose_at(scan: &Scan<'_>, i: usize, open_math: usize, inline_math: bool) -> bool {
    let region = scan.regions.get(i).copied();
    (region == Some(REGION_PROSE) || region == Some(REGION_CODE_SPAN_OPEN))
        && !(i < open_math && in_math_at(scan, i, inline_math))
        && !in_link_url_at(scan, i)
        && !in_html_tag_at(scan, i)
        && !in_autolink_at(scan, i)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinkLabel {
    end: usize,
    start: usize,
}

// Emphasis inside a completed link's text resolves on its own, so the label
// walls its runs off from the rest of the block.
fn find_link_labels(
    scan: &Scan<'_>,
    from: usize,
    open_math: usize,
    inline_math: bool,
) -> Vec<LinkLabel> {
    let text = scan.text;
    let mut labels: Vec<LinkLabel> = Vec::new();
    let mut openers: Vec<usize> = Vec::new();
    let mut inactive_through: isize = -1;
    for i in from..text.len() {
        let ch = text[i];
        if (ch != b'[' as u16 && ch != b']' as u16)
            || is_escaped(text, i)
            || !is_prose_at(scan, i, open_math, inline_math)
        {
            continue;
        }
        if ch == b'[' as u16 {
            openers.push(i);
            continue;
        }
        let Some(opener) = openers.pop() else {
            continue;
        };
        if opener as isize > inactive_through
            && text.get(i + 1) == Some(&(b'(' as u16))
            && in_link_url_at(scan, i + 2)
        {
            labels.push(LinkLabel {
                end: i,
                start: opener,
            });
            // Links cannot contain links. All remaining openers precede this
            // one, so a boundary deactivates them without revisiting the
            // retained prefix. Keep inactive openers on the stack to consume
            // their closing brackets.
            let before = if opener > 0 {
                Some(text[opener - 1])
            } else {
                None
            };
            if before != Some(b'!' as u16) || is_escaped(text, opener - 1) {
                inactive_through = opener as isize;
            }
        }
    }
    labels
}

// Bracket matching only produces nested or disjoint labels, so the label
// holding a position is the innermost one that started before it and has not
// ended, which a sorted sweep finds without scanning every label per run.
fn scope_at(
    labels: &[LinkLabel],
    index: usize,
    cursor: &mut usize,
    active: &mut Vec<LinkLabel>,
) -> isize {
    while *cursor < labels.len() && labels[*cursor].start < index {
        active.push(labels[*cursor]);
        *cursor += 1;
    }
    let mut end = active.len();
    while end > 0 && active[end - 1].end <= index {
        end -= 1;
    }
    // An ended outer label can't sit above a live inner one, but a partial
    // overlap would, so drop every label that has ended
    if end < active.len() {
        let mut write = 0;
        for i in 0..end {
            if active[i].end > index {
                active[write] = active[i];
                write += 1;
            }
        }
        active.truncate(write);
    }
    active.last().map_or(-1, |label| label.start as isize)
}

fn collect_delimiter_runs(scan: &Scan<'_>, from: usize, inline_math: bool) -> Vec<Run> {
    let text = scan.text;
    let mut runs: Vec<Run> = Vec::new();
    let open_math = find_open_inline_math(scan, inline_math);
    let mut labels = find_link_labels(scan, from, open_math, inline_math);
    labels.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
    let mut scope_cursor = 0usize;
    let mut active_labels: Vec<LinkLabel> = Vec::new();
    let is_run_marker = |i: usize, marker: u16| {
        text.get(i) == Some(&marker) && is_prose_at(scan, i, open_math, inline_math)
    };

    let mut i = from;
    while i < text.len() {
        let marker = text[i];
        if !(is_marker(marker) && is_run_marker(i, marker)) {
            i += 1;
            continue;
        }

        let mut end = i + 1;
        while end < text.len() && is_run_marker(end, marker) {
            end += 1;
        }

        // A backslash escapes the run's first marker, which stays literal
        // punctuation before the rest of the run
        let escaped = is_escaped(text, i);
        let start = if escaped { i + 1 } else { i };
        if end > start {
            let prev = if escaped {
                CharInfo::from_units(&text[i..i + 1])
            } else {
                char_info_before(text, i)
            };
            runs.push(create_run(
                marker,
                start,
                end - start,
                prev,
                char_info_at(text, end),
                scope_at(&labels, start, &mut scope_cursor, &mut active_labels),
            ));
        }
        i = end;
    }

    runs
}

// The "rule of 3": when either run can both open and close, they match only
// if their combined length is not a multiple of 3, unless both lengths are.
fn violates_rule_of_three(opener: &Run, closer: &Run) -> bool {
    (closer.can_open || opener.can_close)
        && (opener.count + closer.count) % 3 == 0
        && !(opener.count % 3 == 0 && closer.count % 3 == 0)
}

fn can_match(opener: &Run, closer: &Run) -> bool {
    if opener.marker != closer.marker {
        return false;
    }
    if closer.marker == MARKER_TILDE {
        return opener.count == closer.count;
    }
    !violates_rule_of_three(opener, closer)
}

// A closer's class is everything a match can depend on besides the opener:
// marker, whether the closer can itself open, and its length modulo 3. Tildes
// match only equal lengths, and a tilde run longer than 2 never reaches here.
pub const OPENER_CLASSES: usize = 14;

fn closer_class(closer: &Run) -> usize {
    if closer.marker == MARKER_TILDE {
        // A closable tilde run is at most two markers long; clamping keeps a
        // malformed internal run from indexing outside the array.
        return 12 + closer.count.saturating_sub(1).min(1);
    }
    let kind = if closer.marker == MARKER_UNDERSCORE {
        6
    } else {
        0
    };
    kind + if closer.can_open { 3 } else { 0 } + closer.count % 3
}

fn opener_bottoms(floor: usize) -> [usize; OPENER_CLASSES] {
    [floor; OPENER_CLASSES]
}

fn marker_range(marker: u16) -> (usize, usize) {
    if marker == MARKER_TILDE {
        (12, 14)
    } else if marker == MARKER_UNDERSCORE {
        (6, 12)
    } else {
        (0, 6)
    }
}

// A match changed an opener's length, which can let a closer class that
// already passed it match it now, so that opener must be searched again.
fn reopen(bottoms: &mut [usize; OPENER_CLASSES], marker: u16, index: usize) {
    let (from, to) = marker_range(marker);
    for bottom in &mut bottoms[from..to] {
        if *bottom > index {
            *bottom = index;
        }
    }
}

fn clamp_bottoms(bottoms: &mut [usize; OPENER_CLASSES], length: usize) {
    for bottom in bottoms {
        if *bottom > length {
            *bottom = length;
        }
    }
}

fn match_closer(
    runs: &mut [Run],
    stack: &mut Vec<usize>,
    floor: usize,
    bottoms: &mut [usize; OPENER_CLASSES],
    closer_id: usize,
    pairs: &mut Vec<Pair>,
) {
    while runs[closer_id].count > 0 {
        let cls = closer_class(&runs[closer_id]);
        let mut opener_index = stack.len() as isize - 1;
        let limit = floor.max(bottoms[cls]) as isize;
        while opener_index >= limit
            && !can_match(&runs[stack[opener_index as usize]], &runs[closer_id])
        {
            opener_index -= 1;
        }
        if opener_index < limit {
            // Everything above this point failed for this class, and a later
            // closer of it can only see more openers, so it can start there
            bottoms[cls] = stack.len();
            return;
        }

        let opener_id = stack[opener_index as usize];
        let mut used = 1usize;
        if runs[closer_id].marker == MARKER_TILDE {
            used = runs[closer_id].count;
        } else if runs[opener_id].count >= 2 && runs[closer_id].count >= 2 {
            used = 2;
        }
        runs[opener_id].count -= used;
        runs[closer_id].count -= used;
        runs[opener_id].pairs_opened += 1;
        runs[closer_id].pairs_closed += 1;
        runs[closer_id].closes_partially = runs[opener_id].count > 0;
        pairs.push(Pair {
            closer: closer_id,
            opener: opener_id,
            used,
        });
        if runs[opener_id].count > 0 {
            // The opener's new length can match a class that already skipped it
            reopen(bottoms, runs[opener_id].marker, opener_index as usize);
            stack.truncate(opener_index as usize + 1);
        } else {
            stack.truncate(opener_index as usize);
        }
        clamp_bottoms(bottoms, stack.len());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pass {
    Attention,
    Tilde,
}

impl Pass {
    #[inline]
    fn includes(self, run: &Run) -> bool {
        match self {
            Pass::Tilde => run.marker == MARKER_TILDE,
            Pass::Attention => run.marker != MARKER_TILDE,
        }
    }
}

// Pairs an earlier pass matched wall off the runs between them, so a run
// inside a pair can't match one outside it.
fn match_pass(
    runs: &mut [Run],
    run_ids: &[usize],
    pass: Pass,
    pairs: &mut Vec<Pair>,
) -> Vec<usize> {
    let mut stack: Vec<usize> = Vec::new();
    let mut floors: Vec<usize> = Vec::new();
    // Bounds recorded inside a link label don't apply outside it, so each pair
    // an earlier pass opened gets its own bounds, above that pair's floor
    let mut bounds: Vec<[usize; OPENER_CLASSES]> = vec![opener_bottoms(0)];

    for &run_id in run_ids {
        if !pass.includes(&runs[run_id]) {
            let pairs_closed = runs[run_id].pairs_closed;
            for _ in 0..pairs_closed {
                stack.truncate(floors.pop().unwrap_or(0));
                bounds.pop();
                if let Some(last) = bounds.last_mut() {
                    clamp_bottoms(last, stack.len());
                }
            }
            let pairs_opened = runs[run_id].pairs_opened;
            for _ in 0..pairs_opened {
                floors.push(stack.len());
                bounds.push(opener_bottoms(stack.len()));
            }
            continue;
        }
        if runs[run_id].can_close {
            let floor = *floors.last().unwrap_or(&0);
            if let Some(last) = bounds.last_mut() {
                match_closer(runs, &mut stack, floor, last, run_id, pairs);
            } else {
                let mut fresh = opener_bottoms(0);
                match_closer(runs, &mut stack, floor, &mut fresh, run_id, pairs);
            }
        }
        if runs[run_id].can_open && runs[run_id].count > 0 {
            stack.push(run_id);
        }
    }

    stack
}

fn is_tilde(run: &Run) -> bool {
    run.marker == MARKER_TILDE
}

fn pass_order(runs: &[Run]) -> [Pass; 2] {
    let first = runs.iter().find(|run| !is_tilde(run) || run.length <= 2);
    if first.is_some_and(|run| run.marker == MARKER_TILDE) {
        [Pass::Tilde, Pass::Attention]
    } else {
        [Pass::Attention, Pass::Tilde]
    }
}

fn match_runs(mut runs: Vec<Run>) -> DelimiterMatch {
    let mut scope_index: HashMap<isize, usize> = HashMap::new();
    let mut scopes: Vec<(isize, Vec<usize>)> = Vec::new();
    for (id, run) in runs.iter().enumerate() {
        match scope_index.get(&run.scope) {
            Some(&group) => scopes[group].1.push(id),
            None => {
                scope_index.insert(run.scope, scopes.len());
                scopes.push((run.scope, vec![id]));
            }
        }
    }

    let mut pairs: Vec<Pair> = Vec::new();
    let passes = pass_order(&runs);
    let mut open: Vec<usize> = Vec::new();
    for (scope, scoped) in &scopes {
        let mut left: Vec<usize> = Vec::new();
        for pass in passes {
            left.extend(match_pass(&mut runs, scoped, pass, &mut pairs));
        }
        if *scope == -1 {
            open = left;
        }
    }

    let literal = runs.iter().map(|run| run.count).sum();
    open.sort_by(|&a, &b| runs[b].index.cmp(&runs[a].index));

    DelimiterMatch {
        literal,
        open,
        pairs,
        runs,
    }
}

/// Matches the delimiter runs of the text's last inline block as micromark
/// does, per CommonMark and GFM strikethrough.
pub fn match_delimiter_runs(text: &[u16], inline_math: bool) -> DelimiterMatch {
    let scan = Scan::new(text);
    match_runs(collect_delimiter_runs(
        &scan,
        find_inline_block_start(&scan),
        inline_math,
    ))
}

/// The authored text's runs, reused to match each candidate heal.
pub struct HealBase<'a> {
    pub inline_math: bool,
    pub insert_at: usize,
    pub runs: Vec<Run>,
    /// Whether closers would land where runs aren't collected
    pub slow: bool,
    pub text: &'a [u16],
}

pub fn prepare_heal<'a>(text: &'a [u16], insert_at: usize, inline_math: bool) -> HealBase<'a> {
    let scan = Scan::new(text);
    let from = find_inline_block_start(&scan);
    let runs = collect_delimiter_runs(&scan, from, inline_math);
    // Past a trailing blank line the closers would start a block of their own,
    // and inside a tag, math or a fence their markers aren't collected
    let slow = from > insert_at
        || (insert_at > 0
            && (in_html_tag_at(&scan, insert_at - 1)
                || in_math_at(&scan, insert_at - 1, inline_math)
                || is_fence_at(&scan, insert_at - 1)));
    HealBase {
        inline_math,
        insert_at,
        runs,
        slow,
        text,
    }
}

fn insert_closers(base: &HealBase<'_>, closers: &[u16]) -> Vec<u16> {
    let at = base.insert_at.min(base.text.len());
    let mut output = Vec::with_capacity(base.text.len() + closers.len());
    output.extend_from_slice(&base.text[..at]);
    output.extend_from_slice(closers);
    output.extend_from_slice(&base.text[at..]);
    output
}

/// Only the runs beside the insertion point change, so just those are rebuilt.
pub fn match_healed(base: &HealBase<'_>, closers: &[u16]) -> DelimiterMatch {
    if base.slow {
        return match_delimiter_runs(&insert_closers(base, closers), base.inline_math);
    }
    let mut runs: Vec<Run> = base
        .runs
        .iter()
        .map(|run| Run {
            closes_partially: false,
            count: run.length,
            pairs_closed: 0,
            pairs_opened: 0,
            ..*run
        })
        .collect();
    let after = char_info_at(base.text, base.insert_at);
    let char_after = |i: usize| -> CharInfo {
        if i < closers.len() {
            CharInfo::from_units(&closers[i..i + 1])
        } else {
            after
        }
    };

    let mut start = 0usize;
    if let Some(last) = runs.last_mut() {
        if last.scope == -1 && last.index + last.length == base.insert_at {
            while start < closers.len() && closers[start] == last.marker {
                start += 1;
            }
            last.length += start;
            last.count = last.length;
            last.next = char_after(start);
            apply_flanking(last);
        }
    }

    while start < closers.len() {
        let mut end = start + 1;
        while end < closers.len() && closers[end] == closers[start] {
            end += 1;
        }
        runs.push(create_run(
            closers[start],
            base.insert_at + start,
            end - start,
            if start == 0 {
                char_info_before(base.text, base.insert_at)
            } else {
                CharInfo::from_units(&closers[start - 1..start])
            },
            char_after(end),
            -1,
        ));
        start = end;
    }

    match_runs(runs)
}

// Closers on a line with nothing else would turn it into a thematic break or
// a fence.
fn leaves_line_bare(base: &HealBase<'_>) -> bool {
    let line_start =
        rfind_unit(base.text, base.insert_at, b'\n' as u16).map_or(0, |index| index + 1);
    let prefix = skip_container_prefix(base.text, line_start, base.insert_at);
    let start = prefix.content_start.min(base.insert_at);
    let content = &base.text[start..base.insert_at];
    !content
        .iter()
        .any(|unit| !is_js_whitespace(*unit) && !is_marker(*unit))
}

// Each pair's parent is the innermost pair whose opener comes strictly before
// its own and whose closer is not before its own. Matched pairs never cross,
// so a sweep in opener order with a stack of enclosing pairs finds every
// parent at once instead of scanning all pairs for each one.
fn parents_of(pairs: &[Pair], runs: &[Run]) -> Vec<Option<usize>> {
    let mut sorted: Vec<usize> = (0..pairs.len()).collect();
    sorted.sort_by(|&a, &b| {
        runs[pairs[a].opener]
            .index
            .cmp(&runs[pairs[b].opener].index)
            .then(
                runs[pairs[b].closer]
                    .index
                    .cmp(&runs[pairs[a].closer].index),
            )
    });
    let mut parents: Vec<Option<usize>> = vec![None; pairs.len()];
    let mut stack: Vec<usize> = Vec::new();
    for pair in sorted {
        while let Some(&top) = stack.last() {
            if runs[pairs[top].closer].index < runs[pairs[pair].closer].index {
                stack.pop();
            } else {
                break;
            }
        }
        let top = stack.last().copied();
        // A pair sharing this opener encloses it but can't be its parent, and
        // anything enclosing that pair encloses this one, so they share a parent
        parents[pair] = match top {
            Some(top) if runs[pairs[top].opener].index == runs[pairs[pair].opener].index => {
                parents[top]
            }
            _ => top,
        };
        // Of pairs spanning the same runs, the first matched is the parent of
        // what they enclose, and the stable sort already pushed it
        let push = match top {
            None => true,
            Some(top) => {
                runs[pairs[top].opener].index != runs[pairs[pair].opener].index
                    || pairs[top].closer != pairs[pair].closer
            }
        };
        if push {
            stack.push(pair);
        }
    }
    parents
}

// An authored pair whose opener follows punctuation, as in **注意：**这是, is
// usually a closer that failed flanking, so emphasis around it is intended.
fn opens_after_punctuation(pair: &Pair, runs: &[Run]) -> bool {
    let opener = &runs[pair.opener];
    opener.prev.punctuation && !is_whitespace_or_edge(opener.next) && !opener.next.punctuation
}

#[derive(PartialEq, Eq)]
enum PairKind {
    Tilde,
    Attention(u16, usize),
}

fn pair_kind(pair: &Pair, runs: &[Run]) -> PairKind {
    if runs[pair.opener].marker == MARKER_TILDE {
        PairKind::Tilde
    } else {
        PairKind::Attention(runs[pair.opener].marker, pair.used)
    }
}

// Authors don't nest emphasis directly inside the same emphasis, so a heal
// that needs that is closing runs written as literal text.
fn nests_same_kind(matched: &DelimiterMatch, insert_at: usize) -> bool {
    let healed = |pair: &Pair| -> bool {
        let closer = &matched.runs[pair.closer];
        closer.index + closer.length > insert_at
    };
    let parents = parents_of(&matched.pairs, &matched.runs);
    matched.pairs.iter().enumerate().any(|(id, pair)| {
        let Some(parent) = parents[id] else {
            return false;
        };
        let parent_pair = &matched.pairs[parent];
        pair_kind(parent_pair, &matched.runs) == pair_kind(pair, &matched.runs)
            && (healed(pair)
                || (healed(parent_pair) && !opens_after_punctuation(pair, &matched.runs)))
    })
}

/// The healed text's literal marker count, or `None` when healing left a
/// target opener open, left a marker it added literal, changed how many
/// markers any other run leaves unmatched, nested emphasis directly inside
/// the same emphasis, or closed fewer literal markers than it added.
pub fn literal_after_heal(
    before: &DelimiterMatch,
    literal_before: usize,
    base: &HealBase<'_>,
    closers: &[u16],
    targets: &HashSet<usize>,
) -> Option<usize> {
    if leaves_line_bare(base) {
        return None;
    }
    let after = match_healed(base, closers);
    if after.literal as isize > literal_before as isize - closers.len() as isize {
        return None;
    }
    let count_before: HashMap<usize, usize> = before
        .runs
        .iter()
        .map(|run| (run.index, run.count))
        .collect();
    for run in &after.runs {
        if targets.contains(&run.index) || run.index + run.length > base.insert_at {
            if run.count != 0 {
                return None;
            }
        } else if run.count != count_before.get(&run.index).copied().unwrap_or(0) {
            return None;
        }
    }
    if nests_same_kind(&after, base.insert_at) {
        return None;
    }
    Some(after.literal)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().collect()
    }

    #[allow(clippy::type_complexity)]
    fn summary(
        matched: &DelimiterMatch,
    ) -> (usize, Vec<(usize, usize)>, Vec<(usize, usize, usize)>) {
        (
            matched.literal,
            matched
                .open
                .iter()
                .map(|&id| (matched.runs[id].index, matched.runs[id].count))
                .collect(),
            matched
                .runs
                .iter()
                .map(|run| (run.index, run.length, run.count))
                .collect(),
        )
    }

    fn insertion_point(text: &[u16]) -> usize {
        let mut end = text.len();
        while end > 0 && is_js_whitespace(text[end - 1]) {
            end -= 1;
        }
        if end > 0 && text[end - 1] == b'\\' as u16 && !is_escaped(text, end - 1) {
            end - 1
        } else {
            end
        }
    }

    fn line_has_content(text: &[u16], insert_at: usize) -> bool {
        let line_start = rfind_unit(text, insert_at, b'\n' as u16).map_or(0, |index| index + 1);
        let prefix = skip_container_prefix(text, line_start, insert_at);
        let start = prefix.content_start.min(insert_at);
        text[start..insert_at].iter().any(|unit| {
            !is_js_whitespace(*unit)
                && !matches!(
                    *unit,
                    u if u == b'*' as u16
                        || u == b'_' as u16
                        || u == b'~' as u16
                        || u == b'>' as u16
                        || u == b'+' as u16
                        || u == b'-' as u16
                )
        })
    }

    // Mirrors the upstream fast-path property test: only the runs beside the
    // insertion point are rebuilt, so the result must equal a full rescan of
    // the healed text. Bare lines are skipped because a closer there changes
    // the block structure, which is `leavesLineBare`'s concern.
    #[test]
    fn fast_path_matches_a_full_rescan() {
        let tokens = [
            "a", " ", ".", "*", "**", "_", "__", "~~", "~", "`", "\\", "\n", "[", "](u)", "中",
            "：", "$", "<b>", "\n\n", "- ", "> ", "i",
        ];
        let closer_parts = ["", "*", "_", "~", "**", "~~", "***"];
        let mut checked = 0usize;

        for inline_math in [false, true] {
            let token_units: Vec<Vec<u16>> = tokens.iter().map(|token| wide(token)).collect();
            let mut texts: Vec<Vec<u16>> = vec![Vec::new()];
            let mut layer: Vec<Vec<u16>> = vec![Vec::new()];
            for _ in 0..3 {
                let mut next: Vec<Vec<u16>> = Vec::new();
                for prefix in &layer {
                    for token in &token_units {
                        let mut value = prefix.clone();
                        value.extend_from_slice(token);
                        next.push(value);
                    }
                }
                texts.extend(next.iter().cloned());
                layer = next;
            }
            for text in &texts {
                let insert_at = insertion_point(text);
                if !line_has_content(text, insert_at) {
                    continue;
                }
                let base = prepare_heal(text, insert_at, inline_math);
                for closers in closer_parts {
                    let closers = wide(closers);
                    let fast = summary(&match_healed(&base, &closers));
                    let healed = insert_closers(&base, &closers);
                    let slow = summary(&match_delimiter_runs(&healed, inline_math));
                    assert_eq!(
                        fast, slow,
                        "text: {text:?} insert_at: {insert_at} closers: {closers:?}"
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked > 50_000, "checked {checked} fast-path heals");
    }
}
