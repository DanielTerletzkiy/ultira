//! Atlassian Document Format (ADF): the JSON tree Jira Cloud uses for descriptions and comments.
//!
//! [`parse`] turns it into a small typed tree that a renderer can walk without touching JSON.
//! Unknown nodes keep their plain text so nothing silently disappears.
//! Spec: <https://developer.atlassian.com/cloud/jira/platform/apis/document/structure/>

use std::ops::Range;

use serde_json::{Value, json};

mod from_markdown;
mod markdown;

pub use from_markdown::from_markdown;
pub use markdown::to_markdown;

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Paragraph(Vec<Inline>),
    Heading { level: u8, content: Vec<Inline> },
    BulletList(Vec<Vec<Block>>),
    OrderedList { start: u32, items: Vec<Vec<Block>> },
    TaskList(Vec<Task>),
    CodeBlock { language: Option<String>, text: String },
    Blockquote(Vec<Block>),
    Panel { kind: PanelKind, content: Vec<Block> },
    Expand { title: String, content: Vec<Block> },
    Table(Vec<Vec<Cell>>),
    Media { alt: Option<String> },
    Card { url: String },
    Rule,
    /// Children rendered in sequence (layout columns, extensions).
    Group(Vec<Block>),
    /// Anything this crate doesn't model yet, flattened to text.
    Unsupported { kind: String, text: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub done: bool,
    pub content: Vec<Inline>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    pub header: bool,
    pub content: Vec<Block>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelKind {
    Info,
    Note,
    Success,
    Warning,
    Error,
    Custom,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Inline {
    Text { text: String, marks: Marks },
    Mention { name: String },
    Emoji { text: String },
    Status { text: String, color: StatusColor },
    Date { millis: i64 },
    Link { url: String },
    HardBreak,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks {
    pub strong: bool,
    pub em: bool,
    pub code: bool,
    pub strike: bool,
    pub underline: bool,
    pub link: Option<String>,
    /// `#rrggbb` from the `textColor` mark.
    pub color: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusColor {
    Neutral,
    Purple,
    Blue,
    Red,
    Yellow,
    Green,
}

/// Parses an ADF `doc` node (or a bare array of blocks). Non-ADF input yields an empty document.
pub fn parse(doc: &Value) -> Vec<Block> {
    match doc {
        Value::Array(items) => blocks(items),
        Value::Object(_) => blocks(children(doc)),
        _ => Vec::new(),
    }
}

/// Plain text of a whole document, for search and previews.
pub fn plain_text(blocks: &[Block]) -> String {
    let mut out = String::new();
    for block in blocks {
        block_text(block, &mut out);
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    out.trim_end().to_string()
}

/// Wraps plain text into a minimal ADF document, e.g. for posting a comment.
pub fn doc_from_text(text: &str) -> Value {
    doc_with_mentions(text, &[])
}

/// An `@Name` in text being posted, by byte range, and whom it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionSpan {
    pub range: Range<usize>,
    pub account_id: String,
}

/// Like [`doc_from_text`], with each mention as a real mention node: Jira notifies only those.
/// Mentions that cross a line break, overlap or don't fit the text stay plain text.
pub fn doc_with_mentions(text: &str, mentions: &[MentionSpan]) -> Value {
    let mut start = 0;
    let paragraphs: Vec<Value> = text
        .split("\n\n")
        .map(|para| {
            let mut content = Vec::new();
            let mut at = start;
            for (i, raw) in para.split_inclusive('\n').enumerate() {
                if i > 0 {
                    content.push(json!({ "type": "hardBreak" }));
                }
                let line = raw.trim_end_matches('\n').trim_end_matches('\r');
                line_content(line, at, mentions, &mut content);
                at += raw.len();
            }
            start += para.len() + 2;
            json!({ "type": "paragraph", "content": content })
        })
        .collect();
    json!({ "type": "doc", "version": 1, "content": paragraphs })
}

/// Text and mention nodes of one line that starts at byte `offset` of the whole text.
fn line_content(line: &str, offset: usize, mentions: &[MentionSpan], out: &mut Vec<Value>) {
    let mut inside: Vec<&MentionSpan> = mentions
        .iter()
        .filter(|m| m.range.start >= offset && m.range.end <= offset + line.len() && !m.range.is_empty())
        .collect();
    inside.sort_by_key(|m| m.range.start);
    let mut cursor = 0;
    for m in inside {
        let range = m.range.start - offset..m.range.end - offset;
        let Some(name) = line.get(range.clone()).filter(|_| range.start >= cursor) else { continue };
        if range.start > cursor {
            out.push(json!({ "type": "text", "text": &line[cursor..range.start] }));
        }
        out.push(json!({ "type": "mention", "attrs": { "id": m.account_id, "text": name, "accessLevel": "" } }));
        cursor = range.end;
    }
    if cursor < line.len() {
        out.push(json!({ "type": "text", "text": &line[cursor..] }));
    }
}

fn children(node: &Value) -> &[Value] {
    node.get("content").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

fn attr<'a>(node: &'a Value, name: &str) -> Option<&'a Value> {
    node.get("attrs")?.get(name)
}

fn attr_str(node: &Value, name: &str) -> Option<String> {
    attr(node, name)?.as_str().map(str::to_string)
}

fn kind(node: &Value) -> &str {
    node.get("type").and_then(Value::as_str).unwrap_or_default()
}

fn blocks(nodes: &[Value]) -> Vec<Block> {
    nodes.iter().filter_map(block).collect()
}

fn block(node: &Value) -> Option<Block> {
    Some(match kind(node) {
        "paragraph" => Block::Paragraph(inlines(children(node))),
        "heading" => Block::Heading {
            level: attr(node, "level").and_then(Value::as_u64).unwrap_or(1).clamp(1, 6) as u8,
            content: inlines(children(node)),
        },
        "bulletList" => Block::BulletList(list_items(node)),
        "orderedList" => Block::OrderedList {
            start: attr(node, "order").and_then(Value::as_u64).unwrap_or(1) as u32,
            items: list_items(node),
        },
        "taskList" | "decisionList" => Block::TaskList(
            children(node)
                .iter()
                .map(|item| Task {
                    done: attr_str(item, "state").as_deref() == Some("DONE")
                        || attr_str(item, "state").as_deref() == Some("DECIDED"),
                    content: inlines(children(item)),
                })
                .collect(),
        ),
        "codeBlock" => Block::CodeBlock {
            language: attr_str(node, "language"),
            text: children(node).iter().filter_map(|t| t.get("text")?.as_str()).collect(),
        },
        "blockquote" => Block::Blockquote(blocks(children(node))),
        "panel" => Block::Panel {
            kind: match attr_str(node, "panelType").as_deref() {
                Some("note") => PanelKind::Note,
                Some("success") => PanelKind::Success,
                Some("warning") => PanelKind::Warning,
                Some("error") => PanelKind::Error,
                Some("custom") => PanelKind::Custom,
                _ => PanelKind::Info,
            },
            content: blocks(children(node)),
        },
        "expand" | "nestedExpand" => Block::Expand {
            title: attr_str(node, "title").unwrap_or_default(),
            content: blocks(children(node)),
        },
        "table" => Block::Table(
            children(node)
                .iter()
                .map(|row| {
                    children(row)
                        .iter()
                        .map(|cell| Cell { header: kind(cell) == "tableHeader", content: blocks(children(cell)) })
                        .collect()
                })
                .collect(),
        ),
        "mediaSingle" | "mediaGroup" => Block::Media {
            alt: children(node).iter().find_map(|m| attr_str(m, "alt").or_else(|| attr_str(m, "__fileName"))),
        },
        "blockCard" | "embedCard" => Block::Card { url: attr_str(node, "url")? },
        "rule" => Block::Rule,
        // Layouts only arrange columns side by side; reading them top to bottom keeps all content.
        "layoutSection" | "layoutColumn" | "bodiedExtension" => Block::Group(blocks(children(node))),
        other => {
            let mut text = String::new();
            for child in children(node) {
                raw_text(child, &mut text);
            }
            Block::Unsupported { kind: other.to_string(), text }
        }
    })
}

fn list_items(node: &Value) -> Vec<Vec<Block>> {
    children(node).iter().map(|item| blocks(children(item))).collect()
}

fn inlines(nodes: &[Value]) -> Vec<Inline> {
    nodes.iter().filter_map(inline).collect()
}

fn inline(node: &Value) -> Option<Inline> {
    Some(match kind(node) {
        "text" => Inline::Text { text: node.get("text")?.as_str()?.to_string(), marks: marks(node) },
        "hardBreak" => Inline::HardBreak,
        "mention" => Inline::Mention {
            name: attr_str(node, "text").unwrap_or_else(|| "@someone".into()).trim_start_matches('@').to_string(),
        },
        "emoji" => Inline::Emoji {
            text: attr_str(node, "text").or_else(|| attr_str(node, "shortName")).unwrap_or_default(),
        },
        "status" => Inline::Status {
            text: attr_str(node, "text").unwrap_or_default(),
            color: match attr_str(node, "color").as_deref() {
                Some("purple") => StatusColor::Purple,
                Some("blue") => StatusColor::Blue,
                Some("red") => StatusColor::Red,
                Some("yellow") => StatusColor::Yellow,
                Some("green") => StatusColor::Green,
                _ => StatusColor::Neutral,
            },
        },
        "date" => Inline::Date { millis: attr_str(node, "timestamp")?.parse().ok()? },
        "inlineCard" => Inline::Link { url: attr_str(node, "url")? },
        _ => {
            let mut text = String::new();
            raw_text(node, &mut text);
            if text.is_empty() {
                return None;
            }
            Inline::Text { text, marks: Marks::default() }
        }
    })
}

fn marks(node: &Value) -> Marks {
    let mut marks = Marks::default();
    for mark in node.get("marks").and_then(Value::as_array).into_iter().flatten() {
        match kind(mark) {
            "strong" => marks.strong = true,
            "em" => marks.em = true,
            "code" => marks.code = true,
            "strike" => marks.strike = true,
            "underline" => marks.underline = true,
            "link" => marks.link = attr_str(mark, "href"),
            "textColor" => marks.color = attr_str(mark, "color"),
            _ => {}
        }
    }
    marks
}

fn raw_text(node: &Value, out: &mut String) {
    if let Some(text) = node.get("text").and_then(Value::as_str) {
        out.push_str(text);
    } else if let Some(text) = attr_str(node, "text") {
        out.push_str(&text);
    }
    for child in children(node) {
        raw_text(child, out);
    }
}

fn inline_text(inlines: &[Inline], out: &mut String) {
    for inline in inlines {
        match inline {
            Inline::Text { text, .. } | Inline::Emoji { text } | Inline::Status { text, .. } => out.push_str(text),
            Inline::Mention { name } => {
                out.push('@');
                out.push_str(name);
            }
            Inline::Link { url } => out.push_str(url),
            Inline::Date { millis } => out.push_str(&millis.to_string()),
            Inline::HardBreak => out.push('\n'),
        }
    }
}

fn block_text(block: &Block, out: &mut String) {
    match block {
        Block::Paragraph(c) | Block::Heading { content: c, .. } => inline_text(c, out),
        Block::BulletList(items) | Block::OrderedList { items, .. } => {
            for item in items {
                out.push_str(&plain_text(item));
                out.push('\n');
            }
        }
        Block::TaskList(tasks) => {
            for task in tasks {
                inline_text(&task.content, out);
                out.push('\n');
            }
        }
        Block::CodeBlock { text, .. } | Block::Unsupported { text, .. } => out.push_str(text),
        Block::Blockquote(c) | Block::Panel { content: c, .. } | Block::Group(c) => out.push_str(&plain_text(c)),
        Block::Expand { title, content } => {
            out.push_str(title);
            out.push('\n');
            out.push_str(&plain_text(content));
        }
        Block::Table(rows) => {
            for row in rows {
                let cells: Vec<String> = row.iter().map(|c| plain_text(&c.content)).collect();
                out.push_str(&cells.join("\t"));
                out.push('\n');
            }
        }
        Block::Media { alt } => out.push_str(alt.as_deref().unwrap_or("[attachment]")),
        Block::Card { url } => out.push_str(url),
        Block::Rule => out.push_str("---"),
    }
}
