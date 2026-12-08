//! Shared unified-diff [`FileDiff`] builder used by providers that report old/new file text.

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

/// Builds a unified diff [`FileDiff`] from optional `old_text` and `new_text`.
pub fn build_file_diff(path: &str, old_text: Option<&str>, new_text: &str) -> FileDiff {
    let old_lines: Vec<&str> = old_text.unwrap_or_default().lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();

    if old_lines == new_lines {
        return FileDiff {
            path: path.to_owned(),
            patch: String::new(),
            added: 0,
            removed: 0,
        };
    }

    if old_lines.is_empty() {
        let mut patch = format!(
            "--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n",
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
        };
    }

    if new_lines.is_empty() {
        let mut patch = format!(
            "--- a/{path}\n+++ /dev/null\n@@ -1,{} +0,0 @@\n",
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
    }
}

fn diff_lines(old: &[&str], new: &[&str]) -> Vec<DiffOp> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_file_diff_handles_add_delete_modify_and_unchanged() {
        let added = build_file_diff("new.rs", None, "fn main() {}\nprintln!();\n");
        assert_eq!(added.path, "new.rs");
        assert_eq!(added.added, 2);
        assert_eq!(added.removed, 0);
        assert!(added.patch.contains("--- /dev/null\n+++ b/new.rs\n"));
        assert!(added.patch.contains("+fn main() {}\n"));

        let deleted = build_file_diff("old.rs", Some("a\nb\n"), "");
        assert_eq!(deleted.added, 0);
        assert_eq!(deleted.removed, 2);
        assert!(deleted.patch.contains("--- a/old.rs\n+++ /dev/null\n"));
        assert!(deleted.patch.contains("-a\n-b\n"));

        let modified = build_file_diff("lib.rs", Some("a\nb\nc\n"), "a\nB1\nB2\nc\n");
        assert_eq!(modified.added, 2);
        assert_eq!(modified.removed, 1);
        assert!(modified.patch.contains("--- a/lib.rs\n+++ b/lib.rs\n"));
        assert!(modified.patch.contains(" a\n-b\n+B1\n+B2\n c\n"));

        let same = build_file_diff("same.rs", Some("x\ny\n"), "x\ny\n");
        assert_eq!(same.added, 0);
        assert_eq!(same.removed, 0);
        assert!(same.patch.is_empty());
    }
}
