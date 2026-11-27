//! Line diff for displaying a proposal. The repository has no text-against-text diff helper
//! (`ctx/output_diff.rs` only compacts diffs git already produced), so this is a small LCS.

const CONTEXT_LINES: usize = 3;
/// Above this many line pairs the table is skipped and the whole text is shown as replaced.
const MAX_CELLS: usize = 4_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Keep,
    Remove,
    Add,
}

/// `-`/`+` lines with three lines of context; `...` marks an elided unchanged run. Empty when
/// the texts are equal.
pub fn render(before: &str, after: &str) -> String {
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    let ops = diff_ops(&old, &new);
    if ops.iter().all(|(op, _)| *op == Op::Keep) {
        return String::new();
    }
    let shown: Vec<bool> = (0..ops.len())
        .map(|index| {
            let from = index.saturating_sub(CONTEXT_LINES);
            let to = (index + CONTEXT_LINES + 1).min(ops.len());
            ops[from..to].iter().any(|(op, _)| *op != Op::Keep)
        })
        .collect();
    let mut out = String::new();
    let mut elided = false;
    for ((op, line), show) in ops.iter().zip(shown) {
        if !show {
            if !elided {
                out.push_str("...\n");
                elided = true;
            }
            continue;
        }
        elided = false;
        out.push(match op {
            Op::Keep => ' ',
            Op::Remove => '-',
            Op::Add => '+',
        });
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn diff_ops<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<(Op, &'a str)> {
    let replaced = || {
        old.iter()
            .map(|line| (Op::Remove, *line))
            .chain(new.iter().map(|line| (Op::Add, *line)))
            .collect()
    };
    if old.len().saturating_mul(new.len()) > MAX_CELLS {
        return replaced();
    }
    // lcs[i][j]: longest common subsequence of old[i..] and new[j..].
    let width = new.len() + 1;
    let mut lcs = vec![0u32; (old.len() + 1) * width];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            lcs[i * width + j] = if old[i] == new[j] {
                lcs[(i + 1) * width + j + 1] + 1
            } else {
                lcs[(i + 1) * width + j].max(lcs[i * width + j + 1])
            };
        }
    }
    let mut ops = Vec::with_capacity(old.len() + new.len());
    let (mut i, mut j) = (0, 0);
    while i < old.len() && j < new.len() {
        if old[i] == new[j] {
            ops.push((Op::Keep, old[i]));
            i += 1;
            j += 1;
        } else if lcs[(i + 1) * width + j] >= lcs[i * width + j + 1] {
            ops.push((Op::Remove, old[i]));
            i += 1;
        } else {
            ops.push((Op::Add, new[j]));
            j += 1;
        }
    }
    ops.extend(old[i..].iter().map(|line| (Op::Remove, *line)));
    ops.extend(new[j..].iter().map(|line| (Op::Add, *line)));
    ops
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_texts_render_nothing() {
        assert_eq!(render("a\nb\n", "a\nb\n"), "");
    }

    #[test]
    fn a_changed_line_shows_as_a_removal_and_an_addition_with_context() {
        assert_eq!(render("a\nb\nc\n", "a\nB\nc\n"), " a\n-b\n+B\n c\n");
    }

    #[test]
    fn a_new_file_is_all_additions() {
        assert_eq!(render("", "one\ntwo\n"), "+one\n+two\n");
    }

    #[test]
    fn distant_unchanged_lines_are_elided_once() {
        let before: String = (0..20).map(|n| format!("line {n}\n")).collect();
        let after = before.replace("line 10\n", "line ten\n");
        let diff = render(&before, &after);
        assert!(diff.starts_with("...\n line 7\n"), "{diff}");
        assert!(diff.contains("-line 10\n+line ten\n"), "{diff}");
        assert!(diff.ends_with(" line 13\n...\n"), "{diff}");
    }
}
