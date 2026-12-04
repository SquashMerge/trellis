//! The preview's per-file unified diff (#1378). Install's edits are local, so the diff is one
//! hunk: the lines between the common prefix and the common suffix, with three lines of
//! context around them.

const CONTEXT: usize = 3;

fn lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

fn show(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

/// A diff header path: `a/<relative>`, or an absolute path as it is.
fn side(prefix: &str, label: &str) -> String {
    if label.starts_with('/') {
        label.to_owned()
    } else {
        format!("{prefix}/{label}")
    }
}

/// A unified diff of `before` (absent: a new file) and `after` (absent: a deleted file), with
/// `label` in its headers. Empty when nothing changed.
pub fn unified(label: &str, before: Option<&str>, after: Option<&str>) -> String {
    let old = lines(before.unwrap_or(""));
    let new = lines(after.unwrap_or(""));
    if before == after {
        return String::new();
    }
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let start = prefix.saturating_sub(CONTEXT);
    let old_end = (old.len() - suffix + CONTEXT).min(old.len());
    let new_end = (new.len() - suffix + CONTEXT).min(new.len());
    let mut out = format!(
        "--- {}\n+++ {}\n",
        if before.is_some() {
            side("a", label)
        } else {
            "/dev/null".into()
        },
        if after.is_some() {
            side("b", label)
        } else {
            "/dev/null".into()
        },
    );
    let range = |from: usize, to: usize| {
        let count = to - from;
        let first = if count == 0 { from } else { from + 1 };
        format!("{first},{count}")
    };
    out.push_str(&format!(
        "@@ -{} +{} @@\n",
        range(start, old_end),
        range(start, new_end)
    ));
    for line in &old[start..prefix] {
        out.push_str(&format!(" {}\n", show(line)));
    }
    for line in &old[prefix..old.len() - suffix] {
        out.push_str(&format!("-{}\n", show(line)));
    }
    for line in &new[prefix..new.len() - suffix] {
        out.push_str(&format!("+{}\n", show(line)));
    }
    for line in &old[old.len() - suffix..old_end] {
        out.push_str(&format!(" {}\n", show(line)));
    }
    let lost = |text: Option<&str>| text.is_some_and(|t| !t.is_empty() && !t.ends_with('\n'));
    if lost(before) != lost(after) {
        out.push_str("\\ The final line ending changes\n");
    }
    out
}
