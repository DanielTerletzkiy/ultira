//! Tooltips that never linger or go stale. One shows at a time, once the pointer has rested on
//! its trigger, and it goes away on a click (until the pointer leaves that trigger), on a scroll
//! or key press (until the pointer moves), when a dialog or menu covers the trigger, when the
//! trigger moves out from under the pointer or isn't drawn any more, and when its text changes.
//!
//! GPUI's own tooltips keep a pending one through a click (it then opens over the dialog the
//! click opened), keep showing the text they were built with, and judge hover by where the
//! trigger was when they opened.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::h_flex;
use gpui_kit::*;
use crate::theme::px;

/// How long the pointer rests on a trigger before its tooltip shows (GPUI's default).
const DELAY: Duration = Duration::from_millis(500);

/// What a trigger's tooltip says: text, and the key that does the same.
#[derive(Clone, PartialEq)]
pub(crate) struct Tip {
    text: SharedString,
    keys: Option<&'static str>,
}

impl Tip {
    pub(crate) fn new(text: impl Into<SharedString>) -> Self {
        Self { text: text.into(), keys: None }
    }

    pub(crate) fn keys(mut self, keys: &'static str) -> Self {
        self.keys = Some(keys);
        self
    }

    fn view(&self, window: &mut Window, cx: &mut App) -> AnyView {
        let tip = self.clone();
        gpui_kit::component::tooltip::Tooltip::element(move |_, _| match tip.keys {
            Some(keys) => h_flex().gap_2().child(tip.text.clone()).child(crate::ui::kbd(keys)).into_any_element(),
            // Tooltips are laid out without a width limit, so long text never wraps on its own.
            None => div().max_w(px(360.)).child(tip.text.clone()).into_any_element(),
        })
        .build(window, cx)
    }
}

/// A trigger under the pointer, as last drawn.
struct Under {
    id: GlobalElementId,
    bounds: Bounds<Pixels>,
    tip: Option<Tip>,
    /// The frame it was drawn in: one that isn't drawn any more is gone, though it never said so.
    frame: u64,
}

/// Where a trigger was last drawn, for its hover listener.
type Drawn = Option<(GlobalElementId, Bounds<Pixels>)>;

/// The window's tooltip state.
#[derive(Default)]
struct Tips {
    /// The triggers under the pointer: a row, and a button in it.
    under: Vec<Under>,
    /// The innermost of them with something to say: its tooltip is the one that shows.
    current: Option<GlobalElementId>,
    /// That tooltip on screen, and where the pointer was when it opened.
    shown: Option<(AnyView, Point<Pixels>)>,
    /// Waits out [`DELAY`].
    timer: Option<Task<()>>,
    /// The trigger last clicked: its tooltip stays away until the pointer leaves it.
    pressed: Option<GlobalElementId>,
    /// A scroll or key press: nothing shows until the pointer moves.
    quiet: bool,
    frame: u64,
}

impl Global for Tips {}

impl Tips {
    fn update<R>(cx: &mut App, f: impl FnOnce(&mut Tips, &mut App) -> R) -> R {
        if !cx.has_global::<Tips>() {
            cx.set_global(Tips::default());
        }
        cx.update_global(f)
    }

    /// Closes the tooltip and stops one from opening; true if one was on screen.
    fn close(&mut self) -> bool {
        self.timer = None;
        self.shown.take().is_some()
    }

    /// After the triggers under the pointer changed: the innermost one with something to say
    /// takes over. True if that closed a tooltip on screen.
    fn pick(&mut self, window: &mut Window, cx: &mut App) -> bool {
        let area = |under: &Under| f32::from(under.bounds.size.width) * f32::from(under.bounds.size.height);
        let innermost = self.under.iter().filter(|under| under.tip.is_some()).min_by(|a, b| area(a).total_cmp(&area(b))).map(|under| under.id.clone());
        let closed = innermost != self.current && self.close();
        self.current = innermost;
        self.arm(window, cx);
        closed
    }

    /// Starts the delay for the current trigger's tooltip, unless something keeps it away.
    fn arm(&mut self, window: &mut Window, cx: &mut App) {
        let Some(current) = &self.current else { return };
        if self.quiet || self.pressed.as_ref() == Some(current) || self.shown.is_some() || self.timer.is_some() || menu_open(window) {
            return;
        }
        self.timer = Some(window.spawn(cx, async move |cx| {
            cx.background_executor().timer(DELAY).await;
            cx.update(|window, cx| {
                Tips::update(cx, |tips, cx| {
                    tips.timer = None;
                    let tip = tips.under.iter().find(|under| Some(&under.id) == tips.current.as_ref()).and_then(|under| under.tip.clone());
                    if let Some(tip) = tip {
                        tips.shown = Some((tip.view(window, cx), window.mouse_position()));
                    }
                });
                window.refresh();
            })
            .ok();
        }));
    }
}

/// Gives `el` the tooltip `tip` returns (`None`: none for now), asked again on every frame.
/// `el` must not have an `on_hover` listener of its own.
pub(crate) fn attach(el: Stateful<Div>, tip: impl Fn() -> Option<Tip> + 'static) -> Stateful<Div> {
    let tip = Rc::new(tip);
    let drawn: Rc<RefCell<Drawn>> = Rc::default();
    let (trigger, now) = (drawn.clone(), tip.clone());
    el.child(
        canvas(
            move |bounds, window, cx| {
                let id = window.with_global_id("tooltip".into(), |id, _| id.clone());
                *drawn.borrow_mut() = Some((id.clone(), bounds));
                draw(id, bounds, now(), window, cx);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    )
    .on_hover(move |hovered, window, cx| {
        let Some((id, bounds)) = trigger.borrow().clone() else { return };
        let tip = if *hovered { tip() } else { None };
        Tips::update(cx, |tips, cx| {
            tips.under.retain(|under| under.id != id);
            if *hovered {
                tips.under.push(Under { id, bounds, tip, frame: tips.frame });
            } else if tips.pressed.as_ref() == Some(&id) {
                tips.pressed = None;
            }
            if tips.pick(window, cx) {
                window.refresh();
            }
        });
    })
}

/// A trigger's prepaint: shows its tooltip while it's still under the pointer and says the same.
fn draw(id: GlobalElementId, bounds: Bounds<Pixels>, tip: Option<Tip>, window: &mut Window, cx: &mut App) {
    Tips::update(cx, |tips, cx| {
        let frame = tips.frame;
        let Some(under) = tips.under.iter_mut().find(|under| under.id == id) else { return };
        under.bounds = bounds;
        under.frame = frame;
        if under.tip != tip {
            under.tip = tip;
            // Never the old text, and no new one popping up unasked.
            if tips.current.as_ref() == Some(&id) {
                tips.close();
                tips.pressed = Some(id);
            }
            tips.pick(window, cx);
        } else if tips.current.as_ref() == Some(&id) {
            if window.last_input_was_keyboard() {
                tips.close();
                tips.quiet = true;
            } else if !bounds.contains(&window.mouse_position()) || menu_open(window) {
                tips.close();
            } else if let Some((view, at)) = &tips.shown {
                let shown = |_: Bounds<Pixels>, _: &mut Window, _: &mut App| true;
                window.set_tooltip(AnyTooltip { view: view.clone(), mouse_position: *at, check_visible_and_update: Rc::new(shown) });
            }
        }
    });
}

/// A menu (a dropdown, a context menu, the status menu) has focus: no tooltip opens beside it.
fn menu_open(window: &Window) -> bool {
    window.context_stack().iter().any(|context| context.contains("PopupMenu") || context.contains("PopoverContent"))
}

/// Drawn last by the window's root: forgets triggers that weren't drawn (and a click on one of
/// them), and closes the tooltip on a click (its trigger's stays away until the pointer leaves
/// it) or a scroll (until the pointer moves).
pub(crate) fn listeners() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |_, _, window, cx| {
            Tips::update(cx, |tips, cx| {
                let (frame, before) = (tips.frame, tips.under.len());
                tips.under.retain(|under| under.frame == frame);
                // A clicked trigger that's gone (it opened another page) never sees the pointer leave.
                if tips.pressed.as_ref().is_some_and(|pressed| tips.under.iter().all(|under| &under.id != pressed)) {
                    tips.pressed = None;
                }
                if tips.under.len() != before {
                    tips.pick(window, cx);
                }
                tips.frame += 1;
            });
            window.on_mouse_event(|_: &MouseDownEvent, phase, window, cx| {
                if phase.capture() {
                    Tips::update(cx, |tips, _| {
                        tips.pressed = tips.current.clone();
                        if tips.close() {
                            window.refresh();
                        }
                    });
                }
            });
            window.on_mouse_event(|_: &ScrollEvent, phase, window, cx| {
                if phase.capture() {
                    Tips::update(cx, |tips, _| {
                        tips.quiet = true;
                        if tips.close() {
                            window.refresh();
                        }
                    });
                }
            });
            window.on_mouse_event(|_: &MouseMoveEvent, phase, window, cx| {
                if phase.capture() {
                    Tips::update(cx, |tips, cx| {
                        if std::mem::take(&mut tips.quiet) {
                            tips.arm(window, cx);
                        }
                    });
                }
            });
        },
    )
    .absolute()
    .size_0()
}
