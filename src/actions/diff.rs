use similar::TextDiff;

const MAX_DIFF_LINES: usize = 120;

/// Produce a readable unified diff between `old` and `new`, truncating very long previews.
pub fn unified_diff(label: &str, old: &str, new: &str) -> String {
    if old == new {
        return format!("(No changes to {})", label);
    }

    let diff = TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{}", label), &format!("b/{}", label))
        .to_string();

    let lines: Vec<&str> = diff.lines().collect();
    if lines.len() <= MAX_DIFF_LINES {
        diff.trim_end().to_string()
    } else {
        let mut truncated = lines[..MAX_DIFF_LINES].join("\n");
        truncated.push_str(&format!(
            "\n... ({} more diff line(s) truncated)",
            lines.len() - MAX_DIFF_LINES
        ));
        truncated
    }
}

/// Produce a preview snippet for newly created text files.
pub fn new_file_preview(label: &str, content: &str) -> String {
    let lines: Vec<&str> = content.lines().collect();
    let header = format!("+++ b/{} (NEW FILE, {} line(s), {} byte(s))", label, lines.len(), content.len());
    let shown = lines.len().min(60);
    let mut out = vec![header];
    for line in &lines[..shown] {
        out.push(format!("+{}", line));
    }
    if lines.len() > shown {
        out.push(format!("... ({} more line(s) truncated)", lines.len() - shown));
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_unified_diff_and_new_file_preview() {
        let diff = unified_diff("notes.md", "line1\nold\nline3\n", "line1\nnew\nline3\n");
        assert!(diff.contains("-old"));
        assert!(diff.contains("+new"));
        let preview = new_file_preview("fresh.md", "# Title\nbody");
        assert!(preview.contains("NEW FILE"));
        assert!(preview.contains("+# Title"));
    }
}
