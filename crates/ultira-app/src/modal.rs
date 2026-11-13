//! Dialogs, sheets and the launcher hold the keyboard while they're open: focus starts inside
//! (in the first field, else on the panel), Tab and Shift-Tab cycle through what's inside, Enter
//! runs the primary button (a focused button clicks itself instead) and Cmd-Enter runs it from
//! anywhere, text areas included. Esc closes (`shortcuts::dismiss`). Focus never leaves the
//! panel, so no key reaches the page behind it.

use std::rc::Rc;

use gpui_kit::component::FocusTrapElement;
use gpui_kit::component::input::{Enter, IndentInline, OutdentInline};
use gpui_kit::*;
use crate::theme::px;

use crate::hub::Hub;
use crate::shortcuts::ConfirmDialog;
use crate::theme;

/// Key context of a dialog's panel: Enter and Cmd-Enter run its primary button there.
pub(crate) const DIALOG: &str = "UltiraDialog";
/// Key context of a button that takes focus in a dialog: Enter clicks it, not the primary one.
pub(crate) const CONTROL: &str = "DialogControl";

/// Where an open overlay keeps focus: its panel, and the field it opens in (else the panel).
#[derive(Clone)]
pub(crate) struct ModalFocus {
    pub(crate) panel: FocusHandle,
    first: Option<FocusHandle>,
}

impl ModalFocus {
    pub(crate) fn new(cx: &mut App) -> Self {
        Self { panel: cx.focus_handle(), first: None }
    }

    /// Opens with focus in `field` (a text field), so typing goes there right away.
    pub(crate) fn first(mut self, field: FocusHandle) -> Self {
        self.first = Some(field);
        self
    }

    /// An overlay without a field: its panel takes focus.
    fn of(panel: &FocusHandle) -> Self {
        Self { panel: panel.clone(), first: None }
    }
}

/// What dialogs are made of: their panel, and the buttons Tab reaches.
pub(crate) trait ModalElement: Sized {
    /// The panel of an overlay without a primary button, tracking `focus`: Tab stays inside, and
    /// clicking it keeps focus where it is.
    fn trap(self, id: impl Into<ElementId>, focus: &FocusHandle) -> impl IntoElement;

    /// A dialog's panel: [`ModalElement::trap`], and Enter / Cmd-Enter run `primary`; Tab moves
    /// on from a text area instead of indenting.
    fn dialog(self, id: impl Into<ElementId>, focus: &FocusHandle, primary: impl Fn(&mut Hub, &mut Window, &mut Context<Hub>) + 'static, cx: &mut Context<Hub>) -> impl IntoElement;

    /// A button in a dialog that Tab reaches: Enter or Space click it, a ring shows it has focus,
    /// and a mouse click leaves focus where it was (Enter still runs the primary button).
    fn control(self) -> Self;
}

impl ModalElement for Stateful<Div> {
    fn trap(self, id: impl Into<ElementId>, focus: &FocusHandle) -> impl IntoElement {
        self.on_any_mouse_down(|_, window, _| window.prevent_default()).focus_trap(id, focus)
    }

    fn dialog(self, id: impl Into<ElementId>, focus: &FocusHandle, primary: impl Fn(&mut Hub, &mut Window, &mut Context<Hub>) + 'static, cx: &mut Context<Hub>) -> impl IntoElement {
        let primary = Rc::new(primary);
        let run = primary.clone();
        let (next, prev) = (focus.clone(), focus.clone());
        self.key_context(DIALOG)
            .on_action(cx.listener(move |this, _: &ConfirmDialog, window, cx| run(this, window, cx)))
            // A text area keeps Cmd-Enter (a new line) and Tab (indenting) to itself.
            .capture_action(cx.listener(move |this, enter: &Enter, window, cx| {
                if enter.secondary {
                    cx.stop_propagation();
                    primary(this, window, cx);
                }
            }))
            .capture_action(move |_: &IndentInline, window, cx| {
                cx.stop_propagation();
                cycle(&next, Window::focus_next, window, cx);
            })
            .capture_action(move |_: &OutdentInline, window, cx| {
                cx.stop_propagation();
                cycle(&prev, Window::focus_prev, window, cx);
            })
            .trap(id, focus)
    }

    fn control(self) -> Self {
        // Drawn inside the edge (a shadow outside fills transparent buttons): an accent band,
        // and a dark line within it that still shows on an accent-filled button.
        let ring = [(theme::APP, 3.), (theme::accent(), 2.)].map(|(hex, width)| BoxShadow::new(px(0.), px(0.), theme::c(hex)).spread_radius(px(width)).inset());
        self.tab_index(0)
            .key_context(CONTROL)
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .focus_visible(move |style| style.shadow(ring.to_vec()))
    }
}

/// Moves focus to the next (or previous) stop inside `panel`, around to its first (or last).
fn cycle(panel: &FocusHandle, step: fn(&mut Window, &mut App), window: &mut Window, cx: &mut App) {
    let mut passed = Vec::new();
    loop {
        step(window, cx);
        let now = window.focused(cx);
        if panel.contains_focused(window, cx) || passed.contains(&now) {
            return;
        }
        passed.push(now);
    }
}

impl Hub {
    /// The topmost open overlay (as `shell` stacks them: the launcher over everything).
    fn top_modal(&self) -> Option<ModalFocus> {
        if let Some(palette) = &self.palette {
            return Some(palette.modal.clone());
        }
        if self.shortcuts_open {
            return Some(ModalFocus::of(&self.shortcuts_focus));
        }
        if self.confirm.is_some() {
            return Some(ModalFocus::of(&self.confirm_focus));
        }
        if let Some(sheet) = &self.wrap_ups.sheet {
            return Some(ModalFocus::of(&sheet.focus));
        }
        if let Some(ask) = &self.bulk.ask {
            return Some(ModalFocus::of(&ask.focus));
        }
        let dialogs = [self.branch_dialog.as_ref().map(|d| &d.modal), self.agent_dialog.as_ref().map(|d| &d.modal), self.pr_dialog.as_ref().map(|d| &d.modal)];
        dialogs.into_iter().flatten().next().cloned()
    }

    /// A dialog, a sheet, the cheat sheet or the launcher is open: it has the keyboard. Unlike
    /// `modal_open`, current before the next frame.
    pub(crate) fn overlay_open(&self) -> bool {
        self.top_modal().is_some()
    }

    /// On every render: keeps the keyboard in the topmost overlay, whose first field takes focus
    /// when it opens and back when focus left it (to a field behind it, or one that went away),
    /// and says whether one is open.
    /// When the last one closes, the page gets focus back, unless closing it put focus somewhere
    /// on purpose (the launcher).
    pub(crate) fn hold_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(top) = self.top_modal() else {
            if let Some(panel) = self.held.take()
                && (panel.contains_focused(window, cx) || window.focused(cx).is_none())
            {
                window.focus(&self.focus, cx);
            }
            return false;
        };
        if self.held.as_ref() != Some(&top.panel) || !top.panel.contains_focused(window, cx) {
            window.focus(top.first.as_ref().unwrap_or(&top.panel), cx);
            self.held = Some(top.panel);
        }
        true
    }
}
