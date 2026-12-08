//! Small building blocks shared by the pages.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme;

pub type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

pub fn icon(name: &str, size: f32, color: Hsla) -> Svg {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(size))
        .flex_none()
        .text_color(color)
}

/// Caption heading: 11 px, upper-cased, text-3 (GPUI has no letter-spacing).
pub fn overline(text: &str) -> Div {
    div()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::color(theme::TEXT_3))
        .child(text.to_uppercase())
}

/// Tabular numbers (play time, volume %, the clock).
pub fn mono(text: impl Into<SharedString>, size: f32, color: u32) -> Div {
    div()
        .font_family(theme::FONT_MONO)
        .text_size(px(size))
        .text_color(theme::color(color))
        .child(text.into())
}

pub fn live_dot(size: f32) -> Div {
    div()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .bg(theme::color(theme::LIVE))
}

/// Surface for a group of rows.
pub fn card() -> Div {
    div()
        .w_full()
        .rounded(px(14.))
        .bg(theme::color(theme::SURFACE))
        .flex()
        .flex_col()
}

/// One option of a segmented control.
pub struct Segment {
    pub label: SharedString,
    pub selected: bool,
    pub on_click: ClickHandler,
}

/// Pill-shaped segmented control; the selected segment is a raised neutral surface.
pub fn segmented(id: &'static str, segments: Vec<Segment>, height: f32, fill: bool) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded_full()
        .bg(theme::color(theme::SURFACE_2))
        .children(segments.into_iter().enumerate().map(|(i, seg)| {
            div()
                .id((id, i))
                .when(fill, |d| d.flex_1())
                .h(px(height - 4.))
                .px(px(14.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .when(seg.selected, |d| {
                    d.bg(theme::color(theme::SURFACE_3))
                        .text_color(theme::color(theme::TEXT))
                })
                .when(!seg.selected, |d| {
                    d.text_color(theme::color(theme::TEXT_3))
                        .hover(|s| s.text_color(theme::color(theme::TEXT_2)))
                })
                .on_click(seg.on_click)
                .child(seg.label)
        }))
}

/// Round icon button (title bar, mute, close).
pub fn icon_button(id: impl Into<ElementId>, name: &str, size: f32, color: u32) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(size + 14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .hover(|s| s.bg(theme::color(theme::SURFACE_3)))
        .child(icon(name, size, theme::color(color)))
}

/// Secondary button: a surface-2 pill with an optional icon.
pub fn pill_button(id: impl Into<ElementId>, glyph: Option<&str>, label: &str) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(36.))
        .px(px(14.))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .rounded(px(10.))
        .bg(theme::color(theme::SURFACE_2))
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::color(theme::TEXT))
        .cursor_pointer()
        .hover(|s| s.bg(theme::color(theme::SURFACE_3)))
        .when_some(glyph, |d, g| {
            d.child(icon(g, 15., theme::color(theme::TEXT_2)))
        })
        .child(label.to_string())
}

/// Dragged value of [`slider`]. GPUI routes drag-move events by the dragged value's type, so
/// every slider shares this type and tells itself apart by `key`.
#[derive(Clone)]
pub struct SliderDrag(pub u64);

struct DragGhost;

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

pub type ChangeFn = Rc<dyn Fn(f32, &mut Window, &mut App)>;
pub type ReleaseFn = Rc<dyn Fn(&mut Window, &mut App)>;

fn ratio_at(bounds: &Bounds<Pixels>, x: Pixels) -> f32 {
    if bounds.size.width <= px(0.) {
        return 0.;
    }
    ((x - bounds.origin.x) / bounds.size.width).clamp(0., 1.)
}

/// Horizontal slider: surface-3 track, accent fill, round thumb. Click and drag report a
/// ratio in `0..=1`. The bounds cell lives for one frame, which is enough: handlers always
/// belong to the last painted frame.
pub fn slider(
    id: impl Into<ElementId>,
    key: u64,
    ratio: f32,
    dimmed: bool,
    on_change: ChangeFn,
    on_release: ReleaseFn,
) -> Stateful<Div> {
    let ratio = ratio.clamp(0., 1.);
    let bounds: Rc<Cell<Bounds<Pixels>>> = Rc::new(Cell::new(Bounds::default()));
    let cell = bounds.clone();
    let measure = canvas(move |b, _, _| cell.set(b), |_, _, _, _| {})
        .absolute()
        .size_full();
    let fill = if dimmed { theme::TEXT_3 } else { theme::ACCENT };

    let track = div()
        .relative()
        .w_full()
        .h(px(4.))
        .rounded_full()
        .bg(theme::color(theme::SURFACE_3))
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .h_full()
                .w(relative(ratio))
                .rounded_full()
                .bg(theme::color(fill)),
        )
        .child(
            div()
                .absolute()
                .left(relative(ratio))
                .top(px(-4.))
                .ml(px(-6.))
                .size(px(12.))
                .rounded_full()
                .bg(theme::color(0xF5F6F8)),
        );

    let (b_down, b_drag) = (bounds.clone(), bounds);
    let (c_down, c_drag) = (on_change.clone(), on_change);
    let (r_up, r_out) = (on_release.clone(), on_release);
    div()
        .id(id)
        .relative()
        .w_full()
        .h(px(20.))
        .flex()
        .items_center()
        .cursor_pointer()
        .child(measure)
        .child(track)
        .on_mouse_down(MouseButton::Left, move |e, w, cx| {
            c_down(ratio_at(&b_down.get(), e.position.x), w, cx);
        })
        .on_drag(SliderDrag(key), |_, _, _, cx| cx.new(|_| DragGhost))
        .on_drag_move::<SliderDrag>(move |e, w, cx| {
            if e.drag(cx).0 == key {
                c_drag(ratio_at(&b_drag.get(), e.event.position.x), w, cx);
            }
        })
        .on_mouse_up(MouseButton::Left, move |_, w, cx| r_up(w, cx))
        .on_mouse_up_out(MouseButton::Left, move |_, w, cx| r_out(w, cx))
}

/// Stable numeric key for a slider from its string identity.
pub fn slider_key(text: &str) -> u64 {
    crate::covers::fnv1a(text)
}
