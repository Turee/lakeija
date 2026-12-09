//! Where hunks go in a file, and the file after them.
//!
//! Every hunk is placed against the file as it was before the patch. A hunk
//! with line numbers (a git diff's `@@ -l,s +l,s @@`) is placed at the fitting
//! place nearest to its numbers; one without them is placed after the
//! previous hunk, as the envelope always did. A hunk that fits nowhere may
//! still fit one context line off, if only one place fits so; such a hunk is
//! reported as fuzzy. A hunk with no place fails with the closest place of the
//! file shown. Once every hunk has a place, overlaps are refused and the
//! hunks are applied in file order.

use super::{Hunk, HunkLine};

/// One line of a file, without its line ending.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    text: String,
    /// Whether the line ends in `\r\n` rather than `\n`.
    cr: bool,
}

/// A file split into lines.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileLines {
    lines: Vec<Line>,
    final_newline: bool,
    /// Whether the file uses `\r\n`; new lines get it.
    crlf: bool,
}

impl FileLines {
    fn split(text: &str) -> Self {
        let crlf = text.contains("\r\n");
        let final_newline = text.ends_with('\n');
        let mut parts: Vec<&str> = text.split('\n').collect();
        if final_newline || text.is_empty() {
            parts.pop();
        }
        let count = parts.len();
        let lines = parts
            .into_iter()
            .enumerate()
            .map(|(i, part)| {
                // The last line of a file without a final newline has no
                // ending yet: it takes the file's if it gets one.
                let open = i + 1 == count && !final_newline;
                match part.strip_suffix('\r') {
                    Some(text) if !open => Line {
                        text: text.to_owned(),
                        cr: true,
                    },
                    _ => Line {
                        text: part.to_owned(),
                        cr: open && crlf,
                    },
                }
            })
            .collect();
        Self {
            lines,
            final_newline,
            crlf,
        }
    }

    fn join(&self) -> String {
        let mut out = String::new();
        let count = self.lines.len();
        for (i, line) in self.lines.iter().enumerate() {
            out.push_str(&line.text);
            if i + 1 < count || self.final_newline {
                out.push_str(if line.cr { "\r\n" } else { "\n" });
            }
        }
        out
    }

    fn texts(&self) -> Vec<&str> {
        self.lines.iter().map(|line| line.text.as_str()).collect()
    }
}

/// Why the hunks of a file cannot be applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MatchError {
    /// A hunk has no place in the file.
    Hunk {
        /// 1-based number of the hunk among the file's hunks.
        number: usize,
        total: usize,
        /// The hunk's `@@` line, for a git diff.
        header: Option<String>,
        message: String,
    },
    /// Two hunks change the same lines.
    Overlap {
        first: usize,
        second: usize,
        total: usize,
        /// 1-based line of the file where they meet.
        line: usize,
    },
}

impl MatchError {
    /// The message for the file shown as `path`, ending in "Nothing was
    /// changed."
    pub(crate) fn describe(&self, path: &str) -> String {
        match self {
            MatchError::Hunk {
                number,
                total,
                header,
                message,
            } => {
                let header = header
                    .as_ref()
                    .map(|header| format!(" (`{header}`)"))
                    .unwrap_or_default();
                format!(
                    "{path}: hunk {number} of {total}{header} {message}Read the file with cat, \
                     copy the lines exactly, and try again. Nothing was changed."
                )
            }
            MatchError::Overlap {
                first,
                second,
                total,
                line,
            } => format!(
                "{path}: hunks {first} and {second} of {total} overlap at line {line}; \
                 make them one hunk. Nothing was changed."
            ),
        }
    }
}

/// The three ways two lines match, loosest last.
fn same(pass: usize, a: &str, b: &str) -> bool {
    match pass {
        0 => a == b,
        1 => a.trim_end() == b.trim_end(),
        _ => a.trim() == b.trim(),
    }
}

fn fits(lines: &[&str], expected: &[&str], pass: usize, at: usize) -> bool {
    expected
        .iter()
        .enumerate()
        .all(|(k, line)| same(pass, lines[at + k], line))
}

/// The first place at or after `from` where `expected` fits, in the first
/// pass that finds one. With `at_end`, the place at the end of the file wins
/// in its pass.
fn find_from(lines: &[&str], expected: &[&str], from: usize, at_end: bool) -> Option<usize> {
    let n = expected.len();
    if n > lines.len() {
        return None;
    }
    let last = lines.len() - n;
    for pass in 0..3 {
        if at_end && last >= from && fits(lines, expected, pass, last) {
            return Some(last);
        }
        if let Some(i) = (from..=last).find(|&i| fits(lines, expected, pass, i)) {
            return Some(i);
        }
    }
    None
}

/// The place where `expected` fits nearest to `target`, the earlier of two
/// equally near, in the first pass that finds one.
fn find_nearest(lines: &[&str], expected: &[&str], target: i64) -> Option<usize> {
    let n = expected.len();
    if n > lines.len() {
        return None;
    }
    (0..3).find_map(|pass| {
        (0..=lines.len() - n)
            .filter(|&i| fits(lines, expected, pass, i))
            .min_by_key(|&i| ((i as i64 - target).abs(), i))
    })
}

/// How a hunk was placed when it fits only with one context line off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fuzz {
    /// The hunk's line with this index, a context line, is not in the file.
    Skip(usize),
    /// The file has one line that the hunk lacks, just before the hunk's
    /// expected line with this index.
    Extra(usize),
}

/// One step of applying a placed hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Keep the file's line with this index.
    Keep(usize),
    /// Drop the file's line with this index.
    Remove(usize),
    /// Add the hunk's line with this index.
    Add(usize),
}

/// The steps that apply `hunk` at `start` of the file. A line the file has
/// and the hunk lacks is kept, after the lines the hunk adds before the next
/// expected line.
fn steps(hunk: &Hunk, start: usize, fuzz: Option<Fuzz>) -> Vec<Step> {
    let mut out = Vec::with_capacity(hunk.lines.len() + 1);
    let mut at = start;
    let mut seen = 0;
    for (index, line) in hunk.lines.iter().enumerate() {
        let remove = match line {
            HunkLine::Add(_) => {
                out.push(Step::Add(index));
                continue;
            }
            HunkLine::Context(_) => false,
            HunkLine::Remove(_) => true,
        };
        if fuzz == Some(Fuzz::Extra(seen)) {
            out.push(Step::Keep(at));
            at += 1;
        }
        seen += 1;
        if fuzz == Some(Fuzz::Skip(index)) {
            continue;
        }
        out.push(if remove {
            Step::Remove(at)
        } else {
            Step::Keep(at)
        });
        at += 1;
    }
    out
}

/// What steps do to the file: the lines removed, and each added line with
/// the file line it goes before. Kept lines change nothing, so two fits with
/// the same effect are one. `end` is the file line after the steps.
fn effect(steps: &[Step], end: usize) -> Vec<(usize, Option<usize>)> {
    let mut out = Vec::new();
    let mut next = end;
    // Walk backwards so each added line knows the file line after it.
    for step in steps.iter().rev() {
        match *step {
            Step::Keep(line) => next = line,
            Step::Remove(line) => {
                out.push((line, None));
                next = line;
            }
            Step::Add(index) => out.push((next, Some(index))),
        }
    }
    out.reverse();
    out
}

/// A place where a hunk fits with one context line off.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FuzzyFit {
    start: usize,
    end: usize,
    fuzz: Fuzz,
    steps: Vec<Step>,
}

/// The places at or after `from` where `hunk` fits with one context line
/// off, whitespace ignored: one of its context lines left out, or one file
/// line inside its span added. Removed lines always match. Fits that change
/// the file the same way count once, the first found standing for them: a
/// file line the hunk lacks is looked for first. The search stops at the
/// second.
fn find_fuzzy(lines: &[&str], hunk: &Hunk, from: usize) -> Vec<FuzzyFit> {
    let expected: Vec<(usize, &str, bool)> = hunk
        .lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| match line {
            HunkLine::Context(text) => Some((index, text.as_str(), true)),
            HunkLine::Remove(text) => Some((index, text.as_str(), false)),
            HunkLine::Add(_) => None,
        })
        .collect();
    let texts: Vec<&str> = expected.iter().map(|(_, text, _)| *text).collect();
    let count = texts.len();
    let mut found: Vec<FuzzyFit> = Vec::new();
    let mut add = |start: usize, end: usize, fuzz: Fuzz| {
        let fit = FuzzyFit {
            start,
            end,
            fuzz,
            steps: steps(hunk, start, Some(fuzz)),
        };
        let same_effect = effect(&fit.steps, end);
        if !found
            .iter()
            .any(|other| effect(&other.steps, other.end) == same_effect)
        {
            found.push(fit);
        }
        found.len() > 1
    };
    if let Some(last) = lines.len().checked_sub(count + 1) {
        for before in 1..count {
            for start in from..=last {
                if fits(lines, &texts[..before], 2, start)
                    && fits(lines, &texts[before..], 2, start + before + 1)
                    && add(start, start + count + 1, Fuzz::Extra(before))
                {
                    return found;
                }
            }
        }
    }
    if count >= 2 {
        for (k, &(index, _, context)) in expected.iter().enumerate() {
            if !context {
                continue;
            }
            let rest: Vec<&str> = texts
                .iter()
                .enumerate()
                .filter(|&(j, _)| j != k)
                .map(|(_, text)| *text)
                .collect();
            let Some(last) = lines.len().checked_sub(rest.len()) else {
                continue;
            };
            for start in from..=last {
                if fits(lines, &rest, 2, start) && add(start, start + rest.len(), Fuzz::Skip(index))
                {
                    return found;
                }
            }
        }
    }
    found
}

/// What a fuzzy fit tolerated, for the report.
fn fuzz_note(lines: &[&str], hunk: &Hunk, fit: &FuzzyFit) -> String {
    match fit.fuzz {
        Fuzz::Skip(index) => {
            let text = match &hunk.lines[index] {
                HunkLine::Context(text) | HunkLine::Remove(text) | HunkLine::Add(text) => text,
            };
            // The file lines placed before the skipped one.
            let before = hunk.lines[..index]
                .iter()
                .filter(|line| !matches!(line, HunkLine::Add(_)))
                .count();
            let at = fit.start + before;
            let place = if at == 0 {
                "before line 1".to_owned()
            } else {
                format!("after line {at}")
            };
            format!("context line `{text}` is not in the file ({place}); applied without it")
        }
        Fuzz::Extra(before) => {
            let at = fit.start + before;
            format!(
                "line {} of the file, `{}`, is not in the hunk; it was kept",
                at + 1,
                lines[at]
            )
        }
    }
}

/// The one fuzzy fit at or after `from`, or the starts of every fit found
/// (none, or more than one place).
fn unique_fuzzy(lines: &[&str], hunk: &Hunk, from: usize) -> Result<FuzzyFit, Vec<usize>> {
    let mut fits = find_fuzzy(lines, hunk, from);
    if fits.len() == 1 {
        Ok(fits.remove(0))
    } else {
        Err(fits.iter().map(|fit| fit.start).collect())
    }
}

/// At most this many expected lines, and file lines, are shown when a hunk
/// fails, so the message stays near 40 lines.
const SHOWN: usize = 15;

/// The lines `lo..hi` of `count` to show, around `focus`.
fn shown(count: usize, focus: usize) -> (usize, usize) {
    if count <= SHOWN {
        (0, count)
    } else {
        let lo = focus.saturating_sub(5).min(count - SHOWN);
        (lo, lo + SHOWN)
    }
}

/// The place of the file most like `expected`: the most lines equal,
/// whitespace ignored, then nearest to `target`, then the earlier. `None`
/// when no place has a single equal line.
fn closest(lines: &[&str], expected: &[&str], target: usize) -> Option<usize> {
    let width = expected.len().min(lines.len());
    if width == 0 {
        return None;
    }
    (0..=lines.len() - width)
        .map(|start| {
            let score = (0..width)
                .filter(|&i| same(2, lines[start + i], expected[i]))
                .count();
            (start, score)
        })
        .filter(|&(_, score)| score > 0)
        .min_by_key(|&(start, score)| (std::cmp::Reverse(score), start.abs_diff(target), start))
        .map(|(start, _)| start)
}

/// The message for a hunk with no place: the expected lines, the closest
/// place of the file with its line numbers and its first differing line
/// marked, and, when fuzz found several places, which. `target` is where the
/// hunk was looked for.
fn no_place(lines: &[&str], expected: &[&str], target: usize, ambiguous: &[usize]) -> String {
    let count = expected.len();
    let start = closest(lines, expected, target);
    let first_diff = start.and_then(|start| {
        (0..count).find(|&i| start + i >= lines.len() || !same(2, lines[start + i], expected[i]))
    });
    let (lo, hi) = shown(count, first_diff.unwrap_or(0));

    let mut out = String::from("did not match. These lines were expected, in this order:\n");
    if lo > 0 {
        out.push_str(&format!("  ... ({lo} lines before)\n"));
    }
    for line in &expected[lo..hi] {
        out.push_str(&format!("  {line}\n"));
    }
    if hi < count {
        out.push_str(&format!("  ... ({} more lines)\n", count - hi));
    }
    match (start, first_diff) {
        (None, _) => {
            out.push_str("No place in the file has any of these lines in this order.\n");
        }
        (Some(start), None) => out.push_str(&format!(
            "They stand at lines {}-{}, before the previous hunk or the anchor; the hunks of a \
             file apply in file order.\n",
            start + 1,
            start + count
        )),
        (Some(start), Some(diff)) => {
            let end = (start + count).min(lines.len());
            out.push_str(&format!(
                "The closest place in the file is lines {}-{end}; > marks the first line that \
                 differs:\n",
                start + 1
            ));
            let (first, last) = (start + lo, (start + hi).min(lines.len()));
            let width = last.to_string().len();
            for (at, line) in lines.iter().enumerate().take(last).skip(first) {
                let mark = if at == start + diff { '>' } else { ' ' };
                out.push_str(&format!("{mark} {:>width$} | {line}\n", at + 1));
            }
            let wanted = expected[diff];
            if start + diff < lines.len() {
                out.push_str(&format!(
                    "Line {} of the file is `{}`, where the hunk expects `{wanted}`.\n",
                    start + diff + 1,
                    lines[start + diff]
                ));
            } else {
                out.push_str(&format!(
                    "The file ends at line {}, where the hunk expects `{wanted}`.\n",
                    lines.len()
                ));
            }
        }
    }
    let mut starts: Vec<usize> = ambiguous.to_vec();
    starts.dedup();
    match starts.as_slice() {
        [] => {}
        [one] if ambiguous.len() > 1 => out.push_str(&format!(
            "With one context line off, they fit at line {} in more than one way; give the \
             context lines exactly.\n",
            one + 1
        )),
        [one, two, ..] => out.push_str(&format!(
            "With one context line off, they fit more than one place (at lines {} and {}); add \
             context lines that tell them apart.\n",
            one + 1,
            two + 1
        )),
        _ => {}
    }
    out
}

/// Where one hunk goes: the original lines `start..end` are replaced, by
/// `steps`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    index: usize,
    start: usize,
    end: usize,
    steps: Vec<Step>,
}

/// A file after its hunks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Applied {
    pub text: String,
    /// For each hunk placed only with one context line off:
    /// `hunk <n> of <m>: <what was tolerated>`.
    pub fuzzy: Vec<String>,
}

/// Apply `hunks` to the text of a file. Lines are compared without their line
/// ending. Lines the hunk keeps stay as they are in the file; new lines take
/// the file's ending (CRLF or LF) unless the patch carries its own. A missing
/// final newline stays missing unless a hunk at the end of the file says
/// otherwise.
pub(crate) fn apply_hunks(text: &str, hunks: &[Hunk]) -> Result<Applied, MatchError> {
    if hunks.is_empty() {
        return Ok(Applied {
            text: text.to_owned(),
            fuzzy: Vec::new(),
        });
    }
    let file = FileLines::split(text);
    let lines = file.texts();
    let total = hunks.len();

    let mut places = Vec::with_capacity(total);
    let mut fuzzy = Vec::new();
    let mut cursor = 0;
    let mut drift: i64 = 0;
    for (index, hunk) in hunks.iter().enumerate() {
        let fail = |message: String| MatchError::Hunk {
            number: index + 1,
            total,
            header: hunk.header.clone(),
            message,
        };
        let expected = hunk.expected();
        // Where the hunk goes, and the fuzzy fit that put it there.
        let (start, fit) = match hunk.hint {
            Some(hint) if expected.is_empty() => {
                let at = hint.old_start as i64 + drift;
                if at < 0 || at as usize > lines.len() {
                    return Err(fail(format!(
                        "adds lines after line {}, but the file has {} lines.\n",
                        hint.old_start,
                        lines.len()
                    )));
                }
                (at as usize, None)
            }
            Some(hint) => {
                let stated = hint.old_start.saturating_sub(1) as i64;
                let target = (stated + drift).max(0) as usize;
                let placed = match find_nearest(&lines, &expected, target as i64) {
                    Some(found) => (found, None),
                    None => {
                        let fit = unique_fuzzy(&lines, hunk, 0)
                            .map_err(|starts| fail(no_place(&lines, &expected, target, &starts)))?;
                        (fit.start, Some(fit))
                    }
                };
                drift = placed.0 as i64 - stated;
                placed
            }
            None => {
                let mut from = cursor;
                if let Some(anchor) = &hunk.anchor {
                    let found = (0..3).find_map(|pass| {
                        (from..lines.len()).find(|&i| same(pass, lines[i], anchor))
                    });
                    match found {
                        Some(i) => from = i + 1,
                        None => {
                            return Err(fail(format!(
                                "has the anchor line `@@ {anchor}`, which was not found at or \
                                 after line {}.\n",
                                from + 1
                            )));
                        }
                    }
                }
                // A git diff's hunk without numbers may come before the
                // previous one.
                let git = hunk.no_newline.is_some();
                if expected.is_empty() {
                    if hunk.anchor.is_some() && !hunk.at_end {
                        (from, None)
                    } else {
                        (lines.len(), None)
                    }
                } else {
                    let found = find_from(&lines, &expected, from, hunk.at_end)
                        .or_else(|| git.then(|| find_from(&lines, &expected, 0, false))?);
                    match found {
                        Some(found) => (found, None),
                        None => {
                            let fit = unique_fuzzy(&lines, hunk, if git { 0 } else { from })
                                .map_err(|starts| {
                                    fail(no_place(&lines, &expected, from, &starts))
                                })?;
                            (fit.start, Some(fit))
                        }
                    }
                }
            }
        };
        let place = match fit {
            Some(fit) => {
                fuzzy.push(format!(
                    "hunk {} of {total}: {}",
                    index + 1,
                    fuzz_note(&lines, hunk, &fit)
                ));
                Place {
                    index,
                    start: fit.start,
                    end: fit.end,
                    steps: fit.steps,
                }
            }
            None => Place {
                index,
                start,
                end: start + expected.len(),
                steps: steps(hunk, start, None),
            },
        };
        cursor = place.end;
        places.push(place);
    }

    places.sort_by_key(|place| (place.start, place.end, place.index));
    for pair in places.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if b.start < a.end {
            return Err(MatchError::Overlap {
                first: a.index.min(b.index) + 1,
                second: a.index.max(b.index) + 1,
                total,
                line: b.start + 1,
            });
        }
    }

    let mut out: Vec<Line> = Vec::with_capacity(file.lines.len());
    let mut at = 0;
    for place in &places {
        let hunk = &hunks[place.index];
        out.extend_from_slice(&file.lines[at..place.start]);
        for step in &place.steps {
            match *step {
                Step::Keep(line) => out.push(file.lines[line].clone()),
                Step::Remove(_) => {}
                Step::Add(line) => {
                    if let HunkLine::Add(text) = &hunk.lines[line] {
                        out.push(new_line(text, hunk.endings, file.crlf));
                    }
                }
            }
        }
        at = place.end;
    }
    out.extend_from_slice(&file.lines[at..]);

    let final_newline = if hunks[0].no_newline.is_some() {
        // A git diff says at its last line whether the file ends in a newline.
        places
            .iter()
            .rev()
            .find(|place| place.end == file.lines.len())
            .and_then(|place| hunks[place.index].no_newline)
            .map(|no_newline| !no_newline.new)
            .unwrap_or(file.final_newline || file.lines.is_empty())
    } else {
        file.final_newline
            || file.lines.is_empty()
            || out.last().map(|line| &line.text) != file.lines.last().map(|line| &line.text)
    };
    let result = FileLines {
        lines: out,
        final_newline,
        crlf: file.crlf,
    };
    Ok(Applied {
        text: result.join(),
        fuzzy,
    })
}

/// A line the hunk adds. When the patch carries its own line endings, a line
/// ending in `\r` is a CRLF line and any other an LF line.
fn new_line(text: &str, endings: bool, crlf: bool) -> Line {
    match text.strip_suffix('\r') {
        Some(text) if endings => Line {
            text: text.to_owned(),
            cr: true,
        },
        _ => Line {
            text: text.to_owned(),
            cr: !endings && crlf,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Hint, NoNewline};
    use super::*;

    fn line(text: &str) -> HunkLine {
        let (kind, rest) = text.split_at(1);
        match kind {
            " " => HunkLine::Context(rest.to_owned()),
            "-" => HunkLine::Remove(rest.to_owned()),
            "+" => HunkLine::Add(rest.to_owned()),
            _ => panic!("{text}"),
        }
    }

    /// A git-diff hunk with `old_start` as its hint (`None`: a bare `@@`).
    fn hunk(old_start: Option<usize>, lines: &[&str]) -> Hunk {
        let mut hunk = Hunk::sequential(None);
        hunk.lines = lines.iter().map(|text| line(text)).collect();
        hunk.hint = old_start.map(|old_start| Hint { old_start });
        hunk.no_newline = Some(NoNewline::default());
        hunk
    }

    fn numbered(count: usize) -> String {
        (1..=count).map(|i| format!("{i}\n")).collect()
    }

    fn apply(text: &str, hunks: &[Hunk]) -> Result<String, MatchError> {
        apply_hunks(text, hunks).map(|applied| applied.text)
    }

    /// An envelope hunk: no numbers, placed after the previous one.
    fn sequential(lines: &[&str]) -> Hunk {
        let mut hunk = Hunk::sequential(None);
        hunk.lines = lines.iter().map(|text| line(text)).collect();
        hunk
    }

    fn message(error: MatchError) -> String {
        match error {
            MatchError::Hunk { message, .. } => message,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_context_line_too_many_is_left_out() {
        let lines = [" a", " invented", "-b", "+B", " c"];
        for hunk in [hunk(Some(1), &lines), sequential(&lines)] {
            let applied = apply_hunks("a\nb\nc\n", &[hunk]).unwrap();
            assert_eq!(applied.text, "a\nB\nc\n");
            assert_eq!(applied.fuzzy.len(), 1, "{applied:?}");
            let note = &applied.fuzzy[0];
            assert!(note.starts_with("hunk 1 of 1: "), "{note}");
            assert!(note.contains("`invented`"), "{note}");
            assert!(note.contains("after line 1"), "{note}");
        }
    }

    #[test]
    fn a_context_line_missing_keeps_the_files_line() {
        let lines = [" a", "-b", "+B", " c"];
        for hunk in [hunk(Some(1), &lines), sequential(&lines)] {
            let applied = apply_hunks("a\n\nb\nc\n", &[hunk]).unwrap();
            assert_eq!(applied.text, "a\n\nB\nc\n");
            let note = &applied.fuzzy[0];
            assert!(note.contains("line 2 of the file, ``,"), "{note}");
        }
    }

    #[test]
    fn a_kept_line_comes_after_the_added_ones() {
        let applied =
            apply_hunks("a\nb\nX\nc\n", &[hunk(Some(1), &[" a", "-b", "+B", " c"])]).unwrap();
        assert_eq!(applied.text, "a\nB\nX\nc\n");
    }

    #[test]
    fn fuzz_ignores_whitespace_but_keeps_the_files_lines() {
        let applied = apply_hunks(
            "  a\n  b\n  c\n",
            &[hunk(Some(1), &[" a", " made up", "-b", "+  B", " c"])],
        )
        .unwrap();
        assert_eq!(applied.text, "  a\n  B\n  c\n");
    }

    #[test]
    fn exact_and_whitespace_matches_are_not_fuzzy() {
        let applied = apply_hunks("a\nb \n", &[hunk(Some(1), &[" a", "-b", "+B"])]).unwrap();
        assert_eq!(applied.text, "a\nB\n");
        assert!(applied.fuzzy.is_empty(), "{applied:?}");
    }

    #[test]
    fn two_fuzzy_places_fail() {
        let file = "a\nb\nc\n-\na\nb\nc\n";
        let error = apply(
            file,
            &[hunk(Some(1), &[" a", " invented", "-b", "+B", " c"])],
        )
        .unwrap_err();
        let text = message(error);
        assert!(text.contains("more than one place"), "{text}");
        assert!(text.contains("lines 1 and 5"), "{text}");
    }

    #[test]
    fn a_removed_line_is_never_fuzzed() {
        // Leaving out the removed line would fit; it must not.
        let error = apply("a\nc\n", &[hunk(Some(1), &[" a", "-b", "+B", " c"])]).unwrap_err();
        assert!(matches!(error, MatchError::Hunk { .. }), "{error:?}");
        // Nor is a removed line the file line the hunk lacks: two lines off.
        let error = apply("a\nb\nc\n", &[hunk(Some(1), &[" a", "-x", "-c"])]).unwrap_err();
        assert!(matches!(error, MatchError::Hunk { .. }), "{error:?}");
    }

    #[test]
    fn only_one_line_is_forgiven() {
        let error = apply(
            "a\nb\nc\n",
            &[hunk(Some(1), &[" a", " one", " two", "-b", "+B", " c"])],
        )
        .unwrap_err();
        assert!(matches!(error, MatchError::Hunk { .. }), "{error:?}");
    }

    #[test]
    fn the_closest_place_is_shown() {
        let mut failing = hunk(Some(1), &[" one", "-two", " three"]);
        failing.header = Some("@@ -1,3 +1,2 @@".into());
        let error = apply_hunks("one\nTWO\nthree\n", &[failing]).unwrap_err();
        let text = error.describe("a.txt");
        assert!(
            text.contains(
                "The closest place in the file is lines 1-3; > marks the first line that \
                 differs:\n  1 | one\n> 2 | TWO\n  3 | three\n"
            ),
            "{text}"
        );
        assert!(
            text.contains("Line 2 of the file is `TWO`, where the hunk expects `two`."),
            "{text}"
        );
        assert!(text.ends_with("Nothing was changed."), "{text}");
    }

    #[test]
    fn the_closest_place_prefers_the_hint() {
        let file = "a\nx\n-\n-\n-\na\ny\n";
        let text = message(apply(file, &[hunk(Some(6), &[" a", "-b"])]).unwrap_err());
        assert!(text.contains("lines 6-7"), "{text}");
        assert!(text.contains("> 7 | y"), "{text}");
    }

    #[test]
    fn nothing_close_says_so() {
        let text = message(apply("a\n", &[hunk(Some(1), &["-zzz"])]).unwrap_err());
        assert!(text.contains("No place in the file"), "{text}");
    }

    #[test]
    fn a_long_hunk_gives_a_short_message() {
        let file: String = (1..=100).map(|i| format!("line {i}\n")).collect();
        let lines: Vec<String> = (21..=80)
            .map(|i| {
                if i == 50 {
                    " line fifty".to_owned()
                } else {
                    format!(" line {i}")
                }
            })
            .chain(["+new".to_owned()])
            .collect();
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let error = apply(&file, &[hunk(Some(21), &refs)]).unwrap_err();
        let text = error.describe("a.txt");
        assert!(
            text.lines().count() <= 40,
            "{}\n{text}",
            text.lines().count()
        );
        assert!(text.contains("> 50 | line 50"), "{text}");
        assert!(text.contains("  line fifty\n"), "{text}");
        assert!(text.contains("lines before"), "{text}");
        assert!(text.contains("more lines"), "{text}");
    }

    #[test]
    fn an_envelope_hunk_before_the_previous_one_says_so() {
        let hunks = [sequential(&["-b", "+B"]), sequential(&["-a", "+A"])];
        let text = message(apply("a\nb\n", &hunks).unwrap_err());
        assert!(text.contains("before the previous hunk"), "{text}");
    }

    #[test]
    fn wrong_line_numbers_are_a_hint() {
        let file = numbered(20);
        let result = apply(&file, &[hunk(Some(40), &[" 12", "-13", "+x", " 14"])]).unwrap();
        assert_eq!(result, file.replace("13\n", "x\n"));
    }

    #[test]
    fn the_place_nearest_the_hint_wins() {
        let mut file = String::new();
        for i in 1..=60 {
            file.push_str(if i == 5 || i == 50 {
                "a\nb\nc\n"
            } else {
                "-\n"
            });
        }
        // a, b, c stand at lines 5-7 and 52-54.
        let result = apply(&file, &[hunk(Some(48), &[" a", "-b", "+B", " c"])]).unwrap();
        let lines: Vec<&str> = result.lines().collect();
        assert_eq!((lines[5], lines[52]), ("b", "B"));
        let result = apply(&file, &[hunk(Some(10), &[" a", "-b", "+B", " c"])]).unwrap();
        let lines: Vec<&str> = result.lines().collect();
        assert_eq!((lines[5], lines[52]), ("B", "b"));
    }

    #[test]
    fn equally_near_places_go_to_the_earlier() {
        let file = "x\n-\n-\n-\nx\n";
        let result = apply(file, &[hunk(Some(3), &["-x", "+y"])]).unwrap();
        assert_eq!(result, "y\n-\n-\n-\nx\n");
    }

    #[test]
    fn the_drift_of_the_previous_hunk_shifts_the_hint() {
        // Every number is 10 too high; the second hunk's block also stands
        // further on, nearer its stated (wrong) line.
        let mut file = String::from("x\n");
        file.push_str(&"-\n".repeat(8));
        file.push_str("dup\n");
        file.push_str(&"-\n".repeat(9));
        file.push_str("dup\n");
        // x is line 1, dup lines 10 and 20.
        let hunks = [
            hunk(Some(11), &["-x", "+X"]),
            hunk(Some(20), &["-dup", "+DUP"]),
        ];
        let result = apply(&file, &hunks).unwrap();
        let lines: Vec<&str> = result.lines().collect();
        assert_eq!((lines[0], lines[9], lines[19]), ("X", "DUP", "dup"));
    }

    #[test]
    fn a_strict_match_far_away_beats_a_loose_one_near() {
        let mut file = String::from("  a\n");
        file.push_str(&"-\n".repeat(30));
        file.push_str("a\n");
        let result = apply(&file, &[hunk(Some(1), &["-a", "+b"])]).unwrap();
        assert!(
            result.starts_with("  a\n") && result.ends_with("b\n"),
            "{result}"
        );
    }

    #[test]
    fn hunks_out_of_order_apply() {
        let file = numbered(40);
        let hunks = [
            hunk(Some(29), &[" 29", "-30", "+thirty", " 31"]),
            hunk(Some(2), &[" 2", "-3", "+three", " 4"]),
        ];
        let result = apply(&file, &hunks).unwrap();
        assert_eq!(
            result,
            file.replace("\n3\n", "\nthree\n")
                .replace("30\n", "thirty\n")
        );
    }

    #[test]
    fn overlapping_hunks_fail_naming_both() {
        let file = numbered(10);
        let hunks = [
            hunk(Some(4), &[" 4", "-5", "+five"]),
            hunk(Some(5), &["-5", "+FIVE", " 6"]),
        ];
        let error = apply(&file, &hunks).unwrap_err();
        assert_eq!(
            error,
            MatchError::Overlap {
                first: 1,
                second: 2,
                total: 2,
                line: 5
            }
        );
        let text = error.describe("a.txt");
        assert!(
            text.contains("a.txt") && text.contains("hunks 1 and 2"),
            "{text}"
        );
        assert!(text.ends_with("Nothing was changed."), "{text}");
    }

    #[test]
    fn an_insertion_without_context_goes_after_its_line() {
        assert_eq!(
            apply("a\nb\n", &[hunk(Some(1), &["+x"])]).unwrap(),
            "a\nx\nb\n"
        );
        assert_eq!(
            apply("a\nb\n", &[hunk(Some(0), &["+x"])]).unwrap(),
            "x\na\nb\n"
        );
        let error = apply("a\nb\n", &[hunk(Some(3), &["+x"])]).unwrap_err();
        assert!(matches!(error, MatchError::Hunk { .. }), "{error:?}");
    }

    #[test]
    fn a_bare_hunk_takes_the_first_place_after_the_previous() {
        let file = "x\nmid\nx\n";
        let hunks = [hunk(None, &["-mid", "+MID"]), hunk(None, &["-x", "+y"])];
        assert_eq!(apply(file, &hunks).unwrap(), "x\nMID\ny\n");
        // ... or else the first in the file.
        let hunks = [hunk(None, &["-x", "+y"]), hunk(None, &["-mid", "+MID"])];
        assert_eq!(apply(file, &hunks).unwrap(), "y\nMID\nx\n");
    }

    #[test]
    fn no_newline_at_the_end_follows_the_diff() {
        let mut changed = hunk(Some(2), &[" a", "-b", "+c"]);
        changed.no_newline = Some(NoNewline {
            old: true,
            new: true,
        });
        assert_eq!(apply("a\nb", &[changed]).unwrap(), "a\nc");

        let mut added = hunk(Some(1), &["-a", "+a"]);
        added.no_newline = Some(NoNewline {
            old: true,
            new: false,
        });
        assert_eq!(apply("a", &[added]).unwrap(), "a\n");

        let mut removed = hunk(Some(1), &[" a", "-b", "+b"]);
        removed.no_newline = Some(NoNewline {
            old: false,
            new: true,
        });
        assert_eq!(apply("a\nb\n", &[removed]).unwrap(), "a\nb");

        // A hunk away from the end keeps the file's own ending.
        assert_eq!(
            apply("a\nb\nc", &[hunk(Some(1), &["-a", "+A", " b"])]).unwrap(),
            "A\nb\nc"
        );
    }

    #[test]
    fn crlf_is_kept_and_given_to_new_lines() {
        let result = apply("a\r\nb\r\n", &[hunk(Some(1), &[" a", "+x", " b"])]).unwrap();
        assert_eq!(result, "a\r\nx\r\nb\r\n");
    }

    #[test]
    fn a_patch_with_its_own_endings_keeps_them() {
        let mut carrying = hunk(Some(1), &[" a", "+x\r", "+y", " b"]);
        carrying.endings = true;
        let result = apply("a\r\nb\r\n", &[carrying]).unwrap();
        assert_eq!(result, "a\r\nx\r\ny\nb\r\n");
    }

    #[test]
    fn a_failed_hunk_names_its_header() {
        let mut failing = hunk(Some(1), &["-zzz", "+y"]);
        failing.header = Some("@@ -1 +1 @@".into());
        let error = apply("a\n", &[hunk(Some(1), &["-a", "+b"]), failing]).unwrap_err();
        let text = error.describe("f.txt");
        assert!(
            text.starts_with("f.txt: hunk 2 of 2 (`@@ -1 +1 @@`)"),
            "{text}"
        );
        assert!(text.contains("  zzz\n"), "{text}");
    }

    #[test]
    fn envelope_hunks_apply_in_sequence() {
        let mut first = Hunk::sequential(None);
        first.lines = vec![line("-a"), line("+b")];
        let mut second = Hunk::sequential(None);
        second.lines = vec![line("-zzz"), line("+y")];
        let error = apply("a\n", &[first.clone(), second]).unwrap_err();
        assert!(
            matches!(error, MatchError::Hunk { number: 2, total: 2, ref message, .. } if message.contains("zzz"))
        );
        let mut after = Hunk::sequential(None);
        after.lines = vec![line(" b"), line("+c")];
        assert_eq!(apply("a\nb", &[after]).unwrap(), "a\nb\nc\n");
        assert_eq!(apply("a\nb\n", &[first]).unwrap(), "b\nb\n");
    }
}
