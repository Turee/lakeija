//! Where hunks go in a file, and the file after them.
//!
//! Every hunk is placed against the file as it was before the patch. A hunk
//! with line numbers (a git diff's `@@ -l,s +l,s @@`) is placed at the fitting
//! place nearest to its numbers; one without them is placed after the
//! previous hunk, as the envelope always did. Once every hunk has a place,
//! overlaps are refused and the hunks are applied in file order.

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

fn not_found(expected: &[&str]) -> String {
    let quoted: String = expected.iter().map(|line| format!("  {line}\n")).collect();
    format!("did not match. These lines were expected, in this order:\n{quoted}")
}

/// Where one hunk goes: the original lines `start..end` are replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Place {
    index: usize,
    start: usize,
    end: usize,
}

/// Apply `hunks` to the text of a file. Lines are compared without their line
/// ending. Lines the hunk keeps stay as they are in the file; new lines take
/// the file's ending (CRLF or LF) unless the patch carries its own. A missing
/// final newline stays missing unless a hunk at the end of the file says
/// otherwise.
pub(crate) fn apply_hunks(text: &str, hunks: &[Hunk]) -> Result<String, MatchError> {
    if hunks.is_empty() {
        return Ok(text.to_owned());
    }
    let file = FileLines::split(text);
    let lines = file.texts();
    let total = hunks.len();

    let mut places = Vec::with_capacity(total);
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
        let start = match hunk.hint {
            Some(hint) if expected.is_empty() => {
                let at = hint.old_start as i64 + drift;
                if at < 0 || at as usize > lines.len() {
                    return Err(fail(format!(
                        "adds lines after line {}, but the file has {} lines.\n",
                        hint.old_start,
                        lines.len()
                    )));
                }
                at as usize
            }
            Some(hint) => {
                let stated = hint.old_start.saturating_sub(1) as i64;
                let found = find_nearest(&lines, &expected, stated + drift)
                    .ok_or_else(|| fail(not_found(&expected)))?;
                drift = found as i64 - stated;
                found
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
                if expected.is_empty() {
                    if hunk.anchor.is_some() && !hunk.at_end {
                        from
                    } else {
                        lines.len()
                    }
                } else {
                    find_from(&lines, &expected, from, hunk.at_end)
                        .or_else(|| {
                            // A git diff's hunk without numbers may come
                            // before the previous one.
                            hunk.no_newline
                                .and_then(|_| find_from(&lines, &expected, 0, false))
                        })
                        .ok_or_else(|| fail(not_found(&expected)))?
                }
            }
        };
        let end = start + expected.len();
        cursor = end;
        places.push(Place { index, start, end });
    }

    places.sort_by_key(|place| (place.start, place.end, place.index));
    for pair in places.windows(2) {
        let (a, b) = (pair[0], pair[1]);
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
        let mut cursor = place.start;
        for line in &hunk.lines {
            match line {
                HunkLine::Context(_) => {
                    out.push(file.lines[cursor].clone());
                    cursor += 1;
                }
                HunkLine::Remove(_) => cursor += 1,
                HunkLine::Add(text) => out.push(new_line(text, hunk.endings, file.crlf)),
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
    Ok(result.join())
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

    #[test]
    fn wrong_line_numbers_are_a_hint() {
        let file = numbered(20);
        let result = apply_hunks(&file, &[hunk(Some(40), &[" 12", "-13", "+x", " 14"])]).unwrap();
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
        let result = apply_hunks(&file, &[hunk(Some(48), &[" a", "-b", "+B", " c"])]).unwrap();
        let lines: Vec<&str> = result.lines().collect();
        assert_eq!((lines[5], lines[52]), ("b", "B"));
        let result = apply_hunks(&file, &[hunk(Some(10), &[" a", "-b", "+B", " c"])]).unwrap();
        let lines: Vec<&str> = result.lines().collect();
        assert_eq!((lines[5], lines[52]), ("B", "b"));
    }

    #[test]
    fn equally_near_places_go_to_the_earlier() {
        let file = "x\n-\n-\n-\nx\n";
        let result = apply_hunks(file, &[hunk(Some(3), &["-x", "+y"])]).unwrap();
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
        let result = apply_hunks(&file, &hunks).unwrap();
        let lines: Vec<&str> = result.lines().collect();
        assert_eq!((lines[0], lines[9], lines[19]), ("X", "DUP", "dup"));
    }

    #[test]
    fn a_strict_match_far_away_beats_a_loose_one_near() {
        let mut file = String::from("  a\n");
        file.push_str(&"-\n".repeat(30));
        file.push_str("a\n");
        let result = apply_hunks(&file, &[hunk(Some(1), &["-a", "+b"])]).unwrap();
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
        let result = apply_hunks(&file, &hunks).unwrap();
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
        let error = apply_hunks(&file, &hunks).unwrap_err();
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
            apply_hunks("a\nb\n", &[hunk(Some(1), &["+x"])]).unwrap(),
            "a\nx\nb\n"
        );
        assert_eq!(
            apply_hunks("a\nb\n", &[hunk(Some(0), &["+x"])]).unwrap(),
            "x\na\nb\n"
        );
        let error = apply_hunks("a\nb\n", &[hunk(Some(3), &["+x"])]).unwrap_err();
        assert!(matches!(error, MatchError::Hunk { .. }), "{error:?}");
    }

    #[test]
    fn a_bare_hunk_takes_the_first_place_after_the_previous() {
        let file = "x\nmid\nx\n";
        let hunks = [hunk(None, &["-mid", "+MID"]), hunk(None, &["-x", "+y"])];
        assert_eq!(apply_hunks(file, &hunks).unwrap(), "x\nMID\ny\n");
        // ... or else the first in the file.
        let hunks = [hunk(None, &["-x", "+y"]), hunk(None, &["-mid", "+MID"])];
        assert_eq!(apply_hunks(file, &hunks).unwrap(), "y\nMID\nx\n");
    }

    #[test]
    fn no_newline_at_the_end_follows_the_diff() {
        let mut changed = hunk(Some(2), &[" a", "-b", "+c"]);
        changed.no_newline = Some(NoNewline {
            old: true,
            new: true,
        });
        assert_eq!(apply_hunks("a\nb", &[changed]).unwrap(), "a\nc");

        let mut added = hunk(Some(1), &["-a", "+a"]);
        added.no_newline = Some(NoNewline {
            old: true,
            new: false,
        });
        assert_eq!(apply_hunks("a", &[added]).unwrap(), "a\n");

        let mut removed = hunk(Some(1), &[" a", "-b", "+b"]);
        removed.no_newline = Some(NoNewline {
            old: false,
            new: true,
        });
        assert_eq!(apply_hunks("a\nb\n", &[removed]).unwrap(), "a\nb");

        // A hunk away from the end keeps the file's own ending.
        assert_eq!(
            apply_hunks("a\nb\nc", &[hunk(Some(1), &["-a", "+A", " b"])]).unwrap(),
            "A\nb\nc"
        );
    }

    #[test]
    fn crlf_is_kept_and_given_to_new_lines() {
        let result = apply_hunks("a\r\nb\r\n", &[hunk(Some(1), &[" a", "+x", " b"])]).unwrap();
        assert_eq!(result, "a\r\nx\r\nb\r\n");
    }

    #[test]
    fn a_patch_with_its_own_endings_keeps_them() {
        let mut carrying = hunk(Some(1), &[" a", "+x\r", "+y", " b"]);
        carrying.endings = true;
        let result = apply_hunks("a\r\nb\r\n", &[carrying]).unwrap();
        assert_eq!(result, "a\r\nx\r\ny\nb\r\n");
    }

    #[test]
    fn a_failed_hunk_names_its_header() {
        let mut failing = hunk(Some(1), &["-zzz", "+y"]);
        failing.header = Some("@@ -1 +1 @@".into());
        let error = apply_hunks("a\n", &[hunk(Some(1), &["-a", "+b"]), failing]).unwrap_err();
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
        let error = apply_hunks("a\n", &[first.clone(), second]).unwrap_err();
        assert!(
            matches!(error, MatchError::Hunk { number: 2, total: 2, ref message, .. } if message.contains("zzz"))
        );
        let mut after = Hunk::sequential(None);
        after.lines = vec![line(" b"), line("+c")];
        assert_eq!(apply_hunks("a\nb", &[after]).unwrap(), "a\nb\nc\n");
        assert_eq!(apply_hunks("a\nb\n", &[first]).unwrap(), "b\nb\n");
    }
}
