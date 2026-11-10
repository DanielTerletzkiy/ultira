//! ADF → GitHub-flavoured Markdown, for handing tickets to tools that read text (AI agents).
//! Lossy where Markdown has no equivalent (colours, panel styling), never drops content.

use crate::{Block, Inline, Marks, PanelKind};

pub fn to_markdown(blocks: &[Block]) -> String {
    let mut out = String::new();
    write_blocks(blocks, "", &mut out);
    out.trim_end().to_string()
}

fn write_blocks(blocks: &[Block], indent: &str, out: &mut String) {
    for block in blocks {
        write_block(block, indent, out);
    }
}

/// Writes one block followed by a blank line (lists end without one to stay tight).
fn write_block(block: &Block, indent: &str, out: &mut String) {
    match block {
        Block::Paragraph(content) => line(out, indent, &inlines(content)),
        Block::Heading { level, content } => line(out, indent, &format!("{} {}", "#".repeat(usize::from((*level).clamp(1, 6))), inlines(content))),
        Block::BulletList(items) => list(items, indent, out, |_| "- ".to_string()),
        Block::OrderedList { start, items } => list(items, indent, out, |i| format!("{}. ", *start as usize + i)),
        Block::TaskList(tasks) => {
            for task in tasks {
                out.push_str(&format!("{indent}- [{}] {}\n", if task.done { "x" } else { " " }, inlines(&task.content)));
            }
            out.push('\n');
        }
        Block::CodeBlock { language, text } => {
            out.push_str(&format!("{indent}```{}\n", language.as_deref().unwrap_or_default()));
            for l in text.lines() {
                out.push_str(&format!("{indent}{l}\n"));
            }
            out.push_str(&format!("{indent}```\n\n"));
        }
        Block::Blockquote(content) => quoted(content, indent, None, out),
        Block::Panel { kind, content } => quoted(content, indent, Some(panel_label(*kind)), out),
        Block::Expand { title, content } => {
            line(out, indent, &format!("**{}**", if title.is_empty() { "Details" } else { title }));
            write_blocks(content, indent, out);
        }
        Block::Table(rows) => table(rows, indent, out),
        Block::Media { alt } => line(out, indent, &format!("[attachment{}]", alt.as_deref().map(|a| format!(": {a}")).unwrap_or_default())),
        Block::Card { url } => line(out, indent, &format!("<{url}>")),
        Block::Rule => line(out, indent, "---"),
        Block::Group(content) => write_blocks(content, indent, out),
        Block::Unsupported { text, .. } if !text.is_empty() => line(out, indent, text),
        Block::Unsupported { .. } => {}
    }
}

fn line(out: &mut String, indent: &str, text: &str) {
    for l in text.lines() {
        out.push_str(indent);
        out.push_str(l);
        out.push('\n');
    }
    out.push('\n');
}

fn list(items: &[Vec<Block>], indent: &str, out: &mut String, marker: impl Fn(usize) -> String) {
    for (i, item) in items.iter().enumerate() {
        let marker = marker(i);
        let nested = format!("{indent}{}", " ".repeat(marker.len()));
        let mut body = String::new();
        write_blocks(item, &nested, &mut body);
        // First line carries the marker instead of the indent; drop blank lines inside items.
        let mut lines = body.lines().filter(|l| !l.trim().is_empty());
        if let Some(first) = lines.next() {
            out.push_str(&format!("{indent}{marker}{}\n", first.strip_prefix(nested.as_str()).unwrap_or(first)));
        }
        for l in lines {
            out.push_str(l);
            out.push('\n');
        }
    }
    out.push('\n');
}

fn quoted(content: &[Block], indent: &str, label: Option<&str>, out: &mut String) {
    let mut body = String::new();
    if let Some(label) = label {
        body.push_str(&format!("**{label}:** "));
    }
    write_blocks(content, "", &mut body);
    for l in body.trim_end().lines() {
        out.push_str(format!("{indent}> {l}").trim_end());
        out.push('\n');
    }
    out.push('\n');
}

fn table(rows: &[Vec<crate::Cell>], indent: &str, out: &mut String) {
    let cell = |c: &crate::Cell| to_markdown(&c.content).replace('\n', "<br>").replace('|', "\\|");
    for (i, row) in rows.iter().enumerate() {
        out.push_str(&format!("{indent}| {} |\n", row.iter().map(cell).collect::<Vec<_>>().join(" | ")));
        if i == 0 {
            out.push_str(&format!("{indent}|{}\n", " --- |".repeat(row.len().max(1))));
        }
    }
    out.push('\n');
}

fn panel_label(kind: PanelKind) -> &'static str {
    match kind {
        PanelKind::Info => "Info",
        PanelKind::Note => "Note",
        PanelKind::Success => "Success",
        PanelKind::Warning => "Warning",
        PanelKind::Error => "Error",
        PanelKind::Custom => "Note",
    }
}

fn inlines(content: &[Inline]) -> String {
    let mut out = String::new();
    for inline in content {
        match inline {
            Inline::Text { text, marks } => out.push_str(&marked(text, marks)),
            Inline::Mention { name } => out.push_str(&format!("@{}", name.trim_start_matches('@'))),
            Inline::Emoji { text } => out.push_str(text),
            Inline::Status { text, .. } => out.push_str(&format!("[{}]", text.to_uppercase())),
            Inline::Date { millis } => out.push_str(&date(*millis)),
            Inline::Link { url } => out.push_str(&format!("<{url}>")),
            Inline::HardBreak => out.push('\n'),
        }
    }
    out
}

fn marked(text: &str, marks: &Marks) -> String {
    if marks.code {
        let inner = format!("`{text}`");
        return match &marks.link {
            Some(url) => format!("[{inner}]({url})"),
            None => inner,
        };
    }
    // Markdown emphasis can't start or end with whitespace: keep it outside.
    let core = text.trim();
    if core.is_empty() {
        return text.to_string();
    }
    let (lead, trail) = (&text[..text.len() - text.trim_start().len()], &text[text.trim_end().len()..]);
    let mut s = core.to_string();
    if marks.strike {
        s = format!("~~{s}~~");
    }
    if marks.em {
        s = format!("_{s}_");
    }
    if marks.strong {
        s = format!("**{s}**");
    }
    if let Some(url) = &marks.link {
        s = if url == core { format!("<{url}>") } else { format!("[{s}]({url})") };
    }
    format!("{lead}{s}{trail}")
}

/// `YYYY-MM-DD` (UTC) from Unix milliseconds, without a date library.
fn date(millis: i64) -> String {
    let days = millis.div_euclid(86_400_000);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cell, Task};

    fn text(t: &str) -> Inline {
        Inline::Text { text: t.into(), marks: Marks::default() }
    }

    fn bold(t: &str) -> Inline {
        Inline::Text { text: t.into(), marks: Marks { strong: true, ..Default::default() } }
    }

    #[test]
    fn renders_common_blocks() {
        let doc = vec![
            Block::Heading { level: 2, content: vec![text("Goal")] },
            Block::Paragraph(vec![text("Ship "), bold("it "), text("today")]),
            Block::TaskList(vec![
                Task { done: true, content: vec![text("Web server switchover")] },
                Task { done: false, content: vec![text("Firewall")] },
            ]),
            Block::BulletList(vec![vec![Block::Paragraph(vec![text("one")]), Block::BulletList(vec![vec![Block::Paragraph(vec![text("nested")])]])]]),
            Block::Panel { kind: PanelKind::Warning, content: vec![Block::Paragraph(vec![text("careful")])] },
            Block::Table(vec![
                vec![Cell { header: true, content: vec![Block::Paragraph(vec![text("Host")])] }],
                vec![Cell { header: false, content: vec![Block::Paragraph(vec![text("a|b")])] }],
            ]),
            Block::Paragraph(vec![Inline::Date { millis: 1_762_905_600_000 }, text(" "), Inline::Status { text: "done".into(), color: crate::StatusColor::Green }]),
        ];
        let md = to_markdown(&doc);
        assert_eq!(
            md,
            "## Goal\n\nShip **it** today\n\n- [x] Web server switchover\n- [ ] Firewall\n\n- one\n  - nested\n\n> **Warning:** careful\n\n| Host |\n| --- |\n| a\\|b |\n\n2025-11-12 [DONE]"
        );
    }
}
