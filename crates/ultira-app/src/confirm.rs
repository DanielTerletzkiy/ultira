//! The question before something that can't be taken back (a merge, deleting branches): a
//! modal that keeps the page under it out of reach, says exactly what will happen, confirms
//! with Enter and cancels with Esc. Asking about the same thing again keeps the one question.

use gpui_kit::assets::IconName;
use gpui_kit::component::{StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::hub::Hub;
use crate::shortcuts::ConfirmDialog;
use crate::theme::{self, AMBER, BORDER, CARD, SIDEBAR, TEXT, TEXT_MUTED, c};
use crate::ui::{self, TooltipText};

/// Key context of an open question: Enter confirms there.
pub(crate) const CONTEXT: &str = "Confirm";

pub(crate) type Run = Box<dyn FnOnce(&mut Hub, &mut Context<Hub>)>;

pub(crate) struct Confirm {
    /// What it asks about (`merge <PR url>`).
    pub(crate) about: String,
    icon: IconName,
    hex: u32,
    title: SharedString,
    subtitle: SharedString,
    /// What the answer depends on, as (label, value): source, target, strategy.
    facts: Vec<(SharedString, SharedString)>,
    /// Everything it acts on, one per line.
    items: Vec<SharedString>,
    /// What each answer does.
    note: Option<SharedString>,
    warning: Option<SharedString>,
    button: SharedString,
    /// `None` while something it names is still being looked up: nothing to confirm yet.
    run: Option<Run>,
    /// Why `run` won't come after all (the lookup failed).
    blocked: Option<SharedString>,
    /// The other way to go ("Merge without them"), next to Cancel.
    alternative: Option<(SharedString, Run)>,
    /// It took focus, so Enter reaches it.
    focused: bool,
}

impl Confirm {
    pub(crate) fn new(about: String, icon: IconName, hex: u32, title: impl Into<SharedString>, subtitle: impl Into<SharedString>, button: impl Into<SharedString>) -> Self {
        Self {
            about,
            icon,
            hex,
            title: title.into(),
            subtitle: subtitle.into(),
            facts: Vec::new(),
            items: Vec::new(),
            note: None,
            warning: None,
            button: button.into(),
            run: None,
            blocked: None,
            alternative: None,
            focused: false,
        }
    }

    pub(crate) fn fact(mut self, label: impl Into<SharedString>, value: impl Into<SharedString>) -> Self {
        self.facts.push((label.into(), value.into()));
        self
    }

    /// Replaces the value of the fact called `label`, once it's known.
    pub(crate) fn set_fact(&mut self, label: &str, value: impl Into<SharedString>) {
        if let Some(fact) = self.facts.iter_mut().find(|(l, _)| l.as_ref() == label) {
            fact.1 = value.into();
        }
    }

    pub(crate) fn items(mut self, items: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        self.items = items.into_iter().map(Into::into).collect();
        self
    }

    pub(crate) fn note(mut self, text: impl Into<SharedString>) -> Self {
        self.note = Some(text.into());
        self
    }

    pub(crate) fn warning(mut self, text: impl Into<SharedString>) -> Self {
        self.warning = Some(text.into());
        self
    }

    pub(crate) fn run(mut self, run: impl FnOnce(&mut Hub, &mut Context<Hub>) + 'static) -> Self {
        self.set_run(run);
        self
    }

    pub(crate) fn set_run(&mut self, run: impl FnOnce(&mut Hub, &mut Context<Hub>) + 'static) {
        self.run = Some(Box::new(run));
    }

    /// There will be nothing to confirm: the button says why instead of "Still looking it up".
    pub(crate) fn block(&mut self, why: impl Into<SharedString>) {
        self.blocked = Some(why.into());
    }

    pub(crate) fn alternative(mut self, label: impl Into<SharedString>, run: impl FnOnce(&mut Hub, &mut Context<Hub>) + 'static) -> Self {
        self.set_alternative(label, run);
        self
    }

    pub(crate) fn set_alternative(&mut self, label: impl Into<SharedString>, run: impl FnOnce(&mut Hub, &mut Context<Hub>) + 'static) {
        self.alternative = Some((label.into(), Box::new(run)));
    }
}

impl Hub {
    /// Asks `confirm`, unless the same question is open already.
    pub(crate) fn ask(&mut self, confirm: Confirm, cx: &mut Context<Self>) {
        if self.confirm.as_ref().is_none_or(|open| open.about != confirm.about) {
            self.confirm = Some(confirm);
        }
        cx.notify();
    }

    /// The open question about `about`, to fill in what was looked up meanwhile.
    pub(crate) fn asking(&mut self, about: &str) -> Option<&mut Confirm> {
        self.confirm.as_mut().filter(|open| open.about == about)
    }

    /// Enter or the confirm button: runs the action, once it's known.
    fn confirm_now(&mut self, cx: &mut Context<Self>) {
        if let Some(run) = self.confirm.as_mut().and_then(|open| open.run.take()) {
            self.confirm = None;
            run(self, cx);
        }
        cx.notify();
    }

    fn confirm_alternative(&mut self, cx: &mut Context<Self>) {
        if let Some((_, run)) = self.confirm.take().and_then(|open| open.alternative) {
            run(self, cx);
        }
        cx.notify();
    }

    fn cancel_confirm(&mut self, cx: &mut Context<Self>) {
        self.confirm = None;
        cx.notify();
    }

    /// A question that just opened takes focus, so Enter and Esc reach it whatever had focus.
    pub(crate) fn focus_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.confirm.as_mut().filter(|open| !open.focused) {
            open.focused = true;
            window.focus(&self.confirm_focus, cx);
        }
    }

    pub(crate) fn render_confirm(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.confirm.as_ref()?;
        let ready = open.run.is_some();
        let on_accent = theme::on_accent();
        let confirm = ui::accent_button("confirm-yes", None, open.button.clone())
            .child(ui::kbd("⏎").text_color(c(on_accent)).border_color(theme::tint(on_accent, 0.4)))
            .when(!ready, |el| el.opacity(0.5).cursor_default())
            .tooltip_key(if ready { "Confirm".into() } else { open.blocked.clone().unwrap_or_else(|| "Still looking it up".into()) }, "⏎")
            .on_click(cx.listener(|this, _, _, cx| this.confirm_now(cx)));
        Some(
            div()
                .id("confirm-backdrop")
                .absolute()
                .inset_0()
                // Nothing under the question gets hover, tooltips or clicks.
                .occlude()
                .bg(gpui_kit::black().opacity(0.7))
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(|this, _, _, cx| this.cancel_confirm(cx)))
                .child(
                    v_flex()
                        .id("confirm")
                        .key_context(CONTEXT)
                        .track_focus(&self.confirm_focus)
                        .on_action(cx.listener(|this, _: &ConfirmDialog, _, cx| this.confirm_now(cx)))
                        .w(px(520.))
                        .rounded(px(14.))
                        .overflow_hidden()
                        .bg(c(CARD))
                        .border_1()
                        .border_color(c(BORDER))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            v_flex()
                                .p_4()
                                .gap_3()
                                .child(
                                    h_flex()
                                        .gap_3()
                                        .child(ui::icon_tile(open.icon, open.hex, 40.))
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .child(ui::truncated(open.title.clone()).text_size(px(18.)).font_bold())
                                                .child(ui::muted(open.subtitle.clone())),
                                        ),
                                )
                                .when(!open.facts.is_empty(), |el| {
                                    el.child(v_flex().gap_1().children(open.facts.iter().map(|(label, value)| {
                                        h_flex()
                                            .gap_3()
                                            .text_size(px(14.))
                                            .child(div().w(px(80.)).flex_shrink_0().text_color(c(TEXT_MUTED)).child(label.clone()))
                                            .child(div().min_w_0().text_color(c(TEXT)).child(value.clone()))
                                    })))
                                })
                                .when(!open.items.is_empty(), |el| {
                                    el.child(
                                        v_flex()
                                            .id("confirm-items")
                                            .max_h(px(220.))
                                            .overflow_y_scroll()
                                            .py_1()
                                            .rounded(px(8.))
                                            .bg(c(SIDEBAR))
                                            .children(open.items.iter().map(|item| div().px_3().py_0p5().text_size(px(14.)).child(item.clone()))),
                                    )
                                })
                                .when_some(open.note.clone(), |el, text| el.child(ui::muted(text)))
                                .when_some(open.warning.clone(), |el, text| {
                                    el.child(
                                        h_flex()
                                            .gap_2()
                                            .items_start()
                                            .text_size(px(14.))
                                            .text_color(c(AMBER))
                                            .child(gpui_kit::component::Icon::new(IconName::TriangleAlert).mt(px(2.)).flex_shrink_0())
                                            // Wraps: it names a branch, which can be long.
                                            .child(div().flex_1().min_w_0().child(text)),
                                    )
                                }),
                        )
                        .child(
                            h_flex()
                                .p_4()
                                .gap_3()
                                .bg(c(SIDEBAR))
                                .border_t_1()
                                .border_color(c(BORDER))
                                .child(
                                    ui::outline_button("confirm-cancel", None, "Cancel")
                                        .child(ui::kbd("Esc"))
                                        .on_click(cx.listener(|this, _, _, cx| this.cancel_confirm(cx))),
                                )
                                .child(div().flex_1())
                                .when_some(open.alternative.as_ref(), |el, (label, _)| {
                                    el.child(ui::outline_button("confirm-alternative", None, label.clone()).on_click(cx.listener(|this, _, _, cx| this.confirm_alternative(cx))))
                                })
                                .child(confirm),
                        ),
                )
                .into_any_element(),
        )
    }
}
