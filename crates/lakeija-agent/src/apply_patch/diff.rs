//! Git diffs: what `git diff`, `git format-patch` and `diff -u` print, and
//! what a model writes when it imitates them.
//!
//! The parser reads file diffs (a `diff --git` line and its extended header,
//! or a `---` line directly followed by a `+++` line) and their hunks into
//! the shared [`Op`] list. Text around them is skipped. A hunk's numbers
//! become a hint for the matcher; its counts decide where it ends only when
//! they add up.

use super::{Hint, Hunk, HunkLine, NoNewline, Op, PatchError};

/// The patch's lines, with and without a trailing `\r`.
struct Lines<'a> {
    raw: Vec<&'a str>,
    /// Whether the patch carries its files' line endings: some of its lines
    /// end in `\r`, not all.
    endings: bool,
    /// Whether every line ends in `\r`: the patch itself was saved with CRLF.
    all_cr: bool,
}

impl<'a> Lines<'a> {
    fn new(text: &'a str) -> Self {
        let mut raw: Vec<&str> = text.split('\n').collect();
        if text.ends_with('\n') {
            raw.pop();
        }
        let with_cr = raw.iter().filter(|line| line.ends_with('\r')).count();
        let all_cr = with_cr > 0 && with_cr == raw.len();
        Self {
            raw,
            endings: with_cr > 0 && !all_cr,
            all_cr,
        }
    }

    fn len(&self) -> usize {
        self.raw.len()
    }

    /// Line `i` without its `\r`; empty past the end.
    fn clean(&self, i: usize) -> &'a str {
        let line = self.raw.get(i).copied().unwrap_or("");
        line.strip_suffix('\r').unwrap_or(line)
    }

    /// Line `i` as an added line keeps it: with its `\r` when the patch
    /// carries line endings.
    fn added(&self, i: usize) -> &'a str {
        if self.all_cr || !self.endings {
            self.clean(i)
        } else {
            self.raw[i]
        }
    }

    /// Whether a file diff starts at line `i`.
    fn starts_file(&self, i: usize) -> bool {
        i < self.len()
            && (self.clean(i).starts_with("diff --git ")
                || (self.clean(i).starts_with("--- ")
                    && i + 1 < self.len()
                    && self.clean(i + 1).starts_with("+++ ")))
    }

    /// Whether line `i` is `-- `, the start of a mail signature such as
    /// `git format-patch`'s trailer, rather than a removed line.
    fn is_signature(&self, i: usize) -> bool {
        matches!(self.clean(i), "-- " | "--") && !self.is_body(i + 1)
    }

    /// Whether line `i` looks like a hunk line of the hunk before it.
    fn is_body(&self, i: usize) -> bool {
        i < self.len()
            && matches!(self.clean(i).chars().next(), Some(' ' | '-' | '+'))
            && !self.starts_file(i)
    }

    /// Whether a hunk whose counts are used up may end before line `i`.
    fn ends_here(&self, i: usize) -> bool {
        if i >= self.len() || self.starts_file(i) || self.is_signature(i) {
            return true;
        }
        match self.clean(i).chars().next() {
            Some(' ' | '+' | '-' | '\\') => false,
            // An empty line is an empty context line only if the hunk goes on.
            None => !(i + 1..self.len())
                .find(|&k| !self.clean(k).is_empty())
                .is_some_and(|k| self.is_body(k)),
            Some(_) => true,
        }
    }
}

fn is_hunk_header(line: &str) -> bool {
    line.starts_with("@@")
}

fn at(line_number: usize, what: &str) -> PatchError {
    PatchError::Parse(format!("patch line {line_number}: {what}"))
}

/// One file diff as read, before it becomes an [`Op`].
#[derive(Debug, Default)]
struct FileDiff {
    /// 1-based patch line where it starts.
    line: usize,
    /// The two paths of a `diff --git` line, prefixes included.
    git: Option<(String, String)>,
    modes: Vec<String>,
    new_file: bool,
    deleted_file: bool,
    mode_change: bool,
    rename_from: Option<String>,
    rename_to: Option<String>,
    copy: bool,
    binary: bool,
    /// The paths of the `---` and `+++` lines, tab and what follows dropped;
    /// `None` for `/dev/null`.
    minus: Option<Option<String>>,
    plus: Option<Option<String>>,
    /// Whether the `---` or `+++` line has the epoch as its time, as `diff -N`
    /// gives a file that does not exist.
    minus_epoch: bool,
    plus_epoch: bool,
    hunks: Vec<Hunk>,
}

/// Parse a git diff into file operations.
pub(super) fn parse(text: &str) -> Result<Vec<Op>, PatchError> {
    let lines = Lines::new(text);
    let mut diffs = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines.clean(i);
        if lines.starts_file(i) {
            let (diff, next) = parse_file(&lines, i)?;
            diffs.push(diff);
            i = next;
        } else if is_hunk_header(line) {
            return Err(at(
                i + 1,
                &format!(
                    "the hunk `{}` comes before any file header; the patch needs \
                     `--- a/<path>` and `+++ b/<path>` lines before its hunks",
                    line.trim_end()
                ),
            ));
        } else if let Some(path) = binary_path(line) {
            return Err(binary(&path));
        } else {
            i += 1;
        }
    }
    let mut ops = Vec::new();
    let mut empty = None;
    for diff in diffs {
        match to_op(diff)? {
            Ok(op) => ops.push(op),
            Err(diff) => {
                empty.get_or_insert(diff);
            }
        }
    }
    match (ops.is_empty(), empty) {
        (true, _) => Err(PatchError::NoPatch),
        (false, Some((line, path))) => Err(at(
            line,
            &format!(
                "the file diff of `{path}` has no hunk (an `@@ -<line>,<count> +<line>,<count> @@` \
                 line, then lines starting with ` `, `-` or `+`)"
            ),
        )),
        (false, None) => Ok(ops),
    }
}

fn binary(path: &str) -> PatchError {
    PatchError::Refused(format!(
        "{path}: binary patches are not supported; only text files can be patched. \
         Nothing was changed."
    ))
}

/// The new path of a `Binary files <old> and <new> differ` line.
fn binary_path(line: &str) -> Option<String> {
    let rest = line
        .strip_prefix("Binary files ")?
        .strip_suffix(" differ")?;
    let (old, new) = rest.split_once(" and ")?;
    let (old, new) = (old.trim(), new.trim());
    let (old, new) = strip_prefixes(
        (old != "/dev/null").then_some(old),
        (new != "/dev/null").then_some(new),
    );
    new.or(old)
}

/// Read the file diff starting at line `i`: its header, then its hunks up
/// to the next file diff.
fn parse_file(lines: &Lines, mut i: usize) -> Result<(FileDiff, usize), PatchError> {
    let mut diff = FileDiff {
        line: i + 1,
        ..FileDiff::default()
    };
    if let Some(rest) = lines.clean(i).strip_prefix("diff --git ") {
        diff.git = git_paths(rest);
        i += 1;
        while i < lines.len() {
            let line = lines.clean(i);
            if line.starts_with("--- ") && lines.clean(i + 1).starts_with("+++ ") {
                break;
            }
            let mode = |value: &str, diff: &mut FileDiff| {
                diff.modes.push(value.trim().to_owned());
            };
            if let Some(value) = line.strip_prefix("old mode ") {
                mode(value, &mut diff);
                diff.mode_change = true;
            } else if let Some(value) = line.strip_prefix("new mode ") {
                mode(value, &mut diff);
                diff.mode_change = true;
            } else if let Some(value) = line.strip_prefix("new file mode ") {
                mode(value, &mut diff);
                diff.new_file = true;
            } else if let Some(value) = line.strip_prefix("deleted file mode ") {
                mode(value, &mut diff);
                diff.deleted_file = true;
            } else if let Some(value) = line.strip_prefix("rename from ") {
                diff.rename_from = Some(unquote(value));
            } else if let Some(value) = line.strip_prefix("rename to ") {
                diff.rename_to = Some(unquote(value));
            } else if line.starts_with("copy from ") || line.starts_with("copy to ") {
                diff.copy = true;
            } else if let Some(value) = line.strip_prefix("index ") {
                if let Some((_, value)) = value.split_once(' ') {
                    mode(value, &mut diff);
                }
            } else if line.starts_with("similarity index ")
                || line.starts_with("dissimilarity index ")
            {
            } else if line == "GIT binary patch" || binary_path(line).is_some() {
                // A binary file diff has no `---`/`+++` lines and no hunks.
                diff.binary = true;
                return Ok((diff, i + 1));
            } else {
                break;
            }
            i += 1;
        }
    }
    if lines.clean(i).starts_with("--- ") && lines.clean(i + 1).starts_with("+++ ") {
        let (minus, minus_epoch) = header_path(&lines.clean(i)[4..]);
        let (plus, plus_epoch) = header_path(&lines.clean(i + 1)[4..]);
        if !belongs(&diff, minus.as_deref(), plus.as_deref()) {
            // The `---`/`+++` lines of another file, after a git header
            // that needs none (a rename, a copy, a mode, an empty file).
            return Ok((diff, i));
        }
        diff.minus = Some(minus);
        diff.plus = Some(plus);
        diff.minus_epoch = minus_epoch;
        diff.plus_epoch = plus_epoch;
        i += 2;
    }
    while i < lines.len() {
        let line = lines.clean(i);
        if is_hunk_header(line) {
            let (hunk, next) = parse_hunk(lines, i)?;
            diff.hunks.push(hunk);
            i = next;
        } else if lines.starts_file(i) || binary_path(line).is_some() {
            break;
        } else {
            i += 1;
        }
    }
    Ok((diff, i))
}

/// Whether `---` and `+++` lines naming `minus` and `plus` (`None`:
/// `/dev/null`) belong to the `diff --git` line before them.
fn belongs(diff: &FileDiff, minus: Option<&str>, plus: Option<&str>) -> bool {
    let Some((old, new)) = &diff.git else {
        return true;
    };
    let bare = |path: &str| -> String {
        path.strip_prefix("a/")
            .or_else(|| path.strip_prefix("b/"))
            .unwrap_or(path)
            .to_owned()
    };
    let fits =
        |side: Option<&str>, header: &str| side.is_none_or(|path| bare(path) == bare(header));
    fits(minus, old) && fits(plus, new)
}

/// The two paths of a `diff --git` line, prefixes included.
fn git_paths(rest: &str) -> Option<(String, String)> {
    let rest = rest.trim_end();
    if rest.starts_with('"') {
        let (old, after) = take_quoted(rest)?;
        let new = after.strip_prefix(' ')?;
        return Some((old, unquote(new)));
    }
    if let Some(at) = rest.find(" \"") {
        let (new, _) = take_quoted(&rest[at + 1..])?;
        return Some((rest[..at].to_owned(), new));
    }
    if rest.starts_with("a/") {
        let splits: Vec<usize> = rest.match_indices(" b/").map(|(at, _)| at).collect();
        let same = splits
            .iter()
            .find(|&&at| rest[2..at] == rest[at + 3..])
            .or(splits.first());
        if let Some(&at) = same {
            return Some((rest[..at].to_owned(), rest[at + 1..].to_owned()));
        }
    }
    let middle = rest.len() / 2;
    if rest.len() % 2 == 1
        && rest.as_bytes()[middle] == b' '
        && rest[..middle] == rest[middle + 1..]
    {
        return Some((rest[..middle].to_owned(), rest[middle + 1..].to_owned()));
    }
    rest.split_once(' ')
        .map(|(old, new)| (old.to_owned(), new.to_owned()))
}

/// The path of a `---` or `+++` line (after the marker), `None` for
/// `/dev/null`, and whether its time is the epoch.
fn header_path(rest: &str) -> (Option<String>, bool) {
    let (path, time) = if rest.starts_with('"') {
        match take_quoted(rest) {
            Some((path, after)) => (path, after.trim()),
            None => (rest.trim_end().to_owned(), ""),
        }
    } else {
        match rest.split_once('\t') {
            Some((path, time)) => (path.to_owned(), time.trim()),
            None => (rest.trim_end().to_owned(), ""),
        }
    };
    let epoch = time.starts_with("1970-01-01") || time.starts_with("1969-12-31");
    ((path != "/dev/null").then_some(path), epoch)
}

/// A C-style quoted path, as git writes names with unusual characters, and
/// the text after it.
fn take_quoted(text: &str) -> Option<(String, &str)> {
    let mut bytes = Vec::new();
    let mut chars = text.strip_prefix('"')?.char_indices();
    let body = &text[1..];
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => {
                let path = String::from_utf8_lossy(&bytes).into_owned();
                return Some((path, &body[at + 1..]));
            }
            '\\' => {
                let (_, escaped) = chars.next()?;
                match escaped {
                    'n' => bytes.push(b'\n'),
                    't' => bytes.push(b'\t'),
                    'r' => bytes.push(b'\r'),
                    'a' => bytes.push(7),
                    'b' => bytes.push(8),
                    'f' => bytes.push(12),
                    'v' => bytes.push(11),
                    '0'..='7' => {
                        let mut value = escaped.to_digit(8)?;
                        for _ in 0..2 {
                            let (_, digit) = chars.next()?;
                            value = value * 8 + digit.to_digit(8)?;
                        }
                        bytes.push(u8::try_from(value).ok()?);
                    }
                    other => {
                        let mut buffer = [0; 4];
                        bytes.extend_from_slice(other.encode_utf8(&mut buffer).as_bytes());
                    }
                }
            }
            other => {
                let mut buffer = [0; 4];
                bytes.extend_from_slice(other.encode_utf8(&mut buffer).as_bytes());
            }
        }
    }
    None
}

fn unquote(text: &str) -> String {
    let text = text.trim_end();
    match take_quoted(text) {
        Some((path, "")) => path,
        _ => text.to_owned(),
    }
}

/// Strip what `git diff` and `diff -ru` put before the paths: `a/` and `b/`
/// when each present side carries its own, or a first component that is
/// all the two paths differ in.
fn strip_prefixes(old: Option<&str>, new: Option<&str>) -> (Option<String>, Option<String>) {
    let old_bare = old.map(|path| path.strip_prefix("a/"));
    let new_bare = new.map(|path| path.strip_prefix("b/"));
    let own = |side: Option<Option<&str>>| side.is_none_or(|bare| bare.is_some());
    if (old.is_some() || new.is_some()) && own(old_bare) && own(new_bare) {
        return (
            old_bare.flatten().map(str::to_owned),
            new_bare.flatten().map(str::to_owned),
        );
    }
    if let (Some(old), Some(new)) = (old, new)
        && let (Some((_, old_rest)), Some((_, new_rest))) =
            (old.split_once('/'), new.split_once('/'))
        && old_rest == new_rest
        && !old_rest.is_empty()
    {
        return (Some(old_rest.to_owned()), Some(new_rest.to_owned()));
    }
    (old.map(str::to_owned), new.map(str::to_owned))
}

/// Read the hunk whose `@@` line is line `i`.
fn parse_hunk(lines: &Lines, i: usize) -> Result<(Hunk, usize), PatchError> {
    let header = lines.clean(i).trim_end();
    let numbers = hunk_numbers(header);
    let mut hunk = Hunk::sequential(None);
    hunk.header = Some(header.to_owned());
    hunk.hint = numbers.map(|(old_start, ..)| Hint { old_start });
    hunk.no_newline = Some(NoNewline::default());
    hunk.endings = lines.endings;

    let counted = numbers.and_then(|(_, old, _, new)| counted_end(lines, i + 1, old, new));
    let end = match counted {
        Some(end) => end,
        None => sloppy_end(lines, i + 1)?,
    };
    for k in i + 1..end {
        let line = lines.clean(k);
        match line.chars().next() {
            None => hunk.lines.push(HunkLine::Context(String::new())),
            Some(' ') => hunk.lines.push(HunkLine::Context(line[1..].to_owned())),
            Some('-') => hunk.lines.push(HunkLine::Remove(line[1..].to_owned())),
            Some('+') => hunk
                .lines
                .push(HunkLine::Add(lines.added(k)[1..].to_owned())),
            _ => {
                let no_newline = hunk.no_newline.get_or_insert_default();
                match hunk.lines.last() {
                    Some(HunkLine::Context(_)) => {
                        no_newline.old = true;
                        no_newline.new = true;
                    }
                    Some(HunkLine::Remove(_)) => no_newline.old = true,
                    Some(HunkLine::Add(_)) => no_newline.new = true,
                    None => {}
                }
            }
        }
    }
    if hunk.lines.is_empty() {
        return Err(at(
            i + 1,
            &format!(
                "the hunk `{header}` has no lines; give lines starting with ` ` (context), \
                 `-` (remove) or `+` (add) after it"
            ),
        ));
    }
    Ok((hunk, end))
}

/// The numbers of an `@@ -l[,s] +l[,s] @@` line: old start, old count, new
/// start, new count. `None` for a bare `@@` or one that does not parse.
fn hunk_numbers(header: &str) -> Option<(usize, usize, usize, usize)> {
    let mut words = header.strip_prefix("@@")?.split_whitespace();
    let range = |word: Option<&str>, sign: char| -> Option<(usize, usize)> {
        let word = word?.strip_prefix(sign)?;
        match word.split_once(',') {
            Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
            None => Some((word.parse().ok()?, 1)),
        }
    };
    let (old_start, old_count) = range(words.next(), '-')?;
    let (new_start, new_count) = range(words.next(), '+')?;
    Some((old_start, old_count, new_start, new_count))
}

/// Where the hunk whose lines start at `i` ends when its counts add up: the
/// counted lines are all hunk lines and a boundary follows them.
fn counted_end(lines: &Lines, mut i: usize, old: usize, new: usize) -> Option<usize> {
    let (mut old_seen, mut new_seen) = (0, 0);
    while old_seen < old || new_seen < new {
        if i >= lines.len() {
            return None;
        }
        match lines.clean(i).chars().next() {
            None | Some(' ') => {
                old_seen += 1;
                new_seen += 1;
            }
            Some('-') => old_seen += 1,
            Some('+') => new_seen += 1,
            Some('\\') => {}
            Some(_) => return None,
        }
        if old_seen > old || new_seen > new {
            return None;
        }
        i += 1;
    }
    while i < lines.len() && lines.clean(i).starts_with('\\') {
        i += 1;
    }
    lines.ends_here(i).then_some(i)
}

/// Where the hunk whose lines start at `i` ends when its counts do not add
/// up: at the next `@@`, file diff or signature, or the first line that is
/// no hunk line. Empty lines at its end are dropped.
fn sloppy_end(lines: &Lines, start: usize) -> Result<usize, PatchError> {
    let mut i = start;
    while i < lines.len() {
        let line = lines.clean(i);
        if is_hunk_header(line) || lines.starts_file(i) || lines.is_signature(i) {
            break;
        }
        if !matches!(line.chars().next(), None | Some(' ' | '-' | '+' | '\\')) {
            if lines.is_body(i + 1) {
                return Err(at(
                    i + 2,
                    &format!(
                        "`{}` follows `{line}`, which is not a hunk line; each hunk line \
                         starts with ` `, `-` or `+` (context, removed, added), and an empty \
                         line is an empty context line",
                        lines.clean(i + 1)
                    ),
                ));
            }
            break;
        }
        i += 1;
    }
    let mut end = i;
    while end > start && lines.clean(end - 1).is_empty() {
        end -= 1;
    }
    Ok(end)
}

/// The operation of a file diff, or its line and path when it has no hunk
/// and no file operation.
fn to_op(diff: FileDiff) -> Result<Result<Op, (usize, String)>, PatchError> {
    let (git_old, git_new) = match &diff.git {
        Some((old, new)) => {
            let (old, new) = strip_prefixes(Some(old), Some(new));
            (old, new)
        }
        None => (None, None),
    };
    let (minus, plus) = match (&diff.minus, &diff.plus) {
        (Some(minus), Some(plus)) => {
            if diff.git.is_some() {
                let prefixed = diff
                    .git
                    .as_ref()
                    .is_some_and(|(old, new)| old.starts_with("a/") && new.starts_with("b/"));
                let strip = |path: &Option<String>, prefix: &str| {
                    path.as_ref().map(|path| {
                        if prefixed {
                            path.strip_prefix(prefix).unwrap_or(path).to_owned()
                        } else {
                            path.clone()
                        }
                    })
                };
                (strip(minus, "a/"), strip(plus, "b/"))
            } else {
                strip_prefixes(minus.as_deref(), plus.as_deref())
            }
        }
        _ => (None, None),
    };
    let old = diff
        .rename_from
        .clone()
        .or_else(|| minus.clone())
        .or(git_old);
    let new = diff.rename_to.clone().or_else(|| plus.clone()).or(git_new);
    let adds = diff.new_file || matches!(diff.minus, Some(None)) || diff.minus_epoch;
    let deletes = diff.deleted_file || matches!(diff.plus, Some(None)) || diff.plus_epoch;
    let name = if deletes { old.clone() } else { new.clone() }
        .or_else(|| old.clone())
        .unwrap_or_default();

    if diff.binary {
        return Err(binary(&name));
    }
    if diff.copy {
        return Err(PatchError::Refused(format!(
            "{name}: copies are not supported; copy the file with cp, then patch the copy. \
             Nothing was changed."
        )));
    }
    if diff.modes.iter().any(|mode| mode == "120000") {
        return Err(PatchError::Refused(format!(
            "{name}: symlinks cannot be made or changed with a patch (mode 120000). \
             Nothing was changed."
        )));
    }
    if diff.modes.iter().any(|mode| mode == "160000") {
        return Err(PatchError::Refused(format!(
            "{name}: submodules cannot be changed with a patch (mode 160000). \
             Nothing was changed."
        )));
    }

    if adds {
        let mut lines = Vec::new();
        let mut final_newline = true;
        for hunk in &diff.hunks {
            for line in &hunk.lines {
                match line {
                    HunkLine::Context(text) | HunkLine::Add(text) => lines.push(text.clone()),
                    HunkLine::Remove(_) => {}
                }
            }
            final_newline = !hunk.no_newline.is_some_and(|flags| flags.new);
        }
        return Ok(Ok(Op::Add {
            path: name,
            lines,
            final_newline,
        }));
    }
    if deletes {
        return Ok(Ok(Op::Delete { path: name }));
    }
    let renamed = match (&diff.rename_from, &diff.rename_to) {
        (Some(from), Some(to)) if from != to => Some((from.clone(), to.clone())),
        _ => None,
    };
    if let Some((from, to)) = renamed {
        return Ok(Ok(Op::Update {
            path: from,
            move_to: Some(to),
            hunks: diff.hunks,
        }));
    }
    if diff.hunks.is_empty() {
        if diff.mode_change {
            return Ok(Ok(Op::ModeOnly { path: name }));
        }
        return Ok(Err((diff.line, name)));
    }
    Ok(Ok(Op::Update {
        path: name,
        move_to: None,
        hunks: diff.hunks,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ops(text: &str) -> Vec<Op> {
        parse(text).unwrap()
    }

    fn update(op: &Op) -> (&str, Option<&str>, &[Hunk]) {
        match op {
            Op::Update {
                path,
                move_to,
                hunks,
            } => (path, move_to.as_deref(), hunks),
            other => panic!("{other:?}"),
        }
    }

    fn texts(hunk: &Hunk) -> Vec<String> {
        hunk.lines
            .iter()
            .map(|line| match line {
                HunkLine::Context(text) => format!(" {text}"),
                HunkLine::Remove(text) => format!("-{text}"),
                HunkLine::Add(text) => format!("+{text}"),
            })
            .collect()
    }

    #[test]
    fn a_git_diff_with_prefixes() {
        let ops = ops(
            "diff --git a/src/a.txt b/src/a.txt\nindex 1..2 100644\n--- a/src/a.txt\n\
             +++ b/src/a.txt\n@@ -1,2 +1,2 @@ fn x\n one\n-two\n+2\n",
        );
        let (path, move_to, hunks) = update(&ops[0]);
        assert_eq!((path, move_to), ("src/a.txt", None));
        assert_eq!(texts(&hunks[0]), [" one", "-two", "+2"]);
        assert_eq!(hunks[0].hint, Some(Hint { old_start: 1 }));
        assert_eq!(hunks[0].header.as_deref(), Some("@@ -1,2 +1,2 @@ fn x"));
    }

    #[test]
    fn paths_without_prefixes_are_kept() {
        let ops = ops(
            "diff --git src/a.txt src/a.txt\n--- src/a.txt\n+++ src/a.txt\n@@ -1 +1 @@\n-a\n+b\n",
        );
        assert_eq!(update(&ops[0]).0, "src/a.txt");
        let ops = super::parse("--- x.orig\n+++ x\n@@ -1 +1 @@\n-a\n+b\n").unwrap();
        assert_eq!(update(&ops[0]).0, "x");
    }

    #[test]
    fn diff_r_prefixes_are_stripped() {
        let ops = ops(
            "diff -ruN old/d/a.txt new/d/a.txt\n--- old/d/a.txt\t2024-01-01 10:00:00.0 +0000\n\
             +++ new/d/a.txt\t2024-01-02 10:00:00.0 +0000\n@@ -1 +1 @@\n-a\n+b\n\
             diff -ruN old/n.txt new/n.txt\n--- old/n.txt\t1970-01-01 00:00:00.000000000 +0000\n\
             +++ new/n.txt\t2024-01-02 10:00:00.0 +0000\n@@ -0,0 +1 @@\n+n\n",
        );
        assert_eq!(update(&ops[0]).0, "d/a.txt");
        assert_eq!(
            ops[1],
            Op::Add {
                path: "n.txt".into(),
                lines: vec!["n".into()],
                final_newline: true
            }
        );
    }

    #[test]
    fn dev_null_adds_and_deletes() {
        let ops = ops("--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1,2 @@\n+a\n+b\n\
             --- a/o.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n");
        assert_eq!(
            ops,
            [
                Op::Add {
                    path: "n.txt".into(),
                    lines: vec!["a".into(), "b".into()],
                    final_newline: true
                },
                Op::Delete {
                    path: "o.txt".into()
                }
            ]
        );
    }

    #[test]
    fn git_headers_alone_add_delete_rename_and_change_modes() {
        let ops = ops(
            "diff --git a/e b/e\nnew file mode 100644\nindex 0000000..e69de29\n\
             diff --git a/gone b/gone\ndeleted file mode 100644\nindex e69de29..0000000\n\
             diff --git a/x.txt b/y.txt\nsimilarity index 100%\nrename from x.txt\nrename to y.txt\n\
             diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\n",
        );
        assert_eq!(
            ops,
            [
                Op::Add {
                    path: "e".into(),
                    lines: vec![],
                    final_newline: true
                },
                Op::Delete {
                    path: "gone".into()
                },
                Op::Update {
                    path: "x.txt".into(),
                    move_to: Some("y.txt".into()),
                    hunks: vec![]
                },
                Op::ModeOnly {
                    path: "run.sh".into()
                },
            ]
        );
    }

    #[test]
    fn quoted_and_spaced_paths() {
        let ops = ops(
            "diff --git a/my file.txt b/my file.txt\n--- a/my file.txt\t\n+++ b/my file.txt\t\n\
             @@ -1 +1 @@\n-a\n+b\n\
             diff --git \"a/t\\303\\244b\" \"b/t\\303\\244b\"\n--- \"a/t\\303\\244b\"\n\
             +++ \"b/t\\303\\244b\"\n@@ -1 +1 @@\n-a\n+b\n",
        );
        assert_eq!(update(&ops[0]).0, "my file.txt");
        assert_eq!(update(&ops[1]).0, "täb");
    }

    #[test]
    fn refusals() {
        for (patch, words) in [
            (
                "diff --git a/logo.png b/logo.png\nindex 1..2 100644\nBinary files a/logo.png and b/logo.png differ\n",
                ["logo.png", "binary"],
            ),
            (
                "diff --git a/link b/link\nnew file mode 120000\nindex 0..1\n--- /dev/null\n+++ b/link\n@@ -0,0 +1 @@\n+target\n\\ No newline at end of file\n",
                ["link", "symlink"],
            ),
            (
                "diff --git a/sub b/sub\nindex 1..2 160000\n--- a/sub\n+++ b/sub\n@@ -1 +1 @@\n-Subproject commit 1\n+Subproject commit 2\n",
                ["sub", "submodule"],
            ),
            (
                "diff --git a/x b/y\nsimilarity index 100%\ncopy from x\ncopy to y\n",
                ["y", "cop"],
            ),
            (
                "Binary files old/a.bin and new/a.bin differ\n",
                ["a.bin", "binary"],
            ),
        ] {
            match parse(patch) {
                Err(PatchError::Refused(message)) => {
                    for word in words {
                        assert!(message.contains(word), "{word}: {message}");
                    }
                }
                other => panic!("{patch}: {other:?}"),
            }
        }
    }

    #[test]
    fn counts_that_add_up_keep_tricky_lines() {
        // A removed `-- x` and an added `++ y` look like file headers.
        let ops = ops("--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@\n a\n--- x\n+++ y\n c\n-- \n2.43.0\n");
        assert_eq!(texts(&update(&ops[0]).2[0]), [" a", "--- x", "+++ y", " c"]);
        let ops = super::parse("--- a/f\n+++ b/f\n@@ -1,2 +1,1 @@\n a\n-- \n").unwrap();
        assert_eq!(texts(&update(&ops[0]).2[0]), [" a", "-- "]);
    }

    #[test]
    fn wrong_counts_end_at_the_next_boundary() {
        let ops = ops(
            "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,3 +1,9 @@\n a\n-b\n+B\n c\n\
             diff --git a/g b/g\n--- a/g\n+++ b/g\n@@ -1,2 +1,1 @@\n-x\n+y\n\nSome prose.\n",
        );
        assert_eq!(texts(&update(&ops[0]).2[0]), [" a", "-b", "+B", " c"]);
        assert_eq!(texts(&update(&ops[1]).2[0]), ["-x", "+y"]);
    }

    #[test]
    fn a_stray_line_inside_a_hunk_is_an_error() {
        let error = parse("--- a/f\n+++ b/f\n@@ -1,5 +1,5 @@\n one\ntwo\n-three\n").unwrap_err();
        let PatchError::Parse(message) = error else {
            panic!("{error:?}")
        };
        assert!(message.contains("patch line 6"), "{message}");
        assert!(message.contains("`-three`"), "{message}");
        assert!(message.contains("` `, `-` or `+`"), "{message}");
    }

    #[test]
    fn no_newline_markers() {
        let ops = ops(
            "--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+c\n\
             \\ No newline at end of file\n",
        );
        let hunk = &update(&ops[0]).2[0];
        assert_eq!(
            hunk.no_newline,
            Some(NoNewline {
                old: true,
                new: true
            })
        );
        assert_eq!(texts(hunk), [" a", "-b", "+c"]);
    }

    #[test]
    fn bare_hunk_headers_have_no_hint() {
        let ops = ops("--- a/f\n+++ b/f\n@@\n-a\n+b\n@@ @@\n-c\n+d\n");
        let hunks = update(&ops[0]).2;
        assert_eq!(hunks.len(), 2);
        assert!(hunks.iter().all(|hunk| hunk.hint.is_none()));
    }

    #[test]
    fn text_around_the_diff_is_skipped() {
        let patch =
            "Here is the fix:\n\n```diff\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-a\n+b\n```\n\nDone.\n";
        let ops = ops(patch);
        assert_eq!(texts(&update(&ops[0]).2[0]), ["-a", "+b"]);
        let mail = "From 1 Mon Sep 17 00:00:00 2001\nSubject: [PATCH] x\n\nbody\n---\n f | 2 +-\n \
                    1 file changed\n\ndiff --git a/f b/f\nindex 1..2 100644\n--- a/f\n+++ b/f\n\
                    @@ -1 +1 @@\n-a\n+b\n-- \n2.43.0\n\n";
        let ops = super::parse(mail).unwrap();
        assert_eq!(texts(&update(&ops[0]).2[0]), ["-a", "+b"]);
    }

    #[test]
    fn a_hunk_before_any_file_header() {
        let error = parse("@@ -1 +1 @@\n-a\n+b\n").unwrap_err();
        let PatchError::Parse(message) = error else {
            panic!("{error:?}")
        };
        assert!(
            message.contains("`--- a/<path>` and `+++ b/<path>`"),
            "{message}"
        );
    }

    #[test]
    fn nothing_to_do_is_no_patch() {
        for text in ["", "\n\n", "here is my fix\n", "--- a/x.txt\n+++ b/x.txt\n"] {
            assert_eq!(parse(text), Err(PatchError::NoPatch), "{text:?}");
        }
    }

    #[test]
    fn line_endings_carried_by_the_patch() {
        let ops = ops("--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n a\r\n-b\r\n+c\r\n");
        let hunk = &update(&ops[0]).2[0];
        assert!(hunk.endings);
        assert_eq!(texts(hunk), [" a", "-b", "+c\r"]);
        // A patch saved with CRLF as a whole carries none.
        let ops = super::parse("--- a/f\r\n+++ b/f\r\n@@ -1 +1 @@\r\n-b\r\n+c\r\n").unwrap();
        let hunk = &update(&ops[0]).2[0];
        assert!(!hunk.endings);
        assert_eq!(texts(hunk), ["-b", "+c"]);
    }
}
