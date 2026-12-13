//! Read-only selectable text for the details panel.
//!
//! The widget never edits its content: mouse and keyboard handlers only move
//! a selection range, and `Copy` writes that range to the clipboard.

use std::{cell::Cell, ops::Range, rc::Rc};

use crate::theme::Theme;
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, Entity, FontWeight,
    GlobalElementId, HighlightStyle, InspectorElementId, IntoElement, KeyBinding, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Rgba, SharedString,
    StyledText, TextLayout, Window, actions, div, prelude::*, px,
};
use unicode_segmentation::UnicodeSegmentation;

actions!(
    selectable_text,
    [
        Copy,
        SelectAll,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        Home,
        End,
        ClearSelection
    ]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectableTextEvent {
    Copied,
    Dismissed,
}
impl gpui::EventEmitter<SelectableTextEvent> for SelectableText {}

pub struct SelectableText {
    focus_handle: gpui::FocusHandle,
    theme: Theme,
    text_size: Pixels,
    line_height_value: Pixels,
    weight: FontWeight,
    color: Rgba,
    content: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    is_selecting: bool,
    last_layout: Option<TextLayout>,
    last_bounds: Option<Bounds<Pixels>>,
    prepainted: Rc<Cell<bool>>,
}

fn is_delimiter(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '/' | '\\' | '.' | '-' | '_' | ':' | '(' | ')' | '[' | ']' | ',' | ';'
        )
}

fn clamp_to_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Range of the delimiter-separated segment containing `index`.
pub(crate) fn word_range(text: &str, index: usize) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let mut clicked = clamp_to_boundary(text, index);
    if clicked >= text.len() {
        // Clicking just past the end belongs to the final character.
        clicked = text[..text.len()]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
    }
    let Some(clicked_char) = text[clicked..].chars().next() else {
        return text.len()..text.len();
    };
    let clicked_is_delimiter = is_delimiter(clicked_char);
    let mut start = clicked;
    while start > 0 {
        let prev_start = text[..start]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
        let prev_char = text[prev_start..start].chars().next_back().unwrap_or(' ');
        if is_delimiter(prev_char) == clicked_is_delimiter {
            start = prev_start;
        } else {
            break;
        }
    }
    let mut end = clicked + clicked_char.len_utf8();
    while end < text.len() {
        let next_char = text[end..].chars().next().unwrap_or(' ');
        if is_delimiter(next_char) == clicked_is_delimiter {
            end += next_char.len_utf8();
        } else {
            break;
        }
    }
    start..end
}

struct WrappedStyledText {
    inner: StyledText,
    entity: Entity<SelectableText>,
    prepainted: Rc<Cell<bool>>,
}

impl IntoElement for WrappedStyledText {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for WrappedStyledText {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        // A fresh layout has no prepainted bounds yet; hit-testing must stay
        // inert until prepaint runs for this layout.
        self.prepainted.set(false);
        self.inner.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.inner
            .prepaint(id, inspector_id, bounds, request_layout, window, cx);
        self.prepainted.set(true);
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.paint(
            id,
            inspector_id,
            bounds,
            request_layout,
            prepaint,
            window,
            cx,
        );
        let layout = self.inner.layout().clone();
        self.entity.update(cx, |view, _| {
            view.last_layout = Some(layout);
            view.last_bounds = Some(bounds);
            view.prepainted.set(true);
        });
    }
}

impl SelectableText {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let theme = Theme::light();
        Self {
            focus_handle: cx.focus_handle(),
            theme,
            text_size: px(13.),
            line_height_value: px(20.),
            weight: FontWeight::NORMAL,
            color: theme.c("text.primary"),
            content: SharedString::default(),
            selected_range: 0..0,
            selection_reversed: false,
            is_selecting: false,
            last_layout: None,
            last_bounds: None,
            prepainted: Rc::new(Cell::new(false)),
        }
    }

    pub fn set_text(&mut self, text: impl AsRef<str>, cx: &mut Context<Self>) {
        if self.content.as_ref() == text.as_ref() {
            return;
        }
        self.content = text.as_ref().into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.is_selecting = false;
        self.last_layout = None;
        self.last_bounds = None;
        self.prepainted.set(false);
        cx.notify();
    }

    pub fn set_style(
        &mut self,
        theme: Theme,
        text_size: Pixels,
        line_height: Pixels,
        weight: FontWeight,
        color: Rgba,
        cx: &mut Context<Self>,
    ) {
        if self.theme.dark == theme.dark
            && self.text_size == text_size
            && self.line_height_value == line_height
            && self.weight == weight
            && self.color == color
        {
            return;
        }
        self.theme = theme;
        self.text_size = text_size;
        self.line_height_value = line_height;
        self.weight = weight;
        self.color = color;
        cx.notify();
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() && !self.is_selecting {
            return;
        }
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.is_selecting = false;
        cx.notify();
    }

    pub fn selected_text(&self) -> Option<&str> {
        if self.selected_range.is_empty() {
            return None;
        }
        self.content.get(self.selected_range.clone())
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = clamp_to_boundary(&self.content, offset);
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = clamp_to_boundary(&self.content, offset);
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        cx.notify();
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() || !self.prepainted.get() {
            return 0;
        }
        let (Some(layout), Some(bounds)) = (self.last_layout.as_ref(), self.last_bounds) else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        let line_height = layout.line_height();
        let mut line_origin = bounds.origin;
        let mut line_start_ix = 0usize;
        for line in layout.line_layouts() {
            let line_span = line.size(line_height).height;
            let line_bottom = line_origin.y + line_span;
            if position.y >= line_bottom {
                line_origin.y = line_bottom;
                line_start_ix += line.len() + 1;
            } else {
                let mut local = position - line_origin;
                let max_y = (line_span - px(0.01)).max(px(0.));
                local.y = local.y.clamp(px(0.), max_y);
                let within = line
                    .closest_index_for_position(local, line_height)
                    .unwrap_or_else(|e| e);
                return clamp_to_boundary(&self.content, line_start_ix + within);
            }
        }
        self.content.len()
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        window.focus(&self.focus_handle, cx);
        let index = self.index_for_mouse_position(event.position);
        match event.click_count {
            1 => {
                if event.modifiers.shift {
                    self.select_to(index, cx);
                } else {
                    self.move_to(index, cx);
                    self.is_selecting = true;
                }
            }
            2 => {
                self.selected_range = word_range(&self.content, index);
                self.selection_reversed = false;
                self.is_selecting = false;
                cx.notify();
            }
            _ => {
                self.selected_range = 0..self.content.len();
                self.selection_reversed = false;
                self.is_selecting = false;
                cx.notify();
            }
        }
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            let index = self.index_for_mouse_position(event.position);
            self.select_to(index, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            let text = text.to_string();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            cx.emit(SelectableTextEvent::Copied);
        }
        cx.stop_propagation();
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx);
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx);
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.end, cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    fn clear_selection_action(
        &mut self,
        _: &ClearSelection,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.is_selecting = false;
        cx.emit(SelectableTextEvent::Dismissed);
        cx.notify();
        // Propagate so the inspector container can listen for
        // ClearSelection and return focus to the file list.
        cx.propagate();
    }
}

impl gpui::Focusable for SelectableText {
    fn focus_handle(&self, _: &App) -> gpui::FocusHandle {
        self.focus_handle.clone()
    }
}

impl gpui::Render for SelectableText {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);
        if !focused && (!self.selected_range.is_empty() || self.is_selecting) {
            self.selected_range = 0..0;
            self.selection_reversed = false;
            self.is_selecting = false;
        }
        let mut styled = StyledText::new(self.content.clone());
        if focused && !self.selected_range.is_empty() {
            let highlight = HighlightStyle {
                background_color: Some(self.theme.c("selection.bg").into()),
                color: Some(self.theme.c("selection.fg").into()),
                ..Default::default()
            };
            styled = styled.with_highlights([(self.selected_range.clone(), highlight)]);
        }
        self.last_layout = Some(styled.layout().clone());
        self.prepainted.set(false);
        self.last_bounds = None;
        let element = WrappedStyledText {
            inner: styled,
            entity: cx.entity(),
            prepainted: self.prepainted.clone(),
        };
        let theme = self.theme;
        div()
            .w_full()
            .min_w_0()
            .key_context("SelectableText")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::clear_selection_action))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|_, _, _, cx| cx.stop_propagation()),
            )
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .rounded(px(4.))
            .px(px(4.))
            .py(px(2.))
            .mx(px(-4.))
            .border_1()
            .border_color(if focused {
                theme.c("focus.ring")
            } else {
                gpui::transparent_black().into()
            })
            .hover(|s| s.bg(theme.c("state.hover")))
            .text_size(self.text_size)
            .line_height(self.line_height_value)
            .font_weight(self.weight)
            .text_color(self.color)
            .child(element)
    }
}

pub fn bind_keys(cx: &mut App) {
    let context = Some("SelectableText");
    cx.bind_keys([
        KeyBinding::new("ctrl-c", Copy, context),
        KeyBinding::new("cmd-c", Copy, context),
        KeyBinding::new("ctrl-a", SelectAll, context),
        KeyBinding::new("cmd-a", SelectAll, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("escape", ClearSelection, context),
    ]);
    // Keep editing/navigation keys away from the file list while a read-only
    // field is focused; the content itself never changes.
    cx.bind_keys(
        [
            "backspace",
            "delete",
            "shift-delete",
            "space",
            "enter",
            "f2",
            "ctrl-x",
            "cmd-x",
            "ctrl-v",
            "cmd-v",
        ]
        .map(|key| KeyBinding::new(key, gpui::NoAction, context)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    #[test]
    fn word_range_splits_on_path_and_filename_delimiters() {
        assert_eq!(
            &"report_2026.pdf"[word_range("report_2026.pdf", 2)],
            "report"
        );
        assert_eq!(&"report_2026.pdf"[word_range("report_2026.pdf", 8)], "2026");
        assert_eq!(&"report_2026.pdf"[word_range("report_2026.pdf", 13)], "pdf");
        assert_eq!(&"設計書_v2.md"[word_range("設計書_v2.md", 1)], "設計書");
        assert_eq!(
            &"/Users/me/設計書_v2.md"[word_range("/Users/me/設計書_v2.md", 7)],
            "me"
        );
        assert_eq!(&"a b"[word_range("a b", 2)], "b");
        assert_eq!(word_range("", 0), 0..0);
        assert_eq!(&"abc"[word_range("abc", 3)], "abc");
    }

    fn mouse_down(position: Point<Pixels>, click_count: usize) -> MouseDownEvent {
        MouseDownEvent {
            button: MouseButton::Left,
            click_count,
            modifiers: Modifiers::none(),
            position,
            ..Default::default()
        }
    }

    fn text_window(
        cx: &mut gpui::TestAppContext,
        text: &str,
    ) -> gpui::WindowHandle<SelectableText> {
        cx.background_executor.allow_parking();
        let text_owned = text.to_string();
        cx.add_window(move |_window, cx| {
            let mut view = SelectableText::new(cx);
            view.set_text(text_owned.clone(), cx);
            view
        })
    }

    #[gpui::test]
    fn identical_text_preserves_selection_and_changed_text_clears_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = text_window(cx, "report_2026.pdf");
        window
            .update(cx, |view, window, cx| {
                window.focus(&view.focus_handle.clone(), cx);
                view.select_all(&SelectAll, window, cx);
                assert_eq!(view.selected_text(), Some("report_2026.pdf"));
                // Re-rendering with the same text must not drop the selection.
                view.set_text("report_2026.pdf", cx);
                assert_eq!(view.selected_text(), Some("report_2026.pdf"));
                view.set_text("other.txt", cx);
                assert_eq!(view.selected_text(), None);
            })
            .unwrap();
    }

    #[gpui::test]
    fn select_all_copy_writes_clipboard_without_mutating_and_escape_clears(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(bind_keys);
        let window = text_window(cx, "設計書_v2.md");
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        window
            .update(cx, |view, window, cx| {
                window.focus(&view.focus_handle.clone(), cx);
                view.select_all(&SelectAll, window, cx);
                view.copy(&Copy, window, cx);
                assert_eq!(view.content.as_ref(), "設計書_v2.md");
                assert_eq!(view.selected_text(), Some("設計書_v2.md"));
            })
            .unwrap();
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        assert_eq!(copied, "設計書_v2.md");

        window
            .update(cx, |view, window, cx| {
                view.clear_selection_action(&ClearSelection, window, cx);
                assert_eq!(view.selected_text(), None);
            })
            .unwrap();

        // Keyboard path: focus, Ctrl+A then Ctrl+C through the keymap.
        window
            .update(cx, |view, window, cx| {
                window.focus(&view.focus_handle.clone(), cx);
            })
            .unwrap();
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.simulate_keystrokes(window.into(), "ctrl-a");
        cx.simulate_keystrokes(window.into(), "ctrl-c");
        window
            .update(cx, |view, _, _| {
                assert_eq!(view.selected_text(), Some("設計書_v2.md"));
                assert_eq!(view.content.as_ref(), "設計書_v2.md");
            })
            .unwrap();
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        assert_eq!(copied, "設計書_v2.md");
        cx.simulate_keystrokes(window.into(), "escape");
        window
            .update(cx, |view, _, _| assert_eq!(view.selected_text(), None))
            .unwrap();
    }

    #[gpui::test]
    fn mouse_down_before_prepaint_is_safe_and_double_click_selects_word(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = text_window(cx, "report_2026.pdf");
        // Without a prepaint for the current layout, hit-testing must not
        // panic (TextLayout accessors would) and stays at the start.
        window
            .update(cx, |view, window, cx| {
                view.prepainted.set(false);
                view.last_layout = None;
                view.last_bounds = None;
                assert_eq!(
                    view.index_for_mouse_position(gpui::point(px(10.), px(10.))),
                    0
                );
                view.on_mouse_down(&mouse_down(gpui::point(px(10.), px(10.)), 1), window, cx);
                assert_eq!(view.selected_range, 0..0);
            })
            .unwrap();
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        window
            .update(cx, |view, window, cx| {
                let bounds = view.last_bounds.expect("prepainted bounds");
                let position = gpui::point(bounds.left() + px(2.), bounds.top() + px(2.));
                view.on_mouse_down(&mouse_down(position, 2), window, cx);
                assert_eq!(view.selected_text(), Some("report"));
                assert!(!view.is_selecting);
            })
            .unwrap();
    }

    #[gpui::test]
    fn blur_clears_selection_on_next_render(cx: &mut gpui::TestAppContext) {
        let window = text_window(cx, "report.txt");
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        window
            .update(cx, |view, window, cx| {
                window.focus(&view.focus_handle.clone(), cx);
                view.select_all(&SelectAll, window, cx);
                assert!(view.selected_text().is_some());
            })
            .unwrap();
        // Moving focus away and rendering clears the highlight state.
        window
            .update(cx, |_view, window, cx| {
                let other = cx.focus_handle();
                window.focus(&other, cx);
                cx.notify();
            })
            .unwrap();
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        window
            .update(cx, |view, _, _| assert_eq!(view.selected_text(), None))
            .unwrap();
    }
}
