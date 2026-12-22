//! Shared unified-diff [`FileDiff`] builders used by providers that report old/new file text:
//! [`build_file_diff`] for a step of the timeline, [`exact_file_diff`] for an approval.

use std::path::Path;

use crate::model::FileDiff;

/// Maximum `m * n` cell budget for exact LCS diffing before falling back to a single hunk.
const MAX_LCS_CELLS: usize = 2_000_000;
/// Context lines shown around changes in generated unified diffs.
const DIFF_CONTEXT_LINES: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DiffOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

/// Builds a unified diff [`FileDiff`] from `old_text` and `new_text`. `None` on a side stands for
/// no file there (`/dev/null`: the file is made, or deleted); `Some("")` is a file that is there
/// and empty, so filling an empty file, or emptying one, keeps the file on both sides.
pub fn build_file_diff(path: &str, old_text: Option<&str>, new_text: Option<&str>) -> FileDiff {
    let old_lines: Vec<&str> = old_text.unwrap_or_default().lines().collect();
    let new_lines: Vec<&str> = new_text.unwrap_or_default().lines().collect();

    if old_lines == new_lines {
        return FileDiff {
            path: path.to_owned(),
            patch: String::new(),
            added: 0,
            removed: 0,
            exact: false,
        };
    }

    if old_lines.is_empty() {
        let old_header = match old_text {
            Some(_) => format!("a/{path}"),
            None => "/dev/null".to_owned(),
        };
        let mut patch = format!(
            "--- {old_header}\n+++ b/{path}\n@@ -0,0 +1,{} @@\n",
            new_lines.len()
        );
        for line in &new_lines {
            patch.push('+');
            patch.push_str(line);
            patch.push('\n');
        }
        return FileDiff {
            path: path.to_owned(),
            patch,
            added: u32::try_from(new_lines.len()).unwrap_or(u32::MAX),
            removed: 0,
            exact: false,
        };
    }

    if new_lines.is_empty() {
        let new_header = match new_text {
            Some(_) => format!("b/{path}"),
            None => "/dev/null".to_owned(),
        };
        let mut patch = format!(
            "--- a/{path}\n+++ {new_header}\n@@ -1,{} +0,0 @@\n",
            old_lines.len()
        );
        for line in &old_lines {
            patch.push('-');
            patch.push_str(line);
            patch.push('\n');
        }
        return FileDiff {
            path: path.to_owned(),
            patch,
            added: 0,
            removed: u32::try_from(old_lines.len()).unwrap_or(u32::MAX),
            exact: false,
        };
    }

    let ops = diff_lines(&old_lines, &new_lines);
    let mut added: u32 = 0;
    let mut removed: u32 = 0;
    for op in &ops {
        match op {
            DiffOp::Insert(_) => added = added.saturating_add(1),
            DiffOp::Delete(_) => removed = removed.saturating_add(1),
            DiffOp::Equal(_, _) => {}
        }
    }

    let patch = format_unified_patch(path, &old_lines, &new_lines, &ops);
    FileDiff {
        path: path.to_owned(),
        patch,
        added,
        removed,
        exact: false,
    }
}

/// The diff of a file that is made (`old_text` is `None`) or deleted (`new_text` is `None`), from
/// its whole text: [`build_file_diff`], with a last line that has no line break marked as git
/// marks it. `exact`, unless reversing it could not give the file back: an empty file has no lines
/// to show, `\r\n` line breaks are not kept, and a path with a control character breaks the header.
pub fn whole_file_diff(path: &str, old_text: Option<&str>, new_text: Option<&str>) -> FileDiff {
    let text = old_text.or(new_text).unwrap_or_default();
    let mut diff = build_file_diff(path, old_text, new_text);
    if !diff.patch.is_empty() && !text.ends_with('\n') {
        diff.patch.push_str(NO_NEWLINE_MARK);
    }
    diff.exact = (old_text.is_none() || new_text.is_none())
        && !diff.patch.is_empty()
        && !text.contains("\r\n")
        && !path.contains(char::is_control);
    diff
}

fn diff_lines<T: PartialEq>(old: &[T], new: &[T]) -> Vec<DiffOp> {
    let mut prefix = 0usize;
    let min_len = old.len().min(new.len());
    while prefix < min_len && old[prefix] == new[prefix] {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < (old.len() - prefix).min(new.len() - prefix)
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid_end = old.len() - suffix;
    let new_mid_end = new.len() - suffix;
    let m = old_mid_end - prefix;
    let n = new_mid_end - prefix;

    let mut ops = Vec::with_capacity(old.len() + new.len());
    for i in 0..prefix {
        ops.push(DiffOp::Equal(i, i));
    }

    if m == 0 {
        for j in prefix..new_mid_end {
            ops.push(DiffOp::Insert(j));
        }
    } else if n == 0 {
        for i in prefix..old_mid_end {
            ops.push(DiffOp::Delete(i));
        }
    } else if m.saturating_mul(n) <= MAX_LCS_CELLS {
        let cols = n + 1;
        let mut dp = vec![0u32; (m + 1) * cols];
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                dp[i * cols + j] = if old[prefix + i] == new[prefix + j] {
                    dp[(i + 1) * cols + (j + 1)] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                };
            }
        }
        let (mut i, mut j) = (0usize, 0usize);
        while i < m && j < n {
            if old[prefix + i] == new[prefix + j] {
                ops.push(DiffOp::Equal(prefix + i, prefix + j));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                ops.push(DiffOp::Delete(prefix + i));
                i += 1;
            } else {
                ops.push(DiffOp::Insert(prefix + j));
                j += 1;
            }
        }
        while i < m {
            ops.push(DiffOp::Delete(prefix + i));
            i += 1;
        }
        while j < n {
            ops.push(DiffOp::Insert(prefix + j));
            j += 1;
        }
    } else {
        for i in prefix..old_mid_end {
            ops.push(DiffOp::Delete(i));
        }
        for j in prefix..new_mid_end {
            ops.push(DiffOp::Insert(j));
        }
    }

    for k in 0..suffix {
        ops.push(DiffOp::Equal(old_mid_end + k, new_mid_end + k));
    }

    ops
}

fn format_unified_patch(path: &str, old: &[&str], new: &[&str], ops: &[DiffOp]) -> String {
    let change_indices: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(idx, op)| (!matches!(op, DiffOp::Equal(_, _))).then_some(idx))
        .collect();
    if change_indices.is_empty() {
        return String::new();
    }

    // Group changes into hunks separated by more than 2 * DIFF_CONTEXT_LINES equal lines.
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut start = change_indices[0].saturating_sub(DIFF_CONTEXT_LINES);
    let mut end = (change_indices[0] + DIFF_CONTEXT_LINES + 1).min(ops.len());

    for &idx in &change_indices[1..] {
        let next_start = idx.saturating_sub(DIFF_CONTEXT_LINES);
        let next_end = (idx + DIFF_CONTEXT_LINES + 1).min(ops.len());
        if next_start <= end {
            end = next_end;
        } else {
            ranges.push((start, end));
            start = next_start;
            end = next_end;
        }
    }
    ranges.push((start, end));

    let mut patch = format!("--- a/{path}\n+++ b/{path}\n");
    for (hunk_start, hunk_end) in ranges {
        let slice = &ops[hunk_start..hunk_end];
        let mut old_count = 0usize;
        let mut new_count = 0usize;
        let mut old_first: Option<usize> = None;
        let mut new_first: Option<usize> = None;

        for op in slice {
            match *op {
                DiffOp::Equal(oi, ni) => {
                    old_first.get_or_insert(oi);
                    new_first.get_or_insert(ni);
                    old_count += 1;
                    new_count += 1;
                }
                DiffOp::Delete(oi) => {
                    old_first.get_or_insert(oi);
                    old_count += 1;
                }
                DiffOp::Insert(ni) => {
                    new_first.get_or_insert(ni);
                    new_count += 1;
                }
            }
        }

        let old_start = if old_count == 0 {
            0
        } else {
            old_first.unwrap_or(0) + 1
        };
        let new_start = if new_count == 0 {
            0
        } else {
            new_first.unwrap_or(0) + 1
        };

        patch.push_str(&format!(
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
        ));
        for op in slice {
            match *op {
                DiffOp::Equal(oi, _) => {
                    patch.push(' ');
                    patch.push_str(old[oi]);
                    patch.push('\n');
                }
                DiffOp::Delete(oi) => {
                    patch.push('-');
                    patch.push_str(old[oi]);
                    patch.push('\n');
                }
                DiffOp::Insert(ni) => {
                    patch.push('+');
                    patch.push_str(new[ni]);
                    patch.push('\n');
                }
            }
        }
    }

    patch
}

/// The first line of an approval's text when it writes a whole file where one may be already:
/// what that file holds now is never read, so it is not shown.
pub const REPLACES_FILE: &str =
    "Replaces the file that is there now; what it holds now is not shown.";

/// Whether writing a whole file at `path` may replace one that is there: something other than a
/// folder is at that path, or that cannot be found out. A relative path is taken from `folder`.
/// Only whether something is there is looked at; nothing is ever read, so a path an agent names
/// cannot become a way to show a file's content.
pub fn may_replace_file(folder: &Path, path: &str) -> bool {
    match std::fs::metadata(folder.join(path)) {
        Ok(found) => !found.is_dir(),
        Err(err) => err.kind() != std::io::ErrorKind::NotFound,
    }
}

/// What the texts given to [`exact_file_diff`] are, which says how the end of each is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKind {
    /// A whole file: a last line with no line break is followed by `\ No newline at end of file`,
    /// as in any unified diff.
    File,
    /// A part of a file, such as the text an edit replaces and its replacement: a text that ends
    /// with a line break has `\ Ends with a line break` after its last line, and one that does not
    /// has no mark (it ends where the file goes on).
    Part,
}

const NO_NEWLINE_MARK: &str = "\\ No newline at end of file\n";
const LINE_BREAK_MARK: &str = "\\ Ends with a line break\n";

impl TextKind {
    fn mark(self) -> &'static str {
        match self {
            TextKind::File => NO_NEWLINE_MARK,
            TextKind::Part => LINE_BREAK_MARK,
        }
    }
}

/// One line of a text without its `\n` (a `\r` before it stays in `text`), and whether the mark of
/// its [`TextKind`] follows it. Two lines are the same line only with the same mark, so a marked
/// line that both texts share is the last line of both.
#[derive(PartialEq)]
struct Line<'a> {
    text: &'a str,
    marked: bool,
}

fn split_lines(text: &str, kind: TextKind) -> Vec<Line<'_>> {
    let pieces: Vec<&str> = text.split_inclusive('\n').collect();
    let count = pieces.len();
    pieces
        .into_iter()
        .enumerate()
        .map(|(index, piece)| {
            let (text, ended) = match piece.strip_suffix('\n') {
                Some(text) => (text, true),
                None => (piece, false),
            };
            let marked = match kind {
                TextKind::File => !ended,
                TextKind::Part => ended && index + 1 == count,
            };
            Line { text, marked }
        })
        .collect()
}

/// A path as it is written in a patch's `---`/`+++` header after `a/` or `b/`: an absolute path
/// without its leading slash (`b/Users/…`, as `git diff --no-index` writes it), and a line break
/// written out, so a file name can never add lines of its own to the patch.
fn header_path(prefix: &str, path: &str) -> String {
    let path = path.strip_prefix('/').unwrap_or(path);
    format!("{prefix}/{}", path.replace('\n', "\\u{000A}"))
}

/// Builds the diff an approval shows: one hunk that holds every line of both texts, so the old and
/// the new text can each be rebuilt from the patch alone, byte for byte. `None` on a side stands
/// for no file (`/dev/null`); how a text's end is marked follows `kind` ([`TextKind`]), and a
/// carriage return stays in its line. Texts too large to compare line by line keep their common
/// first and last lines and show the rest as removed and added, which is still exact.
pub fn exact_file_diff(
    path: &str,
    old_text: Option<&str>,
    new_text: Option<&str>,
    kind: TextKind,
) -> FileDiff {
    let old: Vec<Line<'_>> = old_text
        .map(|text| split_lines(text, kind))
        .unwrap_or_default();
    let new: Vec<Line<'_>> = new_text
        .map(|text| split_lines(text, kind))
        .unwrap_or_default();
    let ops = diff_lines(&old, &new);

    let side = |text: Option<&str>, prefix: &str| match text {
        Some(_) => header_path(prefix, path),
        None => "/dev/null".to_owned(),
    };
    let mut patch = format!("--- {}\n+++ {}\n", side(old_text, "a"), side(new_text, "b"));
    let (mut added, mut removed) = (0u32, 0u32);
    if !ops.is_empty() {
        let start = |count: usize| usize::from(count > 0);
        patch.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            start(old.len()),
            old.len(),
            start(new.len()),
            new.len()
        ));
        let mut push = |prefix: char, line: &Line<'_>| {
            patch.push(prefix);
            patch.push_str(line.text);
            patch.push('\n');
            if line.marked {
                patch.push_str(kind.mark());
            }
        };
        for op in ops {
            match op {
                DiffOp::Equal(oi, _) => push(' ', &old[oi]),
                DiffOp::Delete(oi) => {
                    removed = removed.saturating_add(1);
                    push('-', &old[oi]);
                }
                DiffOp::Insert(ni) => {
                    added = added.saturating_add(1);
                    push('+', &new[ni]);
                }
            }
        }
    }
    FileDiff {
        path: path.to_owned(),
        patch,
        added,
        removed,
        exact: false,
    }
}

/// The old and the new text as an [`exact_file_diff`] patch holds them, read back line by line:
/// `None` for a side that is `/dev/null`.
#[cfg(test)]
pub(crate) fn rebuild(patch: &str, kind: TextKind) -> (Option<String>, Option<String>) {
    let mut lines = patch.split_inclusive('\n');
    let old_header = lines.next().unwrap();
    let new_header = lines.next().unwrap();
    // Each side's lines without their `\n`, each with whether a mark followed it.
    let mut old: Option<Vec<(String, bool)>> =
        (!old_header.starts_with("--- /dev/null")).then(Vec::new);
    let mut new: Option<Vec<(String, bool)>> =
        (!new_header.starts_with("+++ /dev/null")).then(Vec::new);
    let mut last: Vec<u8> = Vec::new();
    for line in lines {
        if line.starts_with("@@ ") {
            continue;
        }
        if line.starts_with('\\') {
            assert_eq!(line, kind.mark(), "a mark of another kind of text");
            for (side, on) in [
                (&mut old, last.contains(&b'o')),
                (&mut new, last.contains(&b'n')),
            ] {
                if on {
                    side.as_mut().unwrap().last_mut().unwrap().1 = true;
                }
            }
            continue;
        }
        let (prefix, body) = line.split_at(1);
        let body = body.strip_suffix('\n').unwrap().to_owned();
        last.clear();
        if prefix == " " || prefix == "-" {
            old.as_mut().unwrap().push((body.clone(), false));
            last.push(b'o');
        }
        if prefix == " " || prefix == "+" {
            new.as_mut().unwrap().push((body, false));
            last.push(b'n');
        }
    }
    let text = |lines: Vec<(String, bool)>| {
        let count = lines.len();
        let mut text = String::new();
        for (index, (line, marked)) in lines.into_iter().enumerate() {
            text.push_str(&line);
            let ended = match kind {
                TextKind::File => !marked,
                TextKind::Part => index + 1 < count || marked,
            };
            if ended {
                text.push('\n');
            }
        }
        text
    };
    (old.map(text), new.map(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Applies the patch to `old` (or, reversed, to `new`) and checks that the other side comes
    /// out, byte for byte.
    fn apply(patch: &str, kind: TextKind, from: &str, reverse: bool) -> String {
        let (old, new) = rebuild(patch, kind);
        let (source, target) = if reverse { (new, old) } else { (old, new) };
        assert_eq!(
            source.unwrap_or_default(),
            from,
            "the patch does not start from this text"
        );
        target.unwrap_or_default()
    }

    #[test]
    fn an_exact_diff_rebuilds_both_texts_byte_for_byte() {
        let big_old: String = (0..3000).map(|i| format!("line {i}\n")).collect();
        let big_new: String = (0..3000).map(|i| format!("row {i}\n")).collect();
        let pairs: Vec<(Option<&str>, Option<&str>)> = vec![
            (Some(""), Some("")),
            (None, Some("")),
            (Some(""), None),
            (None, Some("one line")),
            (Some("one line"), Some("one line\n")),
            (Some("a\r\nb\r\n"), Some("a\nb\n")),
            (Some("a\nb\n"), Some("a\nb")),
            (Some("keep\nold\nkeep\n"), Some("keep\nnew\nkeep\n")),
            (Some("same\n"), Some("same\n")),
            (Some("\t \n  \n"), Some("x\n   ")),
            (Some("a\n"), Some("b\na\n")),
            (Some("a\n"), Some("a\nb")),
            (Some("a"), Some("a\n")),
            (Some("\n"), Some("")),
            (Some("x\n\n"), Some("x\n")),
            (Some(big_old.as_str()), Some(big_new.as_str())),
        ];
        for kind in [TextKind::File, TextKind::Part] {
            for (old, new) in &pairs {
                let (old, new) = (*old, *new);
                let diff = exact_file_diff("dir/file.txt", old, new, kind);
                let (got_old, got_new) = rebuild(&diff.patch, kind);
                assert_eq!(got_old.as_deref(), old, "{kind:?} {:?}", diff.patch);
                assert_eq!(got_new.as_deref(), new, "{kind:?} {:?}", diff.patch);
                assert_eq!(
                    apply(&diff.patch, kind, old.unwrap_or_default(), false),
                    new.unwrap_or_default()
                );
                assert_eq!(
                    apply(&diff.patch, kind, new.unwrap_or_default(), true),
                    old.unwrap_or_default()
                );
            }
        }

        // The large pair is past the line-by-line method: one hunk of every old line removed and
        // every new line added.
        const { assert!(3000 * 3000 > MAX_LCS_CELLS) };
        let big = exact_file_diff("big.txt", Some(&big_old), Some(&big_new), TextKind::File);
        assert_eq!((big.added, big.removed), (3000, 3000));
        assert_eq!(big.patch.matches("@@ ").count(), 1);

        // A whole file marks a last line with no line break.
        let small = exact_file_diff("a.txt", Some("x\ny"), Some("x\nz\n"), TextKind::File);
        assert_eq!(
            small.patch,
            "--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n x\n-y\n\\ No newline at end of file\n+z\n"
        );
        assert_eq!((small.added, small.removed), (1, 1));
        let created = exact_file_diff("n.txt", None, Some("hi\n"), TextKind::File);
        assert_eq!(
            created.patch,
            "--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1,1 @@\n+hi\n"
        );
        // A part of a file: the ordinary edit shows only its lines; a final line break is marked
        // on exactly the side that has it.
        let edit = exact_file_diff(
            "a.txt",
            Some("build is red."),
            Some("build is blue."),
            TextKind::Part,
        );
        assert_eq!(
            edit.patch,
            "--- a/a.txt\n+++ b/a.txt\n@@ -1,1 +1,1 @@\n-build is red.\n+build is blue.\n"
        );
        let split = exact_file_diff("a.txt", Some("x\ny"), Some("x\nz\n"), TextKind::Part);
        assert_eq!(
            split.patch,
            "--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n x\n-y\n+z\n\\ Ends with a line break\n"
        );
        // An absolute path is written without a doubled slash, as `git diff --no-index` does.
        let absolute = exact_file_diff("/Users/me/made.txt", None, Some("made\n"), TextKind::File);
        assert!(
            absolute
                .patch
                .starts_with("--- /dev/null\n+++ b/Users/me/made.txt\n"),
            "{}",
            absolute.patch
        );
        assert_eq!(absolute.path, "/Users/me/made.txt");
        // A line break in a path cannot add lines to the patch.
        let odd = exact_file_diff("x\n+++ b/evil", None, Some("hi\n"), TextKind::File);
        assert_eq!(odd.patch.lines().count(), 4);
        assert_eq!(odd.path, "x\n+++ b/evil");
    }

    #[cfg(unix)]
    #[test]
    fn a_whole_file_may_replace_one_that_is_there_or_cannot_be_looked_at() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("there.txt"), "secret").unwrap();
        std::fs::create_dir(folder.path().join("sub")).unwrap();
        let absolute = folder.path().join("there.txt");
        // A file that is there, by a relative and by an absolute path.
        assert!(may_replace_file(folder.path(), "there.txt"));
        assert!(may_replace_file(
            Path::new("/nowhere"),
            absolute.to_str().unwrap()
        ));
        // Nothing there.
        assert!(!may_replace_file(folder.path(), "missing.txt"));
        assert!(!may_replace_file(folder.path(), "sub/missing.txt"));
        // A path that cannot be looked at: the folder it is in may not be searched.
        let closed = folder.path().join("closed");
        std::fs::create_dir(&closed).unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let unknown = may_replace_file(folder.path(), "closed/anything.txt");
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(unknown);
    }

    #[test]
    fn build_file_diff_handles_add_delete_modify_and_unchanged() {
        let added = build_file_diff("new.rs", None, Some("fn main() {}\nprintln!();\n"));
        assert_eq!(added.path, "new.rs");
        assert_eq!(added.added, 2);
        assert_eq!(added.removed, 0);
        assert!(added.patch.contains("--- /dev/null\n+++ b/new.rs\n"));
        assert!(added.patch.contains("+fn main() {}\n"));

        let deleted = build_file_diff("old.rs", Some("a\nb\n"), None);
        assert_eq!(deleted.added, 0);
        assert_eq!(deleted.removed, 2);
        assert!(deleted.patch.contains("--- a/old.rs\n+++ /dev/null\n"));
        assert!(deleted.patch.contains("-a\n-b\n"));

        let modified = build_file_diff("lib.rs", Some("a\nb\nc\n"), Some("a\nB1\nB2\nc\n"));
        assert_eq!(modified.added, 2);
        assert_eq!(modified.removed, 1);
        assert!(modified.patch.contains("--- a/lib.rs\n+++ b/lib.rs\n"));
        assert!(modified.patch.contains(" a\n-b\n+B1\n+B2\n c\n"));

        let same = build_file_diff("same.rs", Some("x\ny\n"), Some("x\ny\n"));
        assert_eq!(same.added, 0);
        assert_eq!(same.removed, 0);
        assert!(same.patch.is_empty());
    }

    #[test]
    fn an_empty_file_that_is_there_is_not_a_file_that_is_not() {
        // Filling an empty file keeps it on the old side: reversed, it is emptied, not deleted.
        let filled = build_file_diff("notes.txt", Some(""), Some("one\ntwo\n"));
        assert_eq!(
            filled.patch,
            "--- a/notes.txt\n+++ b/notes.txt\n@@ -0,0 +1,2 @@\n+one\n+two\n"
        );
        assert_eq!((filled.added, filled.removed), (2, 0));
        // Emptying one keeps it on the new side.
        let emptied = build_file_diff("notes.txt", Some("one\n"), Some(""));
        assert_eq!(
            emptied.patch,
            "--- a/notes.txt\n+++ b/notes.txt\n@@ -1,1 +0,0 @@\n-one\n"
        );
        // A file that was not there, and one that is gone, are `/dev/null`.
        assert!(
            build_file_diff("notes.txt", None, Some("one\n"))
                .patch
                .starts_with("--- /dev/null\n+++ b/notes.txt\n")
        );
        assert!(
            build_file_diff("notes.txt", Some("one\n"), None)
                .patch
                .starts_with("--- a/notes.txt\n+++ /dev/null\n")
        );
    }

    #[test]
    fn a_made_or_deleted_file_is_exact_only_when_its_text_is_kept_whole() {
        let made = whole_file_diff("a.txt", None, Some("one\ntwo"));
        assert_eq!(
            made.patch,
            "--- /dev/null\n+++ b/a.txt\n@@ -0,0 +1,2 @@\n+one\n+two\n\\ No newline at end of file\n"
        );
        assert!(made.exact);
        let deleted = whole_file_diff("a.txt", Some("one\n"), None);
        assert_eq!(
            deleted.patch,
            "--- a/a.txt\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-one\n"
        );
        assert!(deleted.exact);
        assert!(!whole_file_diff("a.txt", None, Some("")).exact);
        assert!(!whole_file_diff("a.txt", None, Some("one\r\n")).exact);
        assert!(!whole_file_diff("a\nb", None, Some("one\n")).exact);
        // A file that stays was not made.
        assert!(!whole_file_diff("a.txt", Some(""), Some("one\n")).exact);
    }
}
