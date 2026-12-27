use gpui::{
    Context, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render, Role,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px, rgb,
};
use jiff::{
    ToSpan, Zoned,
    civil::{Date, DateTime},
    tz::TimeZone,
};

use crate::{
    adapters::ui::{
        controls::{action_button, icon_button},
        theme,
    },
    domain::CreatedRange,
};

const DAYS_PER_WEEK: usize = 7;
/// Enough for any month, so the popover keeps its height.
const WEEKS_SHOWN: usize = 6;
const DAY_SIZE: f32 = 36.0;

const HOURS_PER_DAY: i8 = 24;
const LAST_HOUR: i8 = HOURS_PER_DAY - 1;
const LAST_MINUTE: i8 = 59;
/// Minutes offered by the time steppers. Includes the last one so that a range
/// can run to the end of an hour.
const MINUTE_STOPS: [i8; 5] = [0, 15, 30, 45, LAST_MINUTE];

const PREVIOUS_ICON: &[u8] = include_bytes!("../../../../assets/icons/chevron-left.svg");
const NEXT_ICON: &[u8] = include_bytes!("../../../../assets/icons/chevron-right.svg");

/// Emitted by [`DateRangePicker`] whenever the picked range changes.
pub struct RangeChanged(pub Option<CreatedRange>);

/// A calendar for picking a range of days, with steppers to refine the time at
/// either end. Works in local time.
pub struct DateRangePicker {
    time_zone: TimeZone,
    /// First day of the month on display.
    month: Date,
    range: Option<LocalRange>,
    /// Whether the next day clicked ends the range rather than starting anew.
    picking_end: bool,
}

/// Both ends are inclusive, to the minute.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LocalRange {
    start: DateTime,
    end: DateTime,
}

#[derive(Clone, Copy)]
enum RangeEnd {
    Start,
    End,
}

#[derive(Clone, Copy)]
enum Step {
    Previous,
    Next,
}

impl LocalRange {
    fn whole_day(day: Date) -> Self {
        Self {
            start: day.at(0, 0, 0, 0),
            end: day.at(LAST_HOUR, LAST_MINUTE, 0, 0),
        }
    }

    fn extended_to(self, day: Date) -> Self {
        Self {
            start: self.start,
            end: Self::whole_day(day).end,
        }
    }

    /// Moves one end. The other follows if they would otherwise cross.
    fn with_end(self, which: RangeEnd, value: DateTime) -> Self {
        match which {
            RangeEnd::Start => Self {
                start: value,
                end: self.end.max(value),
            },
            RangeEnd::End => Self {
                start: self.start.min(value),
                end: value,
            },
        }
    }

    fn get(self, which: RangeEnd) -> DateTime {
        match which {
            RangeEnd::Start => self.start,
            RangeEnd::End => self.end,
        }
    }
}

/// Steps the hour, wrapping around within the same day.
fn step_hour(time: DateTime, step: Step) -> DateTime {
    let offset = match step {
        Step::Previous => -1,
        Step::Next => 1,
    };
    let hour = (time.hour() + offset).rem_euclid(HOURS_PER_DAY);
    time.date().at(hour, time.minute(), 0, 0)
}

/// Steps to the neighboring minute stop, wrapping around within the same hour.
fn step_minute(time: DateTime, step: Step) -> DateTime {
    let current = time.minute();
    let [first, .., last] = MINUTE_STOPS;
    let mut stops = MINUTE_STOPS.into_iter();
    let minute = match step {
        Step::Previous => stops.rfind(|stop| *stop < current).unwrap_or(last),
        Step::Next => stops.find(|stop| *stop > current).unwrap_or(first),
    };
    time.date().at(time.hour(), minute, 0, 0)
}

impl EventEmitter<RangeChanged> for DateRangePicker {}

impl DateRangePicker {
    pub fn new(range: Option<CreatedRange>) -> Self {
        let time_zone = TimeZone::system();
        let range = range.map(|range| {
            let (start, end) = range.to_local(&time_zone);
            LocalRange { start, end }
        });
        let shown = range.map_or_else(|| Zoned::now().date(), |range| range.start.date());

        Self {
            time_zone,
            month: shown.first_of_month(),
            range,
            picking_end: false,
        }
    }

    fn set_range(&mut self, range: Option<LocalRange>, cx: &mut Context<Self>) {
        self.range = range;
        let created = range.map(|range| {
            CreatedRange::from_local(range.start, range.end, &self.time_zone)
                .expect("dates reachable in the calendar are far from jiff's limits")
        });
        cx.emit(RangeChanged(created));
        cx.notify();
    }

    fn pick_day(&mut self, day: Date, cx: &mut Context<Self>) {
        let extended = self
            .range
            .filter(|range| self.picking_end && range.start.date() <= day)
            .map(|range| range.extended_to(day));
        self.picking_end = extended.is_none();
        self.set_range(Some(extended.unwrap_or(LocalRange::whole_day(day))), cx);
    }

    fn show_month(&mut self, step: Step, cx: &mut Context<Self>) {
        self.month = match step {
            Step::Previous => self.month.saturating_sub(1.month()),
            Step::Next => self.month.saturating_add(1.month()),
        };
        cx.notify();
    }

    fn render_month_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                icon_button("previous-month", PREVIOUS_ICON, "Previous month")
                    .p_1()
                    .on_click(cx.listener(|this, _, _, cx| this.show_month(Step::Previous, cx))),
            )
            .child(self.month.strftime("%B %Y").to_string())
            .child(
                icon_button("next-month", NEXT_ICON, "Next month")
                    .p_1()
                    .on_click(cx.listener(|this, _, _, cx| this.show_month(Step::Next, cx))),
            )
    }

    fn render_days(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let weekday = self.month.weekday().to_monday_zero_offset();
        let days: Vec<Date> = self
            .month
            .saturating_sub(weekday.days())
            .series(1.day())
            .take(DAYS_PER_WEEK * WEEKS_SHOWN)
            .collect();
        let weekday_names = days.iter().take(DAYS_PER_WEEK).map(|day| {
            day_cell()
                .text_color(rgb(theme::MUTED_TEXT))
                .child(day.strftime("%a").to_string())
        });
        let weeks = days.chunks(DAYS_PER_WEEK).map(|week| {
            div()
                .flex()
                .children(week.iter().map(|day| self.render_day(*day, cx)))
        });

        div()
            .text_sm()
            .child(div().flex().children(weekday_names))
            .children(weeks)
    }

    fn render_day(&self, day: Date, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let days = self
            .range
            .map(|range| (range.start.date(), range.end.date()));
        let is_end = days.is_some_and(|(start, end)| day == start || day == end);
        let is_inside = days.is_some_and(|(start, end)| start < day && day < end);
        let in_month = day.first_of_month() == self.month;
        let hovered = if is_end {
            theme::ACCENT
        } else {
            theme::HOVERED
        };

        day_cell()
            .id(day.to_string())
            .role(Role::Button)
            .aria_label(day.to_string())
            .aria_selected(is_end || is_inside)
            .rounded_md()
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(hovered)))
            .when(!in_month, |cell| cell.text_color(rgb(theme::MUTED_TEXT)))
            .when(is_inside, |cell| cell.bg(rgb(theme::SELECTED)))
            .when(is_end, |cell| {
                cell.bg(rgb(theme::ACCENT))
                    .text_color(rgb(theme::ACCENT_TEXT))
            })
            .on_click(cx.listener(move |this, _, _, cx| this.pick_day(day, cx)))
            .child(day.day().to_string())
    }

    fn render_time(
        &self,
        label: &'static str,
        which: RangeEnd,
        range: LocalRange,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let time = range.get(which);
        let stepper = |unit: &'static str, value: i8, step_time: fn(DateTime, Step) -> DateTime| {
            let arrow = |icon, name: &str, step| {
                let label = format!("{name} {unit}");
                icon_button(label.clone(), icon, label).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let stepped = range.with_end(which, step_time(time, step));
                        this.set_range(Some(stepped), cx);
                    },
                ))
            };
            div()
                .flex()
                .items_center()
                .child(arrow(PREVIOUS_ICON, "Previous", Step::Previous))
                .child(format!("{value:02}"))
                .child(arrow(NEXT_ICON, "Next", Step::Next))
        };

        div()
            .id(label)
            .flex()
            .items_center()
            .justify_between()
            .text_sm()
            .child(div().text_color(rgb(theme::MUTED_TEXT)).child(label))
            .child(time.strftime("%-d %b").to_string())
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(stepper("hour", time.hour(), step_hour))
                    .child(":")
                    .child(stepper("minute", time.minute(), step_minute)),
            )
    }
}

fn day_cell() -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(DAY_SIZE))
}

impl Render for DateRangePicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.render_month_header(cx))
            .child(self.render_days(cx))
            .when_some(self.range, |picker, range| {
                picker
                    .child(self.render_time("From", RangeEnd::Start, range, cx))
                    .child(self.render_time("To", RangeEnd::End, range, cx))
                    .child(
                        action_button("clear-range", "Clear")
                            .justify_center()
                            .text_sm()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.picking_end = false;
                                this.set_range(None, cx);
                            })),
                    )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn hours_wrap_within_the_day() {
        let midnight = date(2026, 12, 5).at(0, 30, 0, 0);
        let last_hour = date(2026, 12, 5).at(23, 30, 0, 0);
        assert_eq!(step_hour(midnight, Step::Previous), last_hour);
        assert_eq!(step_hour(last_hour, Step::Next), midnight);
    }

    #[test]
    fn minutes_move_between_stops() {
        let at = |minute| date(2026, 12, 5).at(9, minute, 0, 0);
        assert_eq!(step_minute(at(0), Step::Next), at(15));
        assert_eq!(step_minute(at(45), Step::Next), at(59));
        assert_eq!(step_minute(at(59), Step::Next), at(0));
        assert_eq!(step_minute(at(0), Step::Previous), at(59));
        assert_eq!(step_minute(at(59), Step::Previous), at(45));
    }

    #[test]
    fn range_ends_never_cross() {
        let range = LocalRange::whole_day(date(2026, 12, 5));
        let later = date(2026, 12, 6).at(0, 0, 0, 0);
        let moved = range.with_end(RangeEnd::Start, later);
        assert_eq!((moved.start, moved.end), (later, later));

        let earlier = date(2026, 12, 4).at(0, 0, 0, 0);
        let moved = range.with_end(RangeEnd::End, earlier);
        assert_eq!((moved.start, moved.end), (earlier, earlier));
    }
}
