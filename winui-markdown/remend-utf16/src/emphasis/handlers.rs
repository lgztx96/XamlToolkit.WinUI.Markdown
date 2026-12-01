//! Emphasis healing, ported from `emphasis-handlers.ts`.
//!
//! Candidate heals are built from the open delimiter runs of the last inline
//! block and validated by re-matching the whole block, exactly as the
//! TypeScript implementation does. All positions are UTF-16 code units.

use std::collections::{HashMap, HashSet};

use crate::emphasis::delimiters::{
    DelimiterMatch, HealBase, MARKER_ASTERISK, MARKER_TILDE, MARKER_UNDERSCORE, Run,
    literal_after_heal, match_delimiter_runs, match_healed, prepare_heal,
};
use crate::inline_code::handle_incomplete_inline_code;
use crate::scan::{Scan, is_escaped};
use crate::text::{
    decode_char_at, find_unit, is_ascii_digit, is_ascii_letter, is_js_whitespace,
    is_letter_or_number,
};

/// Emphasis options threaded through the delimiter matcher.
#[derive(Clone, Copy, Debug, Default)]
pub struct EmphasisFlags {
    pub bold: bool,
    pub bold_italic: bool,
    pub inline_code: bool,
    /// Whether a lone `$` opens math, which hides the markers inside it
    pub inline_math: bool,
    pub italic: bool,
    pub strikethrough: bool,
}

/// `flagFor`: the option that owns a run's marker kind.
fn flag_enabled(run: &Run, flags: EmphasisFlags) -> bool {
    if run.marker == MARKER_TILDE {
        return flags.strikethrough;
    }
    if run.count >= 3 {
        return flags.bold_italic;
    }
    if run.count == 2 && run.marker == MARKER_ASTERISK {
        return flags.bold;
    }
    flags.italic
}

// Closers go before trailing whitespace, which would stop them from closing,
// and before a trailing backslash, which would escape them.
fn find_insertion_point(text: &[u16]) -> usize {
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

fn insert_at_point(text: &[u16], at: usize, closers: &[u16]) -> Vec<u16> {
    if closers.is_empty() {
        return text.to_vec();
    }
    let at = at.min(text.len());
    let mut output = Vec::with_capacity(text.len() + closers.len());
    output.extend_from_slice(&text[..at]);
    output.extend_from_slice(closers);
    output.extend_from_slice(&text[at..]);
    output
}

struct GateContext {
    first_closed_by: HashMap<usize, usize>,
    last_content: isize,
    previous_run: HashMap<usize, usize>,
}

#[inline]
fn whitespace_or_marker(unit: u16) -> bool {
    is_js_whitespace(unit)
        || matches!(
            unit,
            u if u == b'_' as u16
                || u == b'~' as u16
                || u == b'*' as u16
                || u == b'`' as u16
        )
}

// All openers share the insertion point. Find the last content character once,
// rather than scanning overlapping suffixes even for runs that won't heal.
fn prepare_gates(text: &[u16], insert_at: usize, matched: &DelimiterMatch) -> GateContext {
    let mut last_content = insert_at as isize - 1;
    while last_content >= 0 && whitespace_or_marker(text[last_content as usize]) {
        last_content -= 1;
    }
    // Word-chain gates inspect adjacent gaps, so those character scans do not
    // overlap. Index their run/pair lookups too, including for gated openers.
    let mut previous_run: HashMap<usize, usize> = HashMap::new();
    for (i, run) in matched.runs.iter().enumerate().skip(1) {
        previous_run.insert(run.index, i - 1);
    }
    let mut first_closed_by: HashMap<usize, usize> = HashMap::new();
    for pair in &matched.pairs {
        first_closed_by
            .entry(matched.runs[pair.closer].index)
            .or_insert(pair.opener);
    }
    GateContext {
        first_closed_by,
        last_content,
        previous_run,
    }
}

#[inline]
fn is_letter_or_digit(unit: u16) -> bool {
    is_ascii_letter(unit) || is_ascii_digit(unit)
}

#[inline]
fn starts_with_letter_or_number(units: &[u16]) -> bool {
    decode_char_at(units, 0).is_some_and(|(ch, _)| is_letter_or_number(ch))
}

fn unit_slice(text: &[u16], start: usize, end: usize) -> &[u16] {
    let start = start.min(text.len());
    let end = end.min(text.len()).max(start);
    &text[start..end]
}

// An asterisk after an ASCII letter or digit opens only to continue a chain of
// emphasis in that word, so hello*world, 2**3 and A*算法 stay literal while
// languages written without spaces still heal. A chain whose first pair also
// opened inside a word, as in M*A*S*H, is literal too.
fn opens_cold_in_word(text: &[u16], run: &Run, gates: &GateContext, runs: &[Run]) -> bool {
    if !(run.marker == MARKER_ASTERISK
        && run.index > 0
        && is_letter_or_digit(text[run.index - 1])
        && starts_with_letter_or_number(unit_slice(
            text,
            run.index + run.length,
            run.index + run.length + 2,
        )))
    {
        return false;
    }
    let Some(&previous) = gates.previous_run.get(&run.index) else {
        return true;
    };
    let previous_run = &runs[previous];
    let gap_start = previous_run.index + previous_run.length;
    let gap_end = run.index;
    let gap_is_word = gap_start >= gap_end
        || text[gap_start..gap_end]
            .iter()
            .all(|unit| is_letter_or_digit(*unit));
    if !(previous_run.marker == MARKER_ASTERISK && gap_is_word) {
        return true;
    }
    let Some(&closed) = gates.first_closed_by.get(&previous_run.index) else {
        return false;
    };
    let closed_run = &runs[closed];
    closed_run.index > 0 && is_letter_or_digit(text[closed_run.index - 1])
}

// Emphasis doesn't start with closing punctuation, so the * in (+, -, *, /)
// is a symbol.
fn opens_before_closing_punctuation(text: &[u16], run: &Run) -> bool {
    let previous_is_whitespace = if run.index == 0 {
        true
    } else {
        is_js_whitespace(text[run.index - 1])
    };
    previous_is_whitespace
        && matches!(
            text.get(run.index + run.length),
            Some(unit) if *unit == b',' as u16 || *unit == b';' as u16
        )
}

// Writing \** usually means a literal ** with a sloppy escape, so the rest of
// the run only closes if the author closes it.
fn follows_escaped_marker(text: &[u16], run: &Run) -> bool {
    run.index > 0 && text[run.index - 1] == run.marker && is_escaped(text, run.index - 1)
}

// Authors close emphasis on the line that opens it, so an opener whose line
// ended open is usually code written outside a fence, like char *name.
fn line_ended(text: &[u16], run: &Run) -> bool {
    let Some(newline) = find_unit(text, run.index + run.length, b'\n' as u16) else {
        return false;
    };
    text[newline..].iter().any(|unit| !is_js_whitespace(*unit))
}

fn is_gated(text: &[u16], run: &Run, gates: &GateContext, runs: &[Run]) -> bool {
    (run.index + run.length) as isize > gates.last_content
        // Prose uses a single tilde for "approximately"
        || (run.marker == MARKER_TILDE && run.count == 1)
        // Models write fill-in blanks as long underscore runs, like Name: ______
        || (run.marker == MARKER_UNDERSCORE && run.length >= 4)
        || opens_cold_in_word(text, run, gates, runs)
        || opens_before_closing_punctuation(text, run)
        || follows_escaped_marker(text, run)
}

struct HealContext<'a> {
    base: &'a HealBase<'a>,
    flags: EmphasisFlags,
    gates: GateContext,
    insert_at: usize,
    literal: usize,
    matched: DelimiterMatch,
    /// The authored run the first closer would extend
    trailing: Option<usize>,
}

// More open runs than nesting plausibly reaches means the markers are
// literal text, like a list of globs or footnote marks.
const MAX_OPEN_RUNS: usize = 4;

// A run longer than this is a divider or filler, not emphasis an author is
// still typing, and searching a closer for it is quadratic in its length.
const MAX_DELIMITER_RUN: usize = 16;

// How much matching one text's heal may do, counted in delimiter runs
// rematched, since every attempt rematches the whole block. Real text spends
// a few hundred; past this the markers are literal text and the input is
// returned unchanged rather than stalling the render.
const MAX_HEAL_WORK: i64 = 250_000;

#[derive(Clone, Debug)]
struct Heal {
    closers: Vec<u16>,
    literal: usize,
    targets: Vec<usize>,
}

struct Budget {
    remaining: i64,
}

// Charges one rematch of the block, false once the budget is spent.
fn spend(budget: &mut Budget, context: &HealContext<'_>) -> bool {
    budget.remaining -= context.base.runs.len() as i64 + 1;
    budget.remaining >= 0
}

// The candidate that leaves the fewest markers literal, or `None` when none
// closes the targets or the search runs past its budget.
fn best_candidate(
    context: &HealContext<'_>,
    budget: &mut Budget,
    heal: &Heal,
    targets: &[usize],
    candidates: &[Vec<u16>],
) -> Option<Heal> {
    let target_set: HashSet<usize> = targets.iter().copied().collect();
    let mut found: Option<Heal> = None;
    for candidate in candidates {
        if !spend(budget, context) {
            return None;
        }
        let mut closers = heal.closers.clone();
        closers.extend_from_slice(candidate);
        let literal = literal_after_heal(
            &context.matched,
            context.literal,
            context.base,
            &closers,
            &target_set,
        );
        if let Some(literal) = literal {
            if found
                .as_ref()
                .is_none_or(|current| literal < current.literal)
            {
                found = Some(Heal {
                    closers,
                    literal,
                    targets: targets.to_vec(),
                });
            }
        }
    }
    found
}

// Closers for a group of open runs, innermost first, where up to `reusable`
// markers of the first closer come from a literal run already in the text.
// `None` when the group is too long to search: its markers are literal.
fn closer_candidates(runs: &[Run], group: &[usize], reusable: usize) -> Option<Vec<Vec<u16>>> {
    let first = &runs[group[0]];
    let mut own: Vec<u16> = Vec::new();
    own.extend(std::iter::repeat_n(
        first.marker,
        first.count.saturating_sub(reusable),
    ));
    let mut uniform = true;
    for &run_id in &group[1..] {
        let run = &runs[run_id];
        own.extend(std::iter::repeat_n(run.marker, run.count));
        uniform &= run.marker == first.marker;
    }
    if own.len() > MAX_DELIMITER_RUN {
        return None;
    }
    // Closers for openers of one marker merge into a single run, which the rule
    // of 3 may let close them all only at another length
    if uniform {
        let mut candidates = Vec::with_capacity(own.len() + reusable + 2);
        for length in 1..=own.len() + reusable + 1 {
            candidates.push(vec![first.marker; length]);
        }
        return Some(candidates);
    }
    let mut candidates = Vec::with_capacity(reusable + 1);
    for count in 0..=reusable {
        let mut candidate = vec![first.marker; count];
        candidate.extend_from_slice(&own);
        candidates.push(candidate);
    }
    Some(candidates)
}

// Two open runs of one kind are literal text, like globs or _id, _rev.
// When only double * or _ runs are open they pair off instead, since a closer
// that failed flanking in **Note:**text leaves an opener behind it that the
// author may still close. Tildes stay strict because GFM matches them in a
// separate pass.
fn without_duplicates(runs: &[Run], ids: &[usize]) -> Option<Vec<usize>> {
    let mut by_kind: HashMap<(u16, usize), Vec<usize>> = HashMap::new();
    for &run_id in ids {
        let key = (runs[run_id].marker, runs[run_id].count);
        by_kind.entry(key).or_default().push(run_id);
    }
    // Closing another kind can bury one run of a pair and expose the other
    if by_kind.len() > 1 && by_kind.len() < ids.len() {
        return None;
    }
    let mut healable: HashSet<usize> = HashSet::new();
    for group in by_kind.values() {
        let first = &runs[group[0]];
        if group.len() > 1 && (first.count == 1 || first.marker == MARKER_TILDE) {
            return None;
        }
        if group.len() % 2 == 1 {
            let mut last = group[0];
            for &run_id in &group[1..] {
                if runs[run_id].index > runs[last].index {
                    last = run_id;
                }
            }
            healable.insert(last);
        }
    }
    Some(
        ids.iter()
            .copied()
            .filter(|run_id| healable.contains(run_id))
            .collect(),
    )
}

fn try_group(
    context: &HealContext<'_>,
    runs_src: &[Run],
    budget: &mut Budget,
    heal: &mut Heal,
    group: &[usize],
) -> Option<bool> {
    let first = &runs_src[group[0]];
    let mut targets = heal.targets.clone();
    targets.extend(group.iter().map(|&run_id| runs_src[run_id].index));
    // A literal run the first closer would extend already supplies markers
    let reusable = if heal.closers.is_empty() {
        match context.trailing {
            Some(trailing) => {
                let trailing_run = &context.matched.runs[trailing];
                if trailing_run.marker == first.marker {
                    trailing_run.count.min(first.count.saturating_sub(1))
                } else {
                    0
                }
            }
            None => 0,
        }
    } else {
        0
    };
    let Some(candidates) = closer_candidates(runs_src, group, reusable) else {
        return Some(false);
    };
    let found = best_candidate(context, budget, heal, &targets, &candidates);
    match found {
        None if budget.remaining < 0 => None,
        None => Some(false),
        Some(found) => {
            *heal = found;
            Some(true)
        }
    }
}

// Closing one run can strand another behind the rule of 3 or nest it inside
// the same emphasis, so the greedy pass runs over every subset.
fn close_all(
    context: &HealContext<'_>,
    runs_src: &[Run],
    budget: &mut Budget,
    start: &Heal,
    chosen: &[usize],
) -> Option<Heal> {
    let mut heal = start.clone();

    for i in 0..chosen.len() {
        if i + 1 < chosen.len() {
            match try_group(context, runs_src, budget, &mut heal, &chosen[i..]) {
                None => return None,
                Some(true) => break,
                Some(false) => {}
            }
        }
        try_group(context, runs_src, budget, &mut heal, &chosen[i..i + 1])?;
    }
    Some(heal)
}

// A closer's flanking can depend on the closers after it, so each step tries
// every remaining closer at once before trying it alone.
fn extend_heal(
    context: &HealContext<'_>,
    start: Heal,
    runs_src: &[Run],
    open: &[usize],
    budget: &mut Budget,
) -> Option<Heal> {
    let mut runs: Vec<usize> = Vec::new();
    for &run_id in open {
        let run = &runs_src[run_id];
        // Dividers and disabled kinds can't heal, and need no gating work.
        if run.length > MAX_DELIMITER_RUN || !flag_enabled(run, context.flags) {
            continue;
        }
        if is_gated(context.base.text, run, &context.gates, runs_src) {
            continue;
        }
        runs.push(run_id);
        if runs.len() > MAX_OPEN_RUNS {
            return Some(start);
        }
    }
    // Openers on ended lines still count as duplicates, which mark the markers
    // on later lines as literal too
    let Some(healable) = without_duplicates(runs_src, &runs) else {
        return Some(start);
    };
    let healable: Vec<usize> = healable
        .into_iter()
        .filter(|&run_id| !line_ended(context.base.text, &runs_src[run_id]))
        .collect();

    // Largest subsets first, so a tie keeps the heal that closes more runs
    let mut subsets: Vec<Vec<usize>> = vec![Vec::new()];
    for &run_id in &healable {
        let mut added = Vec::with_capacity(subsets.len());
        for subset in &subsets {
            let mut next = subset.clone();
            next.push(run_id);
            added.push(next);
        }
        subsets.extend(added);
    }
    subsets.reverse();

    let mut best = start.clone();
    for subset in &subsets {
        if !subset.is_empty() {
            let heal = close_all(context, runs_src, budget, &start, subset)?;
            if heal.literal < best.literal {
                best = heal;
            }
        }
    }
    Some(best)
}

// Closers can change how authored runs flank and leave one open, so healing
// repeats until a round adds nothing.
fn heal_from(
    context: &HealContext<'_>,
    open: &[usize],
    budget: &mut Budget,
    targets: Vec<usize>,
) -> Option<Heal> {
    let mut heal = extend_heal(
        context,
        Heal {
            closers: Vec::new(),
            literal: context.literal,
            targets,
        },
        &context.matched.runs,
        open,
        budget,
    );
    while let Some(current) = &heal {
        let current = current.clone();
        if current.closers.is_empty() {
            break;
        }
        if !spend(budget, context) {
            return None;
        }
        let healed = match_healed(context.base, &current.closers);
        let reopened: Vec<usize> = healed
            .open
            .iter()
            .copied()
            .filter(|&run_id| healed.runs[run_id].index < context.insert_at)
            .collect();
        let next = extend_heal(context, current.clone(), &healed.runs, &reopened, budget);
        let same_closers = next
            .as_ref()
            .is_some_and(|next| next.closers == current.closers);
        heal = next;
        if heal.is_none() || same_closers {
            break;
        }
    }
    heal
}

fn heal_emphasis(text: &[u16], flags: EmphasisFlags) -> Vec<u16> {
    let insert_at = find_insertion_point(text);
    let matched = match_delimiter_runs(text, flags.inline_math);
    let trailing = matched
        .runs
        .last()
        .filter(|run| run.index + run.length == insert_at)
        .map(|_| matched.runs.len() - 1);
    let base = prepare_heal(text, insert_at, flags.inline_math);
    let gates = prepare_gates(text, insert_at, &matched);
    let context = HealContext {
        base: &base,
        flags,
        gates,
        insert_at,
        literal: matched.literal,
        matched,
        trailing,
    };
    let mut budget = Budget {
        remaining: MAX_HEAL_WORK,
    };
    let mut heal = heal_from(&context, &context.matched.open, &mut budget, Vec::new());

    // A trailing run that closes something may instead be literal text, with
    // the runs open before it still needing closers
    if let Some(trailing_id) = context.trailing {
        let trailing_run = context.matched.runs[trailing_id];
        if trailing_run.count < trailing_run.length {
            let prefix = match_delimiter_runs(&text[..trailing_run.index], flags.inline_math);
            let mut as_text = trailing_run;
            as_text.count = trailing_run.length;
            let streaming = trailing_run.count > 0 || trailing_run.closes_partially;
            let mut alternate_runs = prefix.runs.clone();
            alternate_runs.push(as_text);
            let alternate_trailing = alternate_runs.len() - 1;
            let alternate_literal = prefix.literal + as_text.count;
            let alternate = DelimiterMatch {
                literal: alternate_literal,
                open: prefix.open.clone(),
                pairs: prefix.pairs,
                runs: alternate_runs,
            };
            let alternate_gates = prepare_gates(text, insert_at, &alternate);
            let alternate_context = HealContext {
                base: context.base,
                flags,
                gates: alternate_gates,
                insert_at,
                literal: alternate_literal,
                matched: alternate,
                trailing: Some(alternate_trailing),
            };
            let alternative = heal_from(
                &alternate_context,
                &alternate_context.matched.open,
                &mut budget,
                if streaming {
                    Vec::new()
                } else {
                    vec![trailing_run.index]
                },
            );
            let Some(alternative) = alternative else {
                return text.to_vec();
            };
            // Reading the trailing run as text must not repair spans the author
            // already closed by re-pairing their runs
            let targets: HashSet<usize> = alternative.targets.iter().copied().collect();
            let healed = match_healed(context.base, &alternative.closers);
            let count_before: HashMap<usize, usize> = context
                .matched
                .runs
                .iter()
                .map(|run| (run.index, run.count))
                .collect();
            let keeps_authored_runs = healed.runs.iter().all(|run| {
                run.index >= trailing_run.index
                    || targets.contains(&run.index)
                    || run.count == count_before.get(&run.index).copied().unwrap_or(0)
            });
            let improves = heal
                .as_ref()
                .is_some_and(|current| alternative.literal < current.literal);
            if improves && keeps_authored_runs {
                heal = Some(alternative);
            }
        }
    }

    // A search past the budget means the markers are literal text
    match heal {
        Some(heal) => insert_at_point(text, insert_at, &heal.closers),
        None => text.to_vec(),
    }
}

pub fn handle_incomplete_emphasis(text: &[u16], flags: EmphasisFlags) -> Vec<u16> {
    if !flags.inline_code || Scan::new(text).open_span.is_none() {
        return heal_emphasis(text, flags);
    }

    // Emphasis closers must land after the code span closes, so close it first
    // and keep that only when emphasis needed healing too
    let closed = handle_incomplete_inline_code(text);
    if closed != text {
        let healed = heal_emphasis(&closed, flags);
        return if healed == closed {
            text.to_vec()
        } else {
            healed
        };
    }

    // A closer that breaks up a trailing backtick run would let the span close
    // after it, which would swallow the closer
    let healed = heal_emphasis(text, flags);
    if handle_incomplete_inline_code(&healed) == healed {
        healed
    } else {
        text.to_vec()
    }
}
