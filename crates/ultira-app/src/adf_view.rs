//! Renders an ADF document with native GPUI elements, styled after Jira's own issue view.

use std::ops::Range;

use gpui_kit::component::{ActiveTheme, Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_adf::{Block, Inline, PanelKind, StatusColor};

/// Each rendered document needs a distinct `id` so interactive text inside it gets unique element ids.
pub fn render(id: &str, blocks: &[Block], cx: &App) -> Div {
    let mut counter = 0;
    v_flex().w_full().min_w_0().gap_2().text_sm().children(blocks.iter().map(|b| block(id, b, &mut counter, cx)))
}

fn block(id: &str, block: &Block, n: &mut usize, cx: &App) -> AnyElement {
    let theme = cx.theme();
    match block {
        Block::Paragraph(content) => paragraph(id, content, n, cx).into_any_element(),
        Block::Heading { level, content } => {
            let el = div().font_semibold().mt_1().child(paragraph(id, content, n, cx));
            match level {
                1 => el.text_xl(),
                2 => el.text_lg(),
                3 => el.text_base(),
                _ => el.text_sm(),
            }
            .into_any_element()
        }
        Block::BulletList(items) => list(id, items, n, cx, |_| "•".to_string()),
        Block::OrderedList { start, items } => list(id, items, n, cx, |i| format!("{}.", *start as usize + i)),
        Block::TaskList(tasks) => v_flex()
            .gap_1()
            .children(tasks.iter().map(|task| {
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(
                        div()
                            .mt(px(3.))
                            .size(px(14.))
                            .flex_shrink_0()
                            .rounded_sm()
                            .border_1()
                            .border_color(if task.done { theme.primary } else { theme.border })
                            .when(task.done, |el| {
                                el.bg(theme.primary).child(
                                    Icon::new(gpui_kit::assets::IconName::Check)
                                        .xsmall()
                                        .text_color(theme.primary_foreground),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(task.done, |el| el.text_color(theme.muted_foreground).line_through())
                            .child(paragraph(id, &task.content, n, cx)),
                    )
            }))
            .into_any_element(),
        Block::CodeBlock { language, text } => v_flex()
            .rounded_md()
            .bg(theme.muted)
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            .when_some(language.clone(), |el, lang| {
                el.child(div().px_3().pt_2().text_xs().text_color(theme.muted_foreground).child(lang))
            })
            .child(
                div()
                    .px_3()
                    .py_2()
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .whitespace_normal()
                    .children(text.lines().map(|line| div().child(if line.is_empty() { " ".to_string() } else { line.to_string() }))),
            )
            .into_any_element(),
        Block::Blockquote(content) => div()
            .pl_3()
            .border_l_2()
            .border_color(theme.border)
            .text_color(theme.muted_foreground)
            .min_w_0()
            .child(render_nested(id, content, n, cx))
            .into_any_element(),
        Block::Panel { kind, content } => {
            let (color, icon) = panel_style(*kind, cx);
            h_flex()
                .items_start()
                .gap_3()
                .p_3()
                .rounded_md()
                .bg(color.opacity(0.12))
                .child(Icon::new(icon).small().text_color(color).mt(px(2.)))
                .child(div().flex_1().min_w_0().child(render_nested(id, content, n, cx)))
                .into_any_element()
        }
        Block::Expand { title, content } => v_flex()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_1()
                    .text_xs()
                    .font_medium()
                    .child(Icon::new(gpui_kit::assets::IconName::ChevronDown).xsmall())
                    .child(if title.is_empty() { "Details".to_string() } else { title.clone() }),
            )
            .child(div().pl_4().min_w_0().child(render_nested(id, content, n, cx)))
            .into_any_element(),
        Block::Table(rows) => v_flex()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            .children(rows.iter().enumerate().map(|(r, row)| {
                h_flex().when(r > 0, |el| el.border_t_1().border_color(theme.border)).children(row.iter().enumerate().map(
                    |(c, cell)| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .px_2()
                            .py_1()
                            .when(c > 0, |el| el.border_l_1().border_color(theme.border))
                            .when(cell.header, |el| el.bg(theme.muted).font_semibold())
                            .child(render_nested(id, &cell.content, n, cx))
                    },
                ))
            }))
            .into_any_element(),
        Block::Media { alt } => h_flex()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(Icon::new(gpui_kit::assets::IconName::Paperclip).small())
            .child(alt.clone().unwrap_or_else(|| "Attachment".into()))
            .into_any_element(),
        Block::Card { url } => paragraph(id, &[Inline::Link { url: url.clone() }], n, cx).into_any_element(),
        Block::Rule => div().h(px(1.)).my_1().bg(theme.border).into_any_element(),
        Block::Group(content) => render_nested(id, content, n, cx).into_any_element(),
        Block::Unsupported { text, .. } => div().text_color(theme.muted_foreground).child(text.clone()).into_any_element(),
    }
}

fn render_nested(id: &str, blocks: &[Block], n: &mut usize, cx: &App) -> Div {
    v_flex().w_full().min_w_0().gap_1().children(blocks.iter().map(|b| block(id, b, n, cx)))
}

fn list(id: &str, items: &[Vec<Block>], n: &mut usize, cx: &App, marker: impl Fn(usize) -> String) -> AnyElement {
    v_flex()
        .gap_1()
        .children(items.iter().enumerate().map(|(i, item)| {
            h_flex()
                .items_start()
                .gap_2()
                .child(div().min_w(px(16.)).text_color(cx.theme().muted_foreground).child(marker(i)))
                .child(div().flex_1().min_w_0().child(render_nested(id, item, n, cx)))
        }))
        .into_any_element()
}

fn panel_style(kind: PanelKind, cx: &App) -> (Hsla, gpui_kit::assets::IconName) {
    use gpui_kit::assets::IconName;
    let theme = cx.theme();
    match kind {
        PanelKind::Info => (theme.info, IconName::Info),
        PanelKind::Note => (rgb(0x8270db).into(), IconName::NotebookPen),
        PanelKind::Success => (theme.success, IconName::CircleCheck),
        PanelKind::Warning => (theme.warning, IconName::TriangleAlert),
        PanelKind::Error => (theme.danger, IconName::CircleX),
        PanelKind::Custom => (theme.muted_foreground, IconName::Info),
    }
}

pub fn status_color(color: StatusColor, cx: &App) -> Hsla {
    match color {
        StatusColor::Neutral => cx.theme().muted_foreground,
        StatusColor::Purple => rgb(0x8270db).into(),
        StatusColor::Blue => rgb(0x1d7afc).into(),
        StatusColor::Red => rgb(0xe2483d).into(),
        StatusColor::Yellow => rgb(0xcf9f02).into(),
        StatusColor::Green => rgb(0x22a06b).into(),
    }
}

/// One wrapped run of inline content. Marks become highlight ranges; links are clickable.
fn paragraph(id: &str, inlines: &[Inline], n: &mut usize, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let mut text = String::new();
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut links: Vec<(Range<usize>, String)> = Vec::new();

    let mut push = |text: &mut String, s: &str, style: HighlightStyle, link: Option<String>| {
        let start = text.len();
        text.push_str(s);
        let range = start..text.len();
        if style != HighlightStyle::default() {
            highlights.push((range.clone(), style));
        }
        if let Some(url) = link {
            links.push((range, url));
        }
    };

    for inline in inlines {
        match inline {
            Inline::Text { text: t, marks } => {
                let mut style = HighlightStyle::default();
                if marks.strong {
                    style.font_weight = Some(FontWeight::BOLD);
                }
                if marks.em {
                    style.font_style = Some(FontStyle::Italic);
                }
                if marks.strike {
                    style.strikethrough = Some(StrikethroughStyle { thickness: px(1.), color: None });
                }
                if marks.underline || marks.link.is_some() {
                    style.underline = Some(UnderlineStyle { thickness: px(1.), color: None, wavy: false });
                }
                if marks.code {
                    style.background_color = Some(theme.muted);
                    style.color = Some(theme.danger);
                }
                if marks.link.is_some() {
                    style.color = Some(theme.link);
                } else if let Some(hex) = marks.color.as_deref().and_then(parse_hex) {
                    style.color = Some(hex);
                }
                push(&mut text, t, style, marks.link.clone());
            }
            Inline::Mention { name } => push(
                &mut text,
                &format!("@{name}"),
                HighlightStyle { color: Some(theme.link), background_color: Some(theme.link.opacity(0.12)), ..Default::default() },
                None,
            ),
            Inline::Emoji { text: e } => push(&mut text, e, HighlightStyle::default(), None),
            Inline::Status { text: s, color } => {
                let c = status_color(*color, cx);
                push(
                    &mut text,
                    &format!(" {} ", s.to_uppercase()),
                    HighlightStyle {
                        color: Some(c),
                        background_color: Some(c.opacity(0.16)),
                        font_weight: Some(FontWeight::BOLD),
                        ..Default::default()
                    },
                    None,
                )
            }
            Inline::Date { millis } => {
                let date = chrono::DateTime::from_timestamp_millis(*millis)
                    .map(|d| d.format("%d %b %Y").to_string())
                    .unwrap_or_default();
                push(
                    &mut text,
                    &date,
                    HighlightStyle { background_color: Some(theme.muted), ..Default::default() },
                    None,
                )
            }
            Inline::Link { url } => push(
                &mut text,
                url,
                HighlightStyle {
                    color: Some(theme.link),
                    underline: Some(UnderlineStyle { thickness: px(1.), color: None, wavy: false }),
                    ..Default::default()
                },
                Some(url.clone()),
            ),
            Inline::HardBreak => text.push('\n'),
        }
    }

    if text.is_empty() {
        return div().h(px(4.)).into_any_element();
    }
    let styled = StyledText::new(text).with_highlights(highlights);
    if links.is_empty() {
        return div().child(styled).into_any_element();
    }
    *n += 1;
    let (ranges, urls): (Vec<_>, Vec<_>) = links.into_iter().unzip();
    InteractiveText::new(SharedString::from(format!("{id}-{n}")), styled)
        .on_click(ranges, move |ix, _, cx| crate::sandbox::open_url(cx, &urls[ix]))
        .into_any_element()
}

fn parse_hex(hex: &str) -> Option<Hsla> {
    let value = u32::from_str_radix(hex.strip_prefix('#')?, 16).ok()?;
    Some(rgb(value).into())
}
