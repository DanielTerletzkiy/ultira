use ultira_adf::*;

fn fixture() -> Vec<Block> {
    let json: serde_json::Value = serde_json::from_str(include_str!("fixtures/description.json")).unwrap();
    parse(&json)
}

#[test]
fn parses_every_block_kind() {
    let doc = fixture();
    let kinds: Vec<&str> = doc
        .iter()
        .map(|b| match b {
            Block::Heading { .. } => "heading",
            Block::Paragraph(_) => "paragraph",
            Block::Panel { kind: PanelKind::Warning, .. } => "warning-panel",
            Block::OrderedList { .. } => "ordered",
            Block::CodeBlock { language: Some(l), .. } if l == "bash" => "code",
            Block::TaskList(_) => "tasks",
            Block::Table(_) => "table",
            Block::Expand { .. } => "expand",
            Block::Rule => "rule",
            Block::Blockquote(_) => "quote",
            Block::Media { alt: Some(a) } if a == "registry-error.png" => "media",
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(
        kinds,
        ["heading", "paragraph", "warning-panel", "heading", "ordered", "code", "tasks", "table", "expand", "rule", "quote", "media"]
    );
}

#[test]
fn keeps_inline_marks_and_nodes() {
    let doc = fixture();
    let Block::Paragraph(inlines) = &doc[1] else { panic!() };
    assert!(inlines.contains(&Inline::Text { text: "VUFRAOIT".into(), marks: Marks { code: true, ..Default::default() } }));
    assert!(inlines.iter().any(|i| matches!(i, Inline::Text { marks: Marks { link: Some(l), .. }, .. } if l.ends_with("/runbook"))));
    assert!(inlines.contains(&Inline::Mention { name: "Daniel Terletzkiy".into() }));
    assert!(inlines.contains(&Inline::Status { text: "BLOCKED".into(), color: StatusColor::Red }));
}

#[test]
fn nested_lists_tasks_and_tables() {
    let doc = fixture();
    let Block::OrderedList { start: 1, items } = &doc[4] else { panic!() };
    assert!(matches!(&items[1][1], Block::BulletList(nested) if nested.len() == 2));
    let Block::TaskList(tasks) = &doc[6] else { panic!() };
    assert_eq!(tasks.iter().map(|t| t.done).collect::<Vec<_>>(), [true, false]);
    let Block::Table(rows) = &doc[7] else { panic!() };
    assert!(rows[0].iter().all(|c| c.header));
    assert_eq!(rows.len(), 3);
}

#[test]
fn unknown_nodes_keep_their_text() {
    let json = serde_json::json!({"type": "doc", "content": [
        {"type": "fancyFutureNode", "content": [{"type": "text", "text": "still here"}]}
    ]});
    assert_eq!(parse(&json), vec![Block::Unsupported { kind: "fancyFutureNode".into(), text: "still here".into() }]);
}

#[test]
fn plain_text_and_round_trip() {
    let text = plain_text(&fixture());
    assert!(text.starts_with("Context\nThe registry rejects hosts from VUFRAOIT"));
    assert!(text.contains("@Daniel Terletzkiy"));
    let doc = doc_from_text("first line\nsecond\n\nnew para");
    assert_eq!(plain_text(&parse(&doc)), "first line\nsecond\nnew para");
}

#[test]
fn mentions_become_mention_nodes() {
    let text = "@Maria Lopez can you check?\n\nthanks @Priya";
    let mentions = [
        MentionSpan { range: 0..12, account_id: "maria-id".into() },
        MentionSpan { range: 36..42, account_id: "priya-id".into() },
    ];
    let doc = doc_with_mentions(text, &mentions);
    assert_eq!(doc["content"][0]["content"][0], serde_json::json!({ "type": "mention", "attrs": { "id": "maria-id", "text": "@Maria Lopez", "accessLevel": "" } }));
    assert_eq!(doc["content"][0]["content"][1]["text"], " can you check?");
    assert_eq!(doc["content"][1]["content"][1]["attrs"]["id"], "priya-id");
    assert_eq!(plain_text(&parse(&doc)), "@Maria Lopez can you check?\nthanks @Priya");
    assert_eq!(parse(&doc)[0], Block::Paragraph(vec![
        Inline::Mention { name: "Maria Lopez".into() },
        Inline::Text { text: " can you check?".into(), marks: Marks::default() },
    ]));
}

#[test]
fn a_mention_that_does_not_fit_stays_text() {
    let doc = doc_with_mentions("hi @Sam", &[MentionSpan { range: 3..20, account_id: "x".into() }]);
    assert_eq!(doc["content"][0]["content"], serde_json::json!([{ "type": "text", "text": "hi @Sam" }]));
}
