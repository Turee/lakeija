//! The `*** Begin Patch` envelope: file operations, then hunks found by their
//! context lines.

use super::{Hunk, HunkLine, Op, PatchError};

pub(super) const BEGIN: &str = "*** Begin Patch";
const END: &str = "*** End Patch";
const END_OF_FILE: &str = "*** End of File";

/// The prefixes of the lines that name a file.
pub(super) const FILE_PREFIXES: [&str; 4] = [
    "*** Add File: ",
    "*** Update File: ",
    "*** Delete File: ",
    "*** Move to: ",
];

fn is_header(line: &str) -> bool {
    line == END
        || line.starts_with("*** Add File: ")
        || line.starts_with("*** Delete File: ")
        || line.starts_with("*** Update File: ")
}

/// Parse an envelope patch. A missing `*** End Patch` at the end of the input
/// is tolerated.
pub(super) fn parse(text: &str) -> Result<Vec<Op>, PatchError> {
    let lines: Vec<&str> = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    let first = lines.iter().position(|line| !line.trim().is_empty());
    if first.map(|i| lines[i].trim_end()) != Some(BEGIN) {
        return Err(PatchError::Parse(
            "the patch must start with `*** Begin Patch` (`apply-patch --help` shows the format)"
                .into(),
        ));
    }
    let mut ops = Vec::new();
    let mut i = first.unwrap_or(0) + 1;
    while i < lines.len() {
        let line = lines[i].trim_end();
        if line == END {
            if lines[i + 1..].iter().any(|rest| !rest.trim().is_empty()) {
                return Err(at(i + 1, "text after `*** End Patch`"));
            }
            return Ok(ops);
        }
        if line.is_empty() && is_tail(&lines, i) {
            break;
        }
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            let (added, next) = parse_add(&lines, i + 1)?;
            ops.push(Op::Add {
                path: path.trim().to_owned(),
                lines: added,
                final_newline: true,
            });
            i = next;
        } else if let Some(path) = line.strip_prefix("*** Delete File: ") {
            ops.push(Op::Delete {
                path: path.trim().to_owned(),
            });
            i += 1;
        } else if let Some(path) = line.strip_prefix("*** Update File: ") {
            let (op, next) = parse_update(&lines, i + 1, path.trim())?;
            ops.push(op);
            i = next;
        } else {
            return Err(at(
                i + 1,
                &format!(
                    "expected `*** Add File: <path>`, `*** Delete File: <path>`, \
                     `*** Update File: <path>` or `*** End Patch`, found `{line}`"
                ),
            ));
        }
    }
    Ok(ops)
}

fn at(line_number: usize, what: &str) -> PatchError {
    PatchError::Parse(format!("patch line {line_number}: {what}"))
}

fn parse_add(lines: &[&str], mut i: usize) -> Result<(Vec<String>, usize), PatchError> {
    let mut added = Vec::new();
    while i < lines.len() {
        let line = lines[i];
        if let Some(text) = line.strip_prefix('+') {
            added.push(text.to_owned());
        } else if is_header(line.trim_end()) || (line.is_empty() && is_tail(lines, i)) {
            break;
        } else {
            return Err(at(
                i + 1,
                &format!("expected a line starting with `+` in Add File, found `{line}`"),
            ));
        }
        i += 1;
    }
    Ok((added, i))
}

/// Whether only blank lines remain from `i` on.
fn is_tail(lines: &[&str], i: usize) -> bool {
    lines[i..].iter().all(|line| line.trim().is_empty())
}

fn parse_update(lines: &[&str], mut i: usize, path: &str) -> Result<(Op, usize), PatchError> {
    let mut move_to = None;
    if let Some(target) = lines.get(i).and_then(|l| l.strip_prefix("*** Move to: ")) {
        move_to = Some(target.trim().to_owned());
        i += 1;
    }
    let mut hunks = Vec::new();
    let mut current: Option<Hunk> = None;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_end();
        if is_header(trimmed) || (line.is_empty() && is_tail(lines, i)) {
            break;
        }
        if trimmed == "@@" || trimmed.starts_with("@@ ") {
            if let Some(hunk) = current.take() {
                hunks.push(check_hunk(hunk, i)?);
            }
            let anchor = trimmed[2..].trim();
            current = Some(Hunk::sequential(
                (!anchor.is_empty()).then(|| anchor.to_owned()),
            ));
        } else if trimmed == END_OF_FILE {
            match current.as_mut() {
                Some(hunk) => hunk.at_end = true,
                None => return Err(at(i + 1, "`*** End of File` must follow a hunk")),
            }
        } else {
            // The first hunk may omit its `@@` line.
            let hunk = current.get_or_insert_with(|| Hunk::sequential(None));
            hunk.lines.push(match line.chars().next() {
                None => HunkLine::Context(String::new()),
                Some(' ') => HunkLine::Context(line[1..].to_owned()),
                Some('-') => HunkLine::Remove(line[1..].to_owned()),
                Some('+') => HunkLine::Add(line[1..].to_owned()),
                Some(_) => {
                    return Err(at(
                        i + 1,
                        &format!(
                            "expected a hunk line starting with ` `, `-` or `+` (or `@@`), \
                             found `{line}`"
                        ),
                    ));
                }
            });
        }
        i += 1;
    }
    if let Some(hunk) = current.take() {
        hunks.push(check_hunk(hunk, i)?);
    }
    if hunks.is_empty() && move_to.is_none() {
        return Err(at(
            i,
            &format!(
                "Update File `{path}` has no hunk (`@@`, then lines starting with ` `, `-` or `+`)"
            ),
        ));
    }
    Ok((
        Op::Update {
            path: path.to_owned(),
            move_to,
            hunks,
        },
        i,
    ))
}

fn check_hunk(hunk: Hunk, next: usize) -> Result<Hunk, PatchError> {
    if hunk.lines.is_empty() {
        return Err(at(next, "a hunk has no lines"));
    }
    Ok(hunk)
}

/// The paths named in the envelope's file lines, also when it does not
/// parse.
pub(super) fn named_paths(text: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in text.lines() {
        for prefix in FILE_PREFIXES {
            if let Some(path) = line.strip_prefix(prefix) {
                paths.push(path.trim().to_owned());
            }
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rejects_text_that_is_not_an_envelope() {
        assert!(parse("--- a/x\n+++ b/x\n").is_err());
        assert!(parse("*** Begin Patch\n*** Update File: f\n*** End Patch\n").is_err());
    }

    #[test]
    fn the_first_hunk_may_omit_its_marker() {
        let ops = parse("*** Begin Patch\n*** Update File: f\n-a\n+A\n").unwrap();
        let Op::Update { hunks, .. } = &ops[0] else {
            panic!("{ops:?}")
        };
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].anchor, None);
        assert_eq!(hunks[0].hint, None);
    }
}
