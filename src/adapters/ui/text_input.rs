//! A text field with one line or several, adapted from GPUI's `input` example (Apache-2.0).

use std::{ops::Range, rc::Rc};

use gpui::{
    App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Focusable, GlobalElementId,
    InteractiveElement, IntoElement, KeyBinding, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PaintQuad, ParentElement, Pixels, Point, Render, Role,
    ScrollEvent, SharedString, Size, StatefulInteractiveElement, Style, Styled, TextRun,
    UTF16Selection, UnderlineStyle, Window, WrappedLine, actions, div, fill, point,
    prelude::FluentBuilder, px, relative, rgb, size,
};
use unicode_segmentation::UnicodeSegmentation;

use super::{controls::TAB_INDEX, theme};

const KEY_CONTEXT: &str = "TextInput";
/// Fields with several lines have both of these.
const MULTILINE_KEY_CONTEXT: &str = "TextInput multiline";
const MULTILINE_KEYS: &str = "TextInput && multiline";
/// Above and below the text.
const PADDING_Y: f32 = 4.0;
const BORDER_WIDTH: f32 = 1.0;
/// How much of the space after a line is highlighted if its end is selected.
const LINE_END_WIDTH: f32 = 4.0;
const CURSOR_WIDTH: f32 = 2.0;
const SELECTION_OPACITY: f32 = 0.3;
/// Takes the place of each character in a hidden field.
const MASK: char = '•';

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Paste,
        Cut,
        Copy,
        /// Starts a new line.
        Newline,
        Up,
        Down,
        SelectUp,
        SelectDown,
        /// Enter was pressed. Not handled here, so that a parent can.
        Confirm,
    ]
);

pub fn bind_keys(cx: &mut App) {
    let context = Some(KEY_CONTEXT);
    let [select_all, paste, copy, cut] = if cfg!(target_os = "macos") {
        ["cmd-a", "cmd-v", "cmd-c", "cmd-x"]
    } else {
        ["ctrl-a", "ctrl-v", "ctrl-c", "ctrl-x"]
    };
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new(select_all, SelectAll, context),
        KeyBinding::new(paste, Paste, context),
        KeyBinding::new(copy, Copy, context),
        KeyBinding::new(cut, Cut, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("enter", Confirm, context),
        KeyBinding::new("shift-enter", Newline, Some(MULTILINE_KEYS)),
        KeyBinding::new("up", Up, Some(MULTILINE_KEYS)),
        KeyBinding::new("down", Down, Some(MULTILINE_KEYS)),
        KeyBinding::new("shift-up", SelectUp, Some(MULTILINE_KEYS)),
        KeyBinding::new("shift-down", SelectDown, Some(MULTILINE_KEYS)),
    ]);
}

/// A text field. It has a single line, unless it's [`Self::multiline`].
pub struct TextInput {
    label: SharedString,
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    /// Whether the text is secret, so it isn't drawn, copied or given to other
    /// programs.
    is_hidden: bool,
    /// Whether a parent draws the border and the background.
    is_frameless: bool,
    /// How much of the window's height the field can take up, if it can have
    /// several lines.
    max_height: Option<f32>,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<Rc<TextLayout>>,
    /// Where the text is, which starts outside of the field when scrolled.
    last_bounds: Option<Bounds<Pixels>>,
    /// How far the text is scrolled.
    scroll: Point<Pixels>,
    /// Whether to scroll to the cursor, as it was moved since the last time.
    reveal_cursor: bool,
    /// Where the cursor would be within the line, if all lines were long enough,
    /// while it's moved up and down.
    goal_x: Option<Pixels>,
    is_selecting: bool,
}

impl TextInput {
    /// `label` describes the field to screen readers.
    pub fn new(
        label: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            label: label.into(),
            focus_handle: cx.focus_handle().tab_index(TAB_INDEX).tab_stop(true),
            content: SharedString::default(),
            placeholder: placeholder.into(),
            is_hidden: false,
            is_frameless: false,
            max_height: None,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            scroll: Point::default(),
            reveal_cursor: false,
            goal_x: None,
            is_selecting: false,
        }
    }

    /// Shows dots instead of the text, such as for a password.
    pub fn hidden(self) -> Self {
        Self {
            is_hidden: true,
            ..self
        }
    }

    /// Wraps long lines, and lets the user add more of them with Shift+Enter. The
    /// field grows with its text up to `max_height`, a fraction of the window's
    /// height, and scrolls from then on.
    pub fn multiline(self, max_height: f32) -> Self {
        Self {
            max_height: Some(max_height),
            ..self
        }
    }

    /// Draws only the text, for a parent that draws the field around it. The parent
    /// also has to show whether the field has the focus.
    pub fn frameless(self) -> Self {
        Self {
            is_frameless: true,
            ..self
        }
    }

    fn is_multiline(&self) -> bool {
        self.max_height.is_some()
    }

    /// The text as it's drawn.
    fn displayed(&self) -> SharedString {
        if self.is_hidden {
            masked(&self.content).into()
        } else {
            self.content.clone()
        }
    }

    /// Where `offset` in the text is in [`Self::displayed`].
    fn displayed_offset(&self, offset: usize) -> usize {
        if self.is_hidden {
            masked(&self.content[..offset]).len()
        } else {
            offset
        }
    }

    /// Where `offset` in [`Self::displayed`] is in the text.
    fn text_offset(&self, offset: usize) -> usize {
        if self.is_hidden {
            unmasked_offset(&self.content, offset)
        } else {
            offset
        }
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// Replaces the text and puts the cursor at its end.
    pub fn set_text(
        &mut self,
        text: impl Into<SharedString>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.content = text.into();
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        self.move_to(self.content.len(), window, cx);
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx)
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx)
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.current_row().start, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.current_row().end, window, cx);
    }

    /// The part of the text that is drawn in the same row as the cursor.
    fn current_row(&self) -> Range<usize> {
        match &self.last_layout {
            Some(layout) if self.is_multiline() && layout.text == self.displayed() => {
                let row = layout.row_at(self.displayed_offset(self.cursor_offset()));
                let row = layout.selectable(row);
                self.text_offset(row.start)..self.text_offset(row.end)
            }
            _ => 0..self.content.len(),
        }
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, "\n", window, cx);
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(false, Self::move_to, window, cx);
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(true, Self::move_to, window, cx);
    }

    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(false, Self::select_to, window, cx);
    }

    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(true, Self::select_to, window, cx);
    }

    /// Calls `move_to` with the offset one row above or below the cursor. In the
    /// first and last row, that's the start or end of the text.
    fn move_vertically(
        &mut self,
        down: bool,
        move_to: fn(&mut Self, usize, &Window, &mut Context<Self>),
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(layout) = &self.last_layout else {
            return;
        };
        // Several keys can be pressed before the text is drawn again.
        if layout.text != self.displayed() {
            return;
        }
        let cursor = self.displayed_offset(self.cursor_offset());
        let row = layout.row_at(cursor);
        let x = self.goal_x.unwrap_or_else(|| layout.position(cursor).x);
        let target = if down {
            Some(row + 1).filter(|row| *row < layout.rows.len())
        } else {
            row.checked_sub(1)
        };
        let offset = match target {
            Some(row) => self.text_offset(layout.closest_offset(row, x)),
            None if down => self.content.len(),
            None => 0,
        };
        move_to(self, offset, window, cx);
        self.goal_x = Some(x);
    }

    fn on_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        // It's kept within the text when drawn.
        self.scroll.y -= event.delta.pixel_delta(window.line_height()).y;
        self.reveal_cursor = false;
        cx.notify();
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                window.play_system_bell();
                return;
            }
            self.select_to(prev, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                window.play_system_bell();
                return;
            }
            self.select_to(next, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;
        window.request_virtual_keyboard();

        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), window, cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = if self.is_multiline() {
                text.replace("\r\n", "\n").replace('\r', "\n")
            } else {
                text.replace(['\r', '\n'], " ")
            };
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_hidden && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_hidden && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.cursor_moved();
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn cursor_moved(&mut self) {
        self.reveal_cursor = true;
        self.goal_x = None;
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }

        let (Some(bounds), Some(layout)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        self.text_offset(layout.offset_at(position - bounds.origin))
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.cursor_moved();
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;

        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }

        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;

        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }

        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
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
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        if self.is_hidden {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        self.cursor_moved();
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.selection_reversed = false;
        self.marked_range.take();
        self.cursor_moved();
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_length_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + selected.start.min(inserted_length_utf16)
                        ..insertion_start_utf16 + selected.end.min(inserted_length_utf16)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;
        self.cursor_moved();

        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let last_layout = self.last_layout.as_ref()?;
        if last_layout.text != self.displayed() {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        let range = self.displayed_offset(range.start)..self.displayed_offset(range.end);
        // Only the first row, if there are several.
        let row = &last_layout.rows[last_layout.row_at(range.start)];
        let end = range.end.min(row.range.end);
        let start = last_layout.position(range.start);
        let width = last_layout.x_in_row(row, end) - start.x;
        Some(Bounds::new(
            bounds.origin + start,
            size(width, last_layout.line_height),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        let Some(last_layout) = self.last_layout.as_ref() else {
            return Vec::new();
        };
        if last_layout.text != self.displayed() {
            return Vec::new();
        }
        let range = self.range_from_utf16(&range_utf16);
        let range = self.displayed_offset(range.start)..self.displayed_offset(range.end);
        last_layout.selection(&range, bounds.origin)
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let line_point = self.last_bounds?.localize(&point)?;
        let last_layout = self.last_layout.as_ref()?;

        if last_layout.text != self.displayed() {
            return None;
        }
        let utf8_index = self.text_offset(last_layout.offset_at(line_point));
        Some(self.offset_to_utf16(utf8_index))
    }
}

/// Has one [`MASK`] for each character of `text`.
fn masked(text: &str) -> String {
    text.chars().map(|_| MASK).collect()
}

/// Where the `offset` in the [`masked`] text is in `text`.
fn unmasked_offset(text: &str, offset: usize) -> usize {
    text.char_indices()
        .nth(offset / MASK.len_utf8())
        .map_or(text.len(), |(index, _)| index)
}

/// Text with its style, before it's known how wide it can be.
#[derive(Clone)]
struct StyledText {
    text: SharedString,
    runs: Vec<TextRun>,
    font_size: Pixels,
    line_height: Pixels,
}

impl StyledText {
    /// Wraps lines that are longer than `wrap_width`.
    fn shape(&self, wrap_width: Option<Pixels>, window: &Window) -> TextLayout {
        let text = self.text.clone();
        let lines = window
            .text_system()
            .shape_text(text, self.font_size, &self.runs, wrap_width, None)
            .expect("any text can be shaped");
        let mut rows = Vec::new();
        let mut line_start = 0;
        for (line, shaped) in lines.iter().enumerate() {
            let wraps = shaped.wrap_boundaries().iter().map(|boundary| {
                let glyph = &shaped.runs()[boundary.run_ix].glyphs[boundary.glyph_ix];
                glyph.index
            });
            for range in row_ranges(wraps.collect(), shaped.len()) {
                rows.push(Row {
                    line,
                    line_start,
                    range: line_start + range.start..line_start + range.end,
                    x: shaped.unwrapped_layout.x_for_index(range.start),
                });
            }
            line_start += shaped.len() + '\n'.len_utf8();
        }
        TextLayout {
            text: self.text.clone(),
            lines: lines.into_vec(),
            rows,
            line_height: self.line_height,
        }
    }
}

/// The parts of a line of this `length` that is wrapped at the offsets `wraps`.
///
/// GPUI returns those from left to right. In text that is read from right to left,
/// that's not their order in the text, so the rows are only approximate there. They
/// must be in order, as everything else relies on that. There are always as many
/// as GPUI draws.
fn row_ranges(mut wraps: Vec<usize>, length: usize) -> Vec<Range<usize>> {
    wraps.sort_unstable();
    let starts = [0].into_iter().chain(wraps.iter().copied());
    let ends = wraps.iter().copied().chain([length]);
    starts.zip(ends).map(|(start, end)| start..end).collect()
}

/// Where each part of a text is drawn. Offsets are those in the text as it's
/// drawn, and positions start at its top left corner.
struct TextLayout {
    text: SharedString,
    /// Those separated by line breaks.
    lines: Vec<WrappedLine>,
    /// Those that can be seen, as lines can be wrapped. There is at least one.
    rows: Vec<Row>,
    line_height: Pixels,
}

struct Row {
    /// The index of the line it's a part of.
    line: usize,
    /// Where that line starts in the text.
    line_start: usize,
    /// Its part of the text, without a line break.
    range: Range<usize>,
    /// How far from the start of the line it would be without wrapping.
    x: Pixels,
}

impl TextLayout {
    fn size(&self) -> Size<Pixels> {
        let widths = self.lines.iter().map(|line| line.width());
        let width = widths.fold(Pixels::ZERO, Pixels::max);
        size(width, self.line_height * self.rows.len())
    }

    /// The index of the row with the cursor at `offset`. Where a line is wrapped,
    /// that's the lower one.
    fn row_at(&self, offset: usize) -> usize {
        let after = self.rows.partition_point(|row| row.range.start <= offset);
        after.saturating_sub(1)
    }

    /// The offsets for which the cursor is in the row with this index.
    fn selectable(&self, row: usize) -> Range<usize> {
        let Range { start, end } = self.rows[row].range.clone();
        let next = self.rows.get(row + 1);
        if next.is_none_or(|next| next.range.start > end) {
            return start..end;
        }
        // The end is already in the next row.
        let last = self.text[start..end].grapheme_indices(true).next_back();
        start..last.map_or(start, |(index, _)| start + index)
    }

    fn x_in_row(&self, row: &Row, offset: usize) -> Pixels {
        let line = &self.lines[row.line].unwrapped_layout;
        line.x_for_index(offset - row.line_start) - row.x
    }

    /// Where the top of the cursor is.
    fn position(&self, offset: usize) -> Point<Pixels> {
        let index = self.row_at(offset);
        let x = self.x_in_row(&self.rows[index], offset);
        point(x, self.line_height * index)
    }

    /// The offset closest to `x` in the row with this index.
    fn closest_offset(&self, index: usize, x: Pixels) -> usize {
        let row = &self.rows[index];
        let line = &self.lines[row.line].unwrapped_layout;
        let offset = row.line_start + line.closest_index_for_x(row.x + x);
        let Range { start, end } = self.selectable(index);
        let offset = offset.clamp(start, end);
        // GPUI returns the end of the line for all of its last character.
        let before = self.text[start..offset].grapheme_indices(true).next_back();
        let before = before.map_or(start, |(index, _)| start + index);
        let distance = |offset| (self.x_in_row(row, offset) - x).abs();
        if distance(before) < distance(offset) {
            before
        } else {
            offset
        }
    }

    /// The offset closest to `position`.
    fn offset_at(&self, position: Point<Pixels>) -> usize {
        let row = (position.y / self.line_height).max(0.0) as usize;
        self.closest_offset(row.min(self.rows.len() - 1), position.x)
    }

    /// The areas to highlight if `range` is selected, one for each row. `origin`
    /// is where the text starts.
    fn selection(&self, range: &Range<usize>, origin: Point<Pixels>) -> Vec<Bounds<Pixels>> {
        let rows = self.rows.iter().enumerate();
        let selected = rows.filter(|(_, row)| {
            row.range.start < range.end && range.start <= row.range.end && !range.is_empty()
        });
        let areas = selected.map(|(index, row)| {
            let start = self.x_in_row(row, range.start.max(row.range.start));
            let mut end = self.x_in_row(row, range.end.min(row.range.end));
            let next = self.rows.get(index + 1);
            let has_line_break = next.is_some_and(|next| next.range.start > row.range.end);
            if has_line_break && range.end > row.range.end {
                end += px(LINE_END_WIDTH);
            }
            let top = self.line_height * index;
            Bounds::new(
                origin + point(start, top),
                size(end - start, self.line_height),
            )
        });
        areas.filter(|area| !area.is_empty()).collect()
    }
}

/// Moves `scroll` as little as possible so that a cursor from `start` to `end` is
/// within a field of this `length`.
fn reveal(scroll: Pixels, start: Pixels, end: Pixels, length: Pixels) -> Pixels {
    scroll.max(end - length).min(start)
}

struct TextElement {
    input: Entity<TextInput>,
}

impl TextElement {
    fn styled_text(&self, window: &Window, cx: &App) -> StyledText {
        let input = self.input.read(cx);
        let content = input.displayed();
        let style = window.text_style();
        let (text, color) = if content.is_empty() {
            (input.placeholder.clone(), rgb(theme::MUTED_TEXT).into())
        } else {
            (content, style.color)
        };
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = if let Some(marked_range) = &input.marked_range {
            let start = input.displayed_offset(marked_range.start);
            let end = input.displayed_offset(marked_range.end);
            vec![
                TextRun {
                    len: start,
                    ..run.clone()
                },
                TextRun {
                    len: end - start,
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: text.len() - end,
                    ..run
                },
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect()
        } else {
            vec![run]
        };
        StyledText {
            text,
            runs,
            font_size: style.font_size.to_pixels(window.rem_size()),
            line_height: window.line_height(),
        }
    }
}

/// Leaves room for the cursor after the last character.
fn wrap_width(width: Pixels) -> Pixels {
    (width - px(CURSOR_WIDTH)).max(Pixels::ZERO)
}

/// How high the text of a field can be that takes up at most this fraction of the
/// window's height. That's a number of whole rows, but at least one.
fn max_text_height(fraction: f32, window_height: Pixels, line_height: Pixels) -> Pixels {
    let around_text = px(2.0 * (PADDING_Y + BORDER_WIDTH));
    let rows = (window_height * fraction - around_text) / line_height;
    line_height * rows.floor().max(1.0)
}

struct PrepaintState {
    text_bounds: Bounds<Pixels>,
    layout: Rc<TextLayout>,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
}

impl Element for TextElement {
    type RequestLayoutState = StyledText;
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let text = self.styled_text(window, cx);
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let Some(max_height) = self.input.read(cx).max_height else {
            style.size.height = text.line_height.into();
            return (window.request_layout(style, [], cx), text);
        };
        let window_height = window.viewport_size().height;
        let max_height = max_text_height(max_height, window_height, text.line_height);
        let measured = text.clone();
        let layout = window.request_measured_layout(style, move |known, available, window, _| {
            let width = known.width.or(match available.width {
                AvailableSpace::Definite(width) => Some(width),
                AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
            });
            let content = measured.shape(width.map(wrap_width), window).size();
            size(
                width.unwrap_or(content.width),
                content.height.min(max_height),
            )
        });
        (layout, text)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        text: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let selected_range = input.displayed_offset(input.selected_range.start)
            ..input.displayed_offset(input.selected_range.end);
        let cursor = input.displayed_offset(input.cursor_offset());
        let is_multiline = input.is_multiline();
        let layout = text.shape(is_multiline.then(|| wrap_width(bounds.size.width)), window);

        let cursor_width = px(CURSOR_WIDTH);
        let field = bounds.size;
        let mut cursor = layout.position(cursor);
        if is_multiline {
            // Spaces at the end of a row can be outside of the field, and so can
            // wrapped text that is read from right to left.
            cursor.x = cursor.x.clamp(Pixels::ZERO, wrap_width(field.width));
        }
        let content = layout.size();
        let mut scroll = input.scroll;
        scroll.x = scroll
            .x
            .min((content.width + cursor_width - field.width).max(Pixels::ZERO));
        scroll.x = reveal(scroll.x, cursor.x, cursor.x + cursor_width, field.width);
        scroll.y = scroll
            .y
            .min(content.height - field.height)
            .max(Pixels::ZERO);
        if input.reveal_cursor {
            let bottom = cursor.y + layout.line_height;
            scroll.y = reveal(scroll.y, cursor.y, bottom, field.height);
        }

        let text_bounds = Bounds::new(
            bounds.origin - scroll,
            size(field.width, content.height.max(field.height)),
        );
        let selection = layout.selection(&selected_range, text_bounds.origin);
        let selection = selection
            .into_iter()
            .map(|area| fill(area, rgb(theme::ACCENT).opacity(SELECTION_OPACITY)));
        let cursor = selected_range.is_empty().then(|| {
            let area = Bounds::new(
                text_bounds.origin + cursor,
                size(cursor_width, layout.line_height),
            );
            fill(area, rgb(theme::ACCENT))
        });
        PrepaintState {
            text_bounds,
            selection: selection.collect(),
            layout: Rc::new(layout),
            cursor,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _text: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let text_bounds = prepaint.text_bounds;
        let scroll = bounds.origin - text_bounds.origin;
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(text_bounds, self.input.clone()),
            cx,
        );
        for selection in prepaint.selection.drain(..) {
            window.paint_quad(selection);
        }
        let layout = &prepaint.layout;
        let mut origin = text_bounds.origin;
        for line in &layout.lines {
            let height = line.size(layout.line_height).height;
            // Others are scrolled out of the field.
            if origin.y < bounds.bottom() && origin.y + height > bounds.top() {
                line.paint(
                    origin,
                    layout.line_height,
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .unwrap();
            }
            origin.y += height;
        }

        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }

        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(Rc::clone(&prepaint.layout));
            input.last_bounds = Some(text_bounds);
            input.scroll = scroll;
            input.reveal_cursor = false;
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id(("text-input", cx.entity_id()))
            .role(if self.is_hidden {
                Role::PasswordInput
            } else if self.is_multiline() {
                Role::MultilineTextInput
            } else {
                Role::TextInput
            })
            .aria_label(self.label.clone())
            .aria_value(self.displayed())
            .key_context(if self.is_multiline() {
                MULTILINE_KEY_CONTEXT
            } else {
                KEY_CONTEXT
            })
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .when(self.is_multiline(), |field| {
                field
                    .on_action(cx.listener(Self::newline))
                    .on_action(cx.listener(Self::up))
                    .on_action(cx.listener(Self::down))
                    .on_action(cx.listener(Self::select_up))
                    .on_action(cx.listener(Self::select_down))
                    .on_scroll(cx.listener(Self::on_scroll))
            })
            .w_full()
            .when(!self.is_frameless, |field| {
                field
                    .px_2()
                    .py(px(PADDING_Y))
                    .rounded_md()
                    .border(px(BORDER_WIDTH))
                    .border_color(rgb(theme::BORDER))
                    .focus(|style| style.border_color(rgb(theme::ACCENT)))
                    .bg(rgb(theme::BACKGROUND))
            })
            .text_sm()
            .child(
                // Clips scrolled text without covering the padding.
                div()
                    .w_full()
                    .overflow_hidden()
                    .child(TextElement { input: cx.entity() }),
            )
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_text_keeps_its_positions() {
        // Characters of one to four bytes.
        let text = "a\u{e9}\u{20ac}\u{1f511}b";
        assert_eq!(masked(text), "•••••");
        let offsets = text.char_indices().map(|(offset, _)| offset);
        for offset in offsets.chain([text.len()]) {
            let displayed = masked(&text[..offset]).len();
            assert_eq!(unmasked_offset(text, displayed), offset);
        }
        assert_eq!(unmasked_offset("", 0), 0);
    }

    #[test]
    fn rows_are_in_order_even_if_wraps_are_not() {
        assert_eq!(row_ranges(vec![], 5), vec![0..5]);
        assert_eq!(row_ranges(vec![40, 79], 119), [0..40, 40..79, 79..119]);
        // Such as for Hebrew after a Latin word.
        let rows = row_ranges(vec![276, 197, 123, 52], 340);
        assert_eq!(rows, [0..52, 52..123, 123..197, 197..276, 276..340]);
    }

    /// Has only what's needed to tell which row an offset is in.
    fn layout(text: &'static str, rows: &[Range<usize>]) -> TextLayout {
        let rows = rows.iter().map(|range| Row {
            line: 0,
            line_start: 0,
            range: range.clone(),
            x: Pixels::ZERO,
        });
        TextLayout {
            text: text.into(),
            lines: Vec::new(),
            rows: rows.collect(),
            line_height: px(20.0),
        }
    }

    #[test]
    fn the_cursor_is_in_the_lower_row_where_a_line_is_wrapped() {
        let layout = layout("hello world", &[0..6, 6..11]);
        let rows = [0, 5, 6, 11].map(|offset| layout.row_at(offset));
        assert_eq!(rows, [0, 0, 1, 1]);
        // The end of the first row would already be in the second one.
        assert_eq!(layout.selectable(0), 0..5);
        assert_eq!(layout.selectable(1), 6..11);
    }

    #[test]
    fn the_cursor_can_be_at_the_end_of_a_row_before_a_line_break() {
        // The last line is empty.
        let layout = layout("ab\ncd\n", &[0..2, 3..5, 6..6]);
        let rows = [2, 3, 5, 6].map(|offset| layout.row_at(offset));
        assert_eq!(rows, [0, 1, 1, 2]);
        let selectable = [0, 1, 2].map(|row| layout.selectable(row));
        assert_eq!(selectable, [0..2, 3..5, 6..6]);
    }

    #[test]
    fn the_cursor_does_not_split_the_last_character_of_a_row() {
        // An e with a separate accent.
        let layout = layout("ae\u{301}b", &[0..4, 4..5]);
        assert_eq!(layout.selectable(0), 0..1);
    }

    #[test]
    fn fields_take_up_whole_rows_of_the_window() {
        let height = |fraction, window| max_text_height(fraction, px(window), px(20.0));
        // 40% of 720 is 288, of which 10 are around the text.
        assert_eq!(height(0.4, 720.0), px(260.0));
        assert_eq!(height(0.4, 725.0), px(280.0));
        assert_eq!(height(0.4, 10.0), px(20.0));
    }

    #[test]
    fn scrolling_reveals_the_cursor_without_moving_more_than_needed() {
        let reveal = |scroll, start| {
            let (start, end) = (px(start), px(start + 20.0));
            reveal(px(scroll), start, end, px(100.0))
        };
        assert_eq!(reveal(50.0, 60.0), px(50.0));
        assert_eq!(reveal(50.0, 20.0), px(20.0));
        assert_eq!(reveal(50.0, 200.0), px(120.0));
    }
}
