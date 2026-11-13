//! Toasts: what an action did (PR opened, worktree removed, comment added), in full text at the
//! bottom left, with a link to the result. They fade after a few seconds; the footer under them
//! only says what is running.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;

use crate::hub::Hub;
use crate::theme::{self, BORDER, CARD, GREEN, RED, TEXT, TEXT_FAINT, TEXT_MUTED, c};

/// Long enough to read a sentence; a toast with a link or a failure stays longer, there is
/// something to do. Pointing at a toast keeps it.
const SHOWN: Duration = Duration::from_secs(5);
const SHOWN_LONGER: Duration = Duration::from_secs(9);
/// More would cover the sidebar; the oldest make way.
const MAX: usize = 4;
/// Over the rail and sidebar (72 + 256 px) with a margin, never reaching the page: a toast can't
/// cover a row's buttons there. Above the sidebar's footer (65 px high): what still runs, Refresh
/// and the rail's Settings stay in sight.
const MARGIN: f32 = 12.;
const FOOTER: f32 = 65.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToastKind {
    Done,
    Failed,
    Info,
}

type Run = Rc<dyn Fn(&mut Hub, &mut Context<Hub>)>;

/// The link on a toast ("View", "Undo").
#[derive(Clone)]
pub(crate) struct ToastAction {
    label: SharedString,
    run: Run,
}

impl ToastAction {
    pub(crate) fn new(label: impl Into<SharedString>, run: impl Fn(&mut Hub, &mut Context<Hub>) + 'static) -> Self {
        Self { label: label.into(), run: Rc::new(run) }
    }

    pub(crate) fn open_url(label: impl Into<SharedString>, url: String) -> Self {
        Self::new(label, move |_, cx| crate::sandbox::open_url(cx, &url))
    }
}

pub(crate) struct Toast {
    id: u64,
    kind: ToastKind,
    /// The project or repository it is about, above the text.
    about: Option<SharedString>,
    text: SharedString,
    action: Option<ToastAction>,
    /// Dismisses the toast when its time is up; set on the first render after it was added.
    timer: Option<Task<()>>,
    hovered: bool,
}

#[derive(Default)]
pub(crate) struct Toasts {
    shown: Vec<Toast>,
    next: u64,
}

impl Hub {
    /// Tells the user what an action did. Needs no `cx`, so any result handler can call it; the
    /// next render starts its timer.
    pub(crate) fn toast(&mut self, kind: ToastKind, text: impl Into<SharedString>, action: Option<ToastAction>) {
        self.push_toast(None, kind, text.into(), action);
    }

    /// A toast about one project or repository, named above the text: which one isn't clear from
    /// the page, which may show another (or none).
    pub(crate) fn toast_about(&mut self, about: impl Into<SharedString>, kind: ToastKind, text: impl Into<SharedString>, action: Option<ToastAction>) {
        self.push_toast(Some(about.into()), kind, text.into(), action);
    }

    /// A toast about `about` that takes the place of the last one about it, so a key pressed
    /// again and again (zoom) shows one toast, not a stack.
    pub(crate) fn toast_replacing(&mut self, about: impl Into<SharedString>, kind: ToastKind, text: impl Into<SharedString>) {
        let about = about.into();
        self.toasts.shown.retain(|t| t.about.as_ref() != Some(&about));
        self.push_toast(Some(about), kind, text.into(), None);
    }

    fn push_toast(&mut self, about: Option<SharedString>, kind: ToastKind, text: SharedString, action: Option<ToastAction>) {
        let toasts = &mut self.toasts;
        toasts.next += 1;
        toasts.shown.push(Toast { id: toasts.next, kind, about, text, action, timer: None, hovered: false });
        if toasts.shown.len() > MAX {
            toasts.shown.remove(0);
        }
    }

    fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        self.toasts.shown.retain(|t| t.id != id);
        cx.notify();
    }

    /// A toast's time is up: it goes, unless the pointer is on it (then it gets another round).
    fn expire_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        match self.toasts.shown.iter_mut().find(|t| t.id == id) {
            Some(toast) if toast.hovered => toast.timer = None,
            _ => self.toasts.shown.retain(|t| t.id != id),
        }
        cx.notify();
    }

    /// Called on every render: starts the timers of new toasts.
    pub(crate) fn time_toasts(&mut self, cx: &mut Context<Self>) {
        for toast in self.toasts.shown.iter_mut().filter(|t| t.timer.is_none()) {
            let longer = toast.kind == ToastKind::Failed || toast.action.is_some();
            let (id, shown) = (toast.id, if longer { SHOWN_LONGER } else { SHOWN });
            toast.timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(shown).await;
                this.update(cx, |this, cx| this.expire_toast(id, cx)).ok();
            }));
        }
    }

    pub(crate) fn render_toasts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.toasts.shown.is_empty() {
            return None;
        }
        Some(
            v_flex()
                .absolute()
                .left(px(MARGIN))
                .bottom(px(FOOTER + MARGIN))
                .gap_2()
                .children(self.toasts.shown.iter().map(|toast| {
                    let id = toast.id;
                    let (icon, hex) = match toast.kind {
                        ToastKind::Done => (IconName::CircleCheck, GREEN),
                        ToastKind::Failed => (IconName::CircleX, RED),
                        ToastKind::Info => (IconName::Info, TEXT_MUTED),
                    };
                    h_flex()
                        .id(("toast", id))
                        // The sidebar stops growing at a high zoom (`theme::sidebar_width`).
                        .w(px(72. - 2. * MARGIN) + theme::sidebar_width())
                        .px_3()
                        .py_2p5()
                        .gap_3()
                        .items_start()
                        .rounded(px(10.))
                        .bg(c(CARD))
                        .border_1()
                        .border_color(if toast.kind == ToastKind::Failed { theme::tint(RED, 0.5) } else { c(BORDER) })
                        .shadow_lg()
                        .text_size(px(14.))
                        // Clicks and hover stay on the toast, never the row under it.
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_hover(cx.listener(move |this, hovered: &bool, _, _| {
                            if let Some(toast) = this.toasts.shown.iter_mut().find(|t| t.id == id) {
                                toast.hovered = *hovered;
                            }
                        }))
                        .child(Icon::new(icon).small().mt(px(2.)).text_color(c(hex)))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .when_some(toast.about.clone(), |el, about| el.child(div().text_size(px(13.)).font_semibold().text_color(c(TEXT)).truncate().child(about)))
                                .child(div().text_color(c(TEXT)).child(toast.text.clone()))
                                // Under the text: the toast is narrow, the text gets the width.
                                .when_some(toast.action.clone(), |el, action| {
                                    el.child(
                                        div()
                                            .id(("toast-action", id))
                                            .pt_0p5()
                                            .font_semibold()
                                            .text_color(c(theme::accent()))
                                            .cursor_pointer()
                                            .hover(|el| el.underline())
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                (action.run)(this, cx);
                                                this.dismiss_toast(id, cx);
                                            }))
                                            .child(action.label.clone()),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .id(("toast-close", id))
                                .flex_shrink_0()
                                .mt(px(2.))
                                .text_color(c(TEXT_FAINT))
                                .cursor_pointer()
                                .hover(|el| el.text_color(c(TEXT)))
                                .on_click(cx.listener(move |this, _, _, cx| this.dismiss_toast(id, cx)))
                                .child(Icon::new(IconName::X).xsmall()),
                        )
                }))
                .into_any_element(),
        )
    }
}
