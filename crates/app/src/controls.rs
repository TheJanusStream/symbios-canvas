//! The controls the person operates (canvas #41), as a board's page draws them ([`Controls`]): each shows a value of
//! the board's state as it stands, and what the person changes through one in a pass is collected, for the caller to
//! apply to the board's values after the pass, in the same frame ([`crate::boards::Boards::operate`]). The window's
//! page takes the person's changes and the stand-in's page those of the stand-in in the person's place; a snapshot's
//! page draws the controls as they stand and takes none.
//!
//! A slider shows its value within its range without changing it, and a move sets a value within the range, on the
//! step counted from `min`; a number keeps to its range and step as well ([`Range`]), and takes a number typed into it
//! whole, as Enter is pressed or the box is left, never a part of it typed so far.

use std::collections::HashMap;

use bevy_egui::egui;
use symbios_canvas_protocol::control::{
    Button, Choice, ChoiceStyle, Field, Number, Slider, Toggle, shown,
};
use symbios_canvas_protocol::{Control, Id, State, StateValue};

use crate::shown::{SHOWN_LABEL_CHARS, cut};

/// The room a slider leaves beside it for its value, in points.
const VALUE_ROOM: f32 = 72.0;

/// The narrowest and the widest a slider is drawn, in points.
const SLIDER_WIDTH: (f32, f32) = (100.0, 480.0);

/// The most decimals a value on a step keeps: more than a 64-bit float tells apart.
const MOST_DECIMALS: usize = 15;

/// The controls of one board's page in one pass: the values they show, what they changed in the pass, and where each
/// was drawn.
pub struct Controls<'v> {
    /// The board's values as the pass began.
    values: &'v State,
    /// Whether what the controls change counts: on the window's page and the stand-in's, not on a snapshot's.
    live: bool,
    /// What sets the board's widgets apart from those of other boards in the same egui context, so that a field's
    /// focus stays with its own board.
    salt: egui::Id,
    /// The values the controls changed in the pass, by name: later controls in the pass show them already.
    changed: State,
    /// Where each control was drawn in the pass, by its item's id.
    places: HashMap<Id, Place>,
}

/// Where a control was drawn: its rect, and the part of it that shows, inside what the page shows of itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// The control's rect, in points: a slider's track, a number's box, a field's box, a choice's options together.
    pub rect: egui::Rect,
    /// The part of it in sight; empty when none is.
    pub seen: egui::Rect,
}

/// What the controls of a page did in a pass ([`Controls::finish`]).
pub struct Drawn {
    /// The values they changed, by name.
    pub changed: State,
    /// Where each was drawn, by its item's id.
    pub places: HashMap<Id, Place>,
}

impl<'v> Controls<'v> {
    /// The controls of a page whose changes count, as the window's and the stand-in's do, showing `values`; `salt`
    /// names the board, so that its widgets keep apart from other boards' in the same egui context.
    pub fn live(values: &'v State, salt: egui::Id) -> Self {
        Self {
            values,
            live: true,
            salt,
            changed: State::new(),
            places: HashMap::new(),
        }
    }

    /// The controls of a page that takes no input, as a snapshot's: they show `values`, and change nothing.
    pub fn still(values: &'v State) -> Self {
        Self {
            live: false,
            ..Self::live(values, egui::Id::new("still"))
        }
    }

    /// What the controls changed in the pass, and where each was drawn.
    pub fn finish(self) -> Drawn {
        Drawn {
            changed: self.changed,
            places: self.places,
        }
    }

    /// Draws a control, the item `item`'s, with the value it shows, and takes what the person changes through it.
    pub fn draw(&mut self, ui: &mut egui::Ui, item: &Id, control: &Control) {
        let rect = match control {
            Control::Button(button) => self.button(ui, button),
            Control::Toggle(toggle) => self.toggle(ui, toggle),
            Control::Choice(choice) => self.choice(ui, choice),
            Control::Slider(slider) => self.slider(ui, slider),
            Control::Number(number) => self.number(ui, number),
            Control::Field(field) => self.field(ui, item, field),
        };
        let seen = rect.intersect(ui.clip_rect());
        let seen = if seen.is_positive() {
            seen
        } else {
            egui::Rect::NOTHING
        };
        self.places.insert(item.clone(), Place { rect, seen });
    }

    /// The value of `name` as the pass has it: as a control changed it earlier in the pass, or as it was.
    fn value(&self, name: &Id) -> Option<&StateValue> {
        self.changed.get(name).or_else(|| self.values.get(name))
    }

    /// The number `name` holds; none when it holds no number, which a board's checks keep any control from.
    fn number_of(&self, name: &Id) -> Option<f64> {
        match self.value(name)? {
            StateValue::Number(number) => Some(*number),
            _ => None,
        }
    }

    /// Takes `value` as the person's change of `name`, when the controls are live and it changes something.
    fn set(&mut self, name: &Id, value: StateValue) {
        if self.live && self.value(name) != Some(&value) {
            self.changed.insert(name.clone(), value);
        }
    }

    /// A button: each press adds 1 to the number it counts.
    fn button(&mut self, ui: &mut egui::Ui, button: &Button) -> egui::Rect {
        let count = self.number_of(&button.value);
        let response = ui.add_enabled(
            count.is_some(),
            egui::Button::new(cut(&button.label, SHOWN_LABEL_CHARS)),
        );
        if response.clicked()
            && let Some(count) = count
        {
            self.set(&button.value, StateValue::Number(count + 1.0));
        }
        response.rect
    }

    /// A toggle: a checkbox, ticked while its value is true; a click flips the value.
    fn toggle(&mut self, ui: &mut egui::Ui, toggle: &Toggle) -> egui::Rect {
        let held = match self.value(&toggle.value) {
            Some(StateValue::Bool(on)) => Some(*on),
            _ => None,
        };
        let mut on = held.unwrap_or(false);
        let checkbox = match &toggle.label {
            Some(label) => egui::Checkbox::new(&mut on, cut(label, SHOWN_LABEL_CHARS)),
            None => egui::Checkbox::without_text(&mut on),
        };
        let response = ui.add_enabled(held.is_some(), checkbox);
        if response.changed() {
            self.set(&toggle.value, StateValue::Bool(on));
        }
        response.rect
    }

    /// A choice: its options side by side as buttons, or one per line as radio buttons, the one equal to its value
    /// selected; a click on an option sets the value to the option's.
    fn choice(&mut self, ui: &mut egui::Ui, choice: &Choice) -> egui::Rect {
        if let Some(label) = &choice.label {
            ui.label(cut(label, SHOWN_LABEL_CHARS));
        }
        let held = self
            .value(&choice.value)
            .filter(|value| value.type_of() == choice.needs())
            .cloned();
        let list = choice.style == Some(ChoiceStyle::List);
        let (picked, rect) = ui
            .add_enabled_ui(held.is_some(), |ui| {
                let options = |ui: &mut egui::Ui| {
                    let mut picked = None;
                    let mut rect = egui::Rect::NOTHING;
                    for option in &choice.options {
                        let words = match &option.label {
                            Some(label) => cut(label, SHOWN_LABEL_CHARS).into_owned(),
                            None => cut(&shown(&option.value), SHOWN_LABEL_CHARS).into_owned(),
                        };
                        let selected = held.as_ref() == Some(&option.value);
                        let response = if list {
                            ui.radio(selected, words)
                        } else {
                            ui.selectable_label(selected, words)
                        };
                        rect = rect.union(response.rect);
                        if response.clicked() {
                            picked = Some(option.value.clone());
                        }
                    }
                    (picked, rect)
                };
                if list {
                    options(ui)
                } else {
                    ui.horizontal_wrapped(options).inner
                }
            })
            .inner;
        if let Some(picked) = picked {
            self.set(&choice.value, picked);
        }
        rect
    }

    /// A slider from `min` to `max`, with its value beside it as it stands. The track shows the value within the
    /// range and on the step, without changing it; a move sets a value there.
    fn slider(&mut self, ui: &mut egui::Ui, slider: &Slider) -> egui::Rect {
        if let Some(label) = &slider.label {
            ui.label(cut(label, SHOWN_LABEL_CHARS));
        }
        let held = self.number_of(&slider.value);
        let range = Range {
            min: Some(slider.min),
            max: Some(slider.max),
            step: slider.step,
        };
        let (moved, rect) = ui
            .horizontal(|ui| {
                // As egui keeps a value within the range and on the step itself, before the person moves it, the
                // value given it is one already: so only a move changes it.
                let mut value = range.keep(held.unwrap_or(slider.min));
                ui.spacing_mut().slider_width =
                    (ui.available_width() - VALUE_ROOM).clamp(SLIDER_WIDTH.0, SLIDER_WIDTH.1);
                let mut track =
                    egui::Slider::new(&mut value, slider.min..=slider.max).show_value(false);
                if let Some(step) = slider.step {
                    track = track.step_by(step).max_decimals(range.decimals());
                }
                let response = ui.add_enabled(held.is_some(), track);
                if let Some(held) = held {
                    ui.label(shown(&StateValue::Number(held)));
                }
                (response.changed().then_some(value), response.rect)
            })
            .inner;
        if let Some(value) = moved {
            self.set(&slider.value, StateValue::Number(range.keep(value)));
        }
        rect
    }

    /// A number: its value in a box the person drags left or right, or clicks to type into, within its range and on
    /// its step; the step is also how much a drag of one point changes it, 1 without one. A number typed counts once
    /// Enter is pressed or the box is left: egui would otherwise take each keystroke's number, as "1" on the way to
    /// "15", which the range and the step then change, and egui drops the text typed once its value is changed.
    fn number(&mut self, ui: &mut egui::Ui, number: &Number) -> egui::Rect {
        let held = self.number_of(&number.value);
        let range = Range {
            min: number.min,
            max: number.max,
            step: number.step,
        };
        let (moved, rect) = ui
            .horizontal(|ui| {
                if let Some(label) = &number.label {
                    ui.label(cut(label, SHOWN_LABEL_CHARS));
                }
                // Within the range already, as egui would otherwise bring it there and take that for a change.
                let mut value = range.clamp(held.unwrap_or(0.0));
                let drag = egui::DragValue::new(&mut value)
                    .speed(number.step.unwrap_or(1.0))
                    .update_while_editing(false)
                    .range(
                        number.min.unwrap_or(f64::NEG_INFINITY)
                            ..=number.max.unwrap_or(f64::INFINITY),
                    );
                let response = ui.add_enabled(held.is_some(), drag);
                (response.changed().then_some(value), response.rect)
            })
            .inner;
        if let Some(value) = moved {
            self.set(&number.value, StateValue::Number(range.keep(value)));
        }
        rect
    }

    /// A field: a box the person types text into, of one line or several, whose value follows the text as it is
    /// typed. The board takes no text past the caps of its state, and the box shows what the board took.
    fn field(&mut self, ui: &mut egui::Ui, item: &Id, field: &Field) -> egui::Rect {
        if let Some(label) = &field.label {
            ui.label(cut(label, SHOWN_LABEL_CHARS));
        }
        let held = match self.value(&field.value) {
            Some(StateValue::Text(text)) => Some(text.clone()),
            _ => None,
        };
        let enabled = held.is_some();
        let mut text = held.unwrap_or_default();
        let lines = field.lines.unwrap_or(1).max(1);
        let mut edit = if lines > 1 {
            egui::TextEdit::multiline(&mut text).desired_rows(lines as usize)
        } else {
            egui::TextEdit::singleline(&mut text)
        }
        .id(self.salt.with(("field", item.as_str())))
        .desired_width(f32::INFINITY);
        if let Some(placeholder) = &field.placeholder {
            edit = edit.hint_text(cut(placeholder, SHOWN_LABEL_CHARS).into_owned());
        }
        let response = ui.add_enabled(enabled, edit);
        if response.changed() {
            self.set(&field.value, StateValue::Text(text));
        }
        response.rect
    }
}

/// The range a slider or a number keeps to: its ends, each finite where it has one, and the step its values keep to,
/// counted from `min`, or from 0 without one.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Range {
    min: Option<f64>,
    max: Option<f64>,
    step: Option<f64>,
}

impl Range {
    /// `value` brought within the ends.
    fn clamp(self, value: f64) -> f64 {
        let value = self.min.map_or(value, |min| value.max(min));
        self.max.map_or(value, |max| value.min(max))
    }

    /// The decimals a value on the step keeps: as many as the step and the value it counts from are written with,
    /// so that a step of 0.1 gives 0.3 and not 0.30000000000000004.
    fn decimals(self) -> usize {
        decimals(self.step.unwrap_or(1.0)).max(decimals(self.min.unwrap_or(0.0)))
    }

    /// `value` within the ends and on the step: the step nearest to it, or the last within the ends where that is
    /// past them, which a range whose length is no whole number of steps has. A value with no step is only brought
    /// within the ends.
    fn keep(self, value: f64) -> f64 {
        let value = self.clamp(value);
        let Some(step) = self.step.filter(|step| step.is_finite() && *step > 0.0) else {
            return value;
        };
        let from = self.min.unwrap_or(0.0);
        let mut steps = ((value - from) / step).round();
        if let Some(max) = self.max {
            steps = steps.min(self.last_step(from, step, max));
        }
        if self.min.is_none() {
            // Counted from 0, a step may fall below no end; one within the range is all that is asked.
            return egui::emath::round_to_decimals(from + steps * step, self.decimals());
        }
        let on_step = egui::emath::round_to_decimals(from + steps.max(0.0) * step, self.decimals());
        self.clamp(on_step)
    }

    /// How many steps of `step` from `from` the last one within `max` is: the whole number nearest to the range's
    /// length in steps, or one fewer where that one ends past `max`. The nearest and not the whole number below, as
    /// floats put a length of whole steps a hair under it: 0.3 is 2.9999999999999996 steps of 0.1.
    fn last_step(self, from: f64, step: f64, max: f64) -> f64 {
        let last = ((max - from) / step).round();
        if egui::emath::round_to_decimals(from + last * step, self.decimals()) > max {
            last - 1.0
        } else {
            last
        }
    }
}

/// How many decimals `value` is written with, as Rust writes a float at its shortest, at most [`MOST_DECIMALS`].
fn decimals(value: f64) -> usize {
    value
        .to_string()
        .split_once('.')
        .map_or(0, |(_, after)| after.len())
        .min(MOST_DECIMALS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(min: Option<f64>, max: Option<f64>, step: Option<f64>) -> Range {
        Range { min, max, step }
    }

    #[test]
    fn a_value_is_kept_within_its_range_on_its_step_counted_from_min() {
        let slider = range(Some(40.0), Some(200.0), Some(5.0));
        assert_eq!(slider.keep(47.3), 45.0);
        assert_eq!(slider.keep(48.0), 50.0);
        assert_eq!(slider.keep(-10.0), 40.0);
        assert_eq!(slider.keep(1e9), 200.0);
        // A range of no whole number of steps keeps to the last step within it.
        let uneven = range(Some(0.0), Some(10.0), Some(4.0));
        assert_eq!(uneven.keep(10.0), 8.0);
        assert_eq!(uneven.keep(9.9), 8.0);
        // Counted from `min`, not from 0.
        assert_eq!(range(Some(1.0), Some(9.0), Some(2.0)).keep(4.2), 5.0);
        // A step of a tenth gives tenths.
        let tenths = range(Some(0.0), Some(1.0), Some(0.1));
        assert_eq!(tenths.keep(0.29), 0.3);
        assert_eq!(tenths.keep(0.7000000001), 0.7);
        assert_eq!(tenths.decimals(), 1);
        // A range of whole steps that floats put a hair under them still reaches its end: 0.3 is
        // 2.9999999999999996 steps of 0.1, and 0.7 - 0.1 as many of 0.2.
        let short = range(Some(0.0), Some(0.3), Some(0.1));
        assert_eq!(short.keep(0.3), 0.3);
        assert_eq!(short.keep(5.0), 0.3);
        assert_eq!(range(Some(0.1), Some(0.7), Some(0.2)).keep(0.7), 0.7);
        assert_eq!(range(None, Some(0.7), Some(0.1)).keep(0.7), 0.7);
        // A number without a `min` counts its steps from 0, and one without a step is only kept within its ends.
        assert_eq!(range(None, Some(10.0), Some(0.5)).keep(-3.3), -3.5);
        assert_eq!(range(None, None, None).keep(-3.3), -3.3);
        assert_eq!(range(Some(0.0), None, None).keep(-3.3), 0.0);
        assert_eq!(decimals(0.25), 2);
        assert_eq!(decimals(40.0), 0);
        assert_eq!(decimals(1e-30), MOST_DECIMALS);
    }

    #[test]
    fn a_value_kept_within_its_range_is_one_egui_keeps_as_it_is() {
        // egui brings a slider's value within its range and onto its step before the person moves it, and a value
        // it changed so would be taken for the person's change: the value given it is one it leaves as it is.
        for (min, max, step, value) in [
            (40.0, 200.0, Some(5.0), 47.3),
            (0.0, 1.0, Some(0.1), 0.3),
            (0.0, 10.0, Some(4.0), 10.0),
            (-1.0, 1.0, None, 0.123_456_789),
            (0.0, 100.0, Some(25.0), 160.0),
            (0.0, 0.3, Some(0.1), 0.3),
            (0.1, 0.7, Some(0.2), 0.7),
            (0.0, 0.35, Some(0.05), 0.35),
        ] {
            let kept = range(Some(min), Some(max), step);
            let mut shown = kept.keep(value);
            let ctx = egui::Context::default();
            let mut changed = false;
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let mut track = egui::Slider::new(&mut shown, min..=max).show_value(false);
                if let Some(step) = step {
                    track = track.step_by(step).max_decimals(kept.decimals());
                }
                changed = ui.add(track).changed();
            });
            output.drop_without_applying_deltas();
            assert!(
                !changed,
                "{value} on {min}..={max} by {step:?} shown as {shown}"
            );
        }
    }
}
