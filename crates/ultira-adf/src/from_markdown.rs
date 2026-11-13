//! Markdown (what pull request descriptions are written in) → the blocks the ADF renderer shows,
//! so a PR's description reads like a ticket's. Covers what descriptions use: headings,
//! paragraphs, lists (bullets, numbers, tasks), fenced code, quotes, rules, and inline bold,
//! italics, strikes, code and links. Anything else stays as its text.

use crate::{Block, Inline, Marks, Task};

pub fn from_markdown(text: &str) -> Vec<Block> {
    let lines: Vec<&str> = text.lines().map(|l| l.trim_end_matches('\r')).collect();
    blocks(&lines)
}

fn blocks(lines: &[&str]) -> Vec<Block> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            i += 1;
        } else if let Some(fence) = ["```", "~~~"].into_iter().find(|f| trimmed.starts_with(f)) {
            let language = trimmed[3..].trim();
            let mut body = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim_start().starts_with(fence) {
                body.push(lines[i]);
                i += 1;
            }
            i += 1;
            out.push(Block::CodeBlock { language: (!language.is_empty()).then(|| language.to_string()), text: body.join("\n") });
        } else if let Some(level) = heading_level(trimmed) {
            out.push(Block::Heading { level, content: inlines(trimmed[level as usize..].trim().trim_end_matches('#').trim()) });
            i += 1;
        } else if is_rule(trimmed) {
            out.push(Block::Rule);
            i += 1;
        } else if trimmed.starts_with('>') {
            let mut quoted = Vec::new();
            while i < lines.len() && lines[i].trim_start().starts_with('>') {
                let rest = lines[i].trim_start()[1..].strip_prefix(' ').unwrap_or(&lines[i].trim_start()[1..]);
                quoted.push(rest);
                i += 1;
            }
            out.push(Block::Blockquote(blocks(&quoted)));
        } else if list_item(trimmed).is_some() {
            let indent = line.len() - trimmed.len();
            let mut items: Vec<(Option<bool>, Vec<&str>)> = Vec::new();
            let ordered = list_item(trimmed).is_some_and(|(o, _)| o.is_some());
            let start = list_item(trimmed).and_then(|(o, _)| o).unwrap_or(1);
            while i < lines.len() {
                let l = lines[i];
                let t = l.trim_start();
                let here = l.len() - t.len();
                match list_item(t) {
                    Some((_, rest)) if here <= indent => {
                        let (task, rest) = task_box(rest);
                        items.push((task, vec![rest]));
                    }
                    // Nested lines and continuations belong to the item above.
                    _ if !t.is_empty() && (here > indent || !items.is_empty() && list_item(t).is_none() && i > 0 && !lines[i - 1].trim().is_empty()) => {
                        if let Some((_, body)) = items.last_mut() {
                            body.push(if here > indent { &l[(indent + 2).min(here)..] } else { t });
                        }
                    }
                    _ => break,
                }
                i += 1;
            }
            if items.iter().all(|(task, _)| task.is_some()) {
                out.push(Block::TaskList(items.into_iter().map(|(task, body)| Task { done: task == Some(true), content: inlines(&body.join(" ")) }).collect()));
            } else {
                let items: Vec<Vec<Block>> = items.into_iter().map(|(_, body)| blocks(&body)).collect();
                out.push(if ordered { Block::OrderedList { start, items } } else { Block::BulletList(items) });
            }
        } else {
            let mut para = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim_start();
                if t.is_empty() || heading_level(t).is_some() || t.starts_with("```") || t.starts_with('>') || (list_item(t).is_some() && !para.is_empty()) || is_rule(t) {
                    break;
                }
                para.push(t);
                i += 1;
            }
            // One paragraph; its line breaks are kept (descriptions are often written line by line).
            let mut content = Vec::new();
            for (n, l) in para.iter().enumerate() {
                if n > 0 {
                    content.push(Inline::HardBreak);
                }
                content.extend(inlines(l.trim_end()));
            }
            out.push(Block::Paragraph(content));
        }
    }
    out
}

fn heading_level(line: &str) -> Option<u8> {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    ((1..=6).contains(&hashes) && line[hashes..].starts_with(' ')).then_some(hashes as u8)
}

fn is_rule(line: &str) -> bool {
    let t: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    t.len() >= 3 && (t.chars().all(|c| c == '-') || t.chars().all(|c| c == '*') || t.chars().all(|c| c == '_'))
}

/// `- x`, `* x`, `+ x` → (None, "x"); `3. x` → (Some(3), "x").
fn list_item(line: &str) -> Option<(Option<u32>, &str)> {
    for bullet in ["- ", "* ", "+ "] {
        if let Some(rest) = line.strip_prefix(bullet) {
            return Some((None, rest));
        }
    }
    let digits = line.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && digits < 10 {
        let rest = &line[digits..];
        if let Some(rest) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some((line[..digits].parse().ok(), rest));
        }
    }
    None
}

/// `[ ] x` / `[x] x` → whether it's done, and the rest.
fn task_box(rest: &str) -> (Option<bool>, &str) {
    for (mark, done) in [("[ ] ", false), ("[x] ", true), ("[X] ", true)] {
        if let Some(rest) = rest.strip_prefix(mark) {
            return (Some(done), rest);
        }
    }
    (None, rest)
}

/// Inline marks: `**bold**`, `*em*` / `_em_`, `~~strike~~`, `` `code` ``, `[text](url)` and bare
/// `https://` links.
pub(crate) fn inlines(text: &str) -> Vec<Inline> {
    let mut out: Vec<Inline> = Vec::new();
    inline_into(text, &Marks::default(), &mut out);
    out
}

fn push_text(out: &mut Vec<Inline>, text: &str, marks: &Marks) {
    if text.is_empty() {
        return;
    }
    if let Some(Inline::Text { text: last, marks: m }) = out.last_mut()
        && m == marks
    {
        last.push_str(text);
        return;
    }
    out.push(Inline::Text { text: text.to_string(), marks: marks.clone() });
}

fn inline_into(text: &str, marks: &Marks, out: &mut Vec<Inline>) {
    let mut rest = text;
    let mut plain = String::new();
    while let Some(c) = rest.chars().next() {
        // `code`
        if c == '`'
            && let Some(end) = rest[1..].find('`')
        {
            push_text(out, &std::mem::take(&mut plain), marks);
            push_text(out, &rest[1..1 + end], &Marks { code: true, ..marks.clone() });
            rest = &rest[end + 2..];
            continue;
        }
        // [text](url)
        if c == '['
            && let Some(close) = rest.find("](")
            && let Some(end) = rest[close..].find(')')
        {
            let (label, url) = (&rest[1..close], &rest[close + 2..close + end]);
            if !url.contains(' ') {
                push_text(out, &std::mem::take(&mut plain), marks);
                inline_into(label, &Marks { link: Some(url.to_string()), ..marks.clone() }, out);
                rest = &rest[close + end + 1..];
                continue;
            }
        }
        // **bold**, ~~strike~~, *em*, _em_
        let delimited = [("**", 0), ("__", 0), ("~~", 1), ("*", 2), ("_", 2)];
        if let Some((open, kind)) = delimited.iter().find(|(d, _)| rest.starts_with(d))
            && rest[open.len()..].chars().next().is_some_and(|c| !c.is_whitespace())
            && let Some(end) = rest[open.len()..].find(open)
            && end > 0
            // `snake_case` stays text.
            && !(*open == "_" && plain.chars().last().is_some_and(char::is_alphanumeric))
        {
            let inner = &rest[open.len()..open.len() + end];
            let mut m = marks.clone();
            match kind {
                0 => m.strong = true,
                1 => m.strike = true,
                _ => m.em = true,
            }
            push_text(out, &std::mem::take(&mut plain), marks);
            inline_into(inner, &m, out);
            rest = &rest[open.len() * 2 + end..];
            continue;
        }
        if (rest.starts_with("https://") || rest.starts_with("http://")) && marks.link.is_none() {
            let end = rest.find(|ch: char| ch.is_whitespace() || ch == ')' || ch == '>').unwrap_or(rest.len());
            let url = rest[..end].trim_end_matches(['.', ',', ';', ':']);
            push_text(out, &std::mem::take(&mut plain), marks);
            push_text(out, url, &Marks { link: Some(url.to_string()), ..marks.clone() });
            rest = &rest[url.len()..];
            continue;
        }
        plain.push(c);
        rest = &rest[c.len_utf8()..];
    }
    push_text(out, &plain, marks);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str) -> Inline {
        Inline::Text { text: t.into(), marks: Marks::default() }
    }

    #[test]
    fn blocks_of_a_description() {
        let md = "## What\n\nAdds **coupon** codes.\nSee `apply()`.\n\n- one\n- two\n\n1. first\n2. second\n\n- [x] tests\n- [ ] docs\n\n```ts\nconst a = 1;\n```\n\n> quoted\n\n---";
        let b = from_markdown(md);
        assert!(matches!(&b[0], Block::Heading { level: 2, content } if content == &[text("What")]));
        assert!(matches!(&b[1], Block::Paragraph(c) if c.contains(&Inline::HardBreak) && c.iter().any(|i| matches!(i, Inline::Text { marks, .. } if marks.strong))));
        assert!(matches!(&b[2], Block::BulletList(items) if items.len() == 2));
        assert!(matches!(&b[3], Block::OrderedList { start: 1, items } if items.len() == 2));
        assert!(matches!(&b[4], Block::TaskList(tasks) if tasks[0].done && !tasks[1].done));
        assert!(matches!(&b[5], Block::CodeBlock { language: Some(l), text } if l == "ts" && text == "const a = 1;"));
        assert!(matches!(&b[6], Block::Blockquote(_)));
        assert_eq!(b[7], Block::Rule);
    }

    #[test]
    fn inline_marks_and_links() {
        let i = inlines("a [docs](https://x.dev/a) and https://y.dev/b. snake_case _em_ ~~no~~");
        assert!(i.iter().any(|i| matches!(i, Inline::Text { text, marks } if text == "docs" && marks.link.as_deref() == Some("https://x.dev/a"))));
        assert!(i.iter().any(|i| matches!(i, Inline::Text { text, marks } if text == "https://y.dev/b" && marks.link.is_some())));
        assert!(i.iter().any(|i| matches!(i, Inline::Text { text, .. } if text.contains("snake_case"))));
        assert!(i.iter().any(|i| matches!(i, Inline::Text { text, marks } if text == "em" && marks.em)));
        assert!(i.iter().any(|i| matches!(i, Inline::Text { text, marks } if text == "no" && marks.strike)));
    }

    #[test]
    fn plain_text_stays_text() {
        assert_eq!(from_markdown("just words"), vec![Block::Paragraph(vec![text("just words")])]);
        assert!(from_markdown("").is_empty());
    }
}
