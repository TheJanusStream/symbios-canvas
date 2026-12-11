//! Controls: the kinds of item the person operates, placed by the layout as any item is (docs/plan.md, use 2). Each
//! shows a value of its board's state and changes it, in the frame the person touches it, without the agent, which
//! reads what the person set with `state_get`: a `button` counts its presses, a `toggle` flips true or false, a
//! `choice` picks one of its options, a `slider` and a `number` set a number within a range, and a `field` holds
//! text. A control travels in the call and the board holds it as it was put, with nothing in the canvas's store.
//!
//! The value a control names must be one its board's state declares, of the type the control shows ([`Shows`]): a
//! document is checked as a whole ([`control_problems`]), and a change to a board meets it as the changes before it
//! left it.

use std::fmt;

use serde::de::{self, Deserializer, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};

use crate::{
    Code, Failure, Id, Item, MAX_STATE_TEXT_BYTES, Problem, StateType, StateValue, check_label,
};

/// A control, by its `kind`: as an item's content carries it, and as the board holds it, the same, so that
/// `board_get` gives it back as it was put.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Control {
    /// A button: each press adds 1 to the number it names.
    Button(Button),
    /// A box ticked or cleared: true or false.
    Toggle(Toggle),
    /// One of several options, side by side or one under another.
    Choice(Choice),
    /// A number moved between two ends.
    Slider(Slider),
    /// A number dragged or typed, within an optional range.
    Number(Number),
    /// Text typed, on one line or several.
    Field(Field),
}

/// A button the person presses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Button {
    /// The words on the button.
    pub label: String,
    /// The number of the board's state that each press adds 1 to: until a board's actions come, the agent sees each
    /// press as the count going up.
    pub value: Id,
}

/// A box the person ticks or clears.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Toggle {
    /// Words beside the box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The true or false of the board's state the box shows and sets.
    pub value: Id,
}

/// Options the person picks one of.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    /// Words above the options.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The number or text of the board's state, of the options' type: the option equal to it is picked, none when no
    /// option is, and the person's pick sets it.
    pub value: Id,
    /// The options, [`Choice::MOST_OPTIONS`] at most, all numbers or all texts, each value given once.
    pub options: Vec<ChoiceOption>,
    /// How the options are laid out; side by side when not given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<ChoiceStyle>,
}

impl Choice {
    /// The most options a choice has.
    pub const MOST_OPTIONS: usize = 100;

    /// The type its value must be: that of its options, which are all of one type once it is checked; text for a
    /// choice without options, which no check lets through.
    pub fn needs(&self) -> StateType {
        self.options
            .first()
            .map_or(StateType::Text, |option| option.value.type_of())
    }
}

/// One option of a choice: a number or a text, written as it is, or with the words shown for it as
/// `{"value": ..., "label": "..."}`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChoiceOption {
    /// What picking it sets the choice's value to.
    pub value: StateValue,
    /// The words shown for it; its value when it has none.
    pub label: Option<String>,
}

impl Serialize for ChoiceOption {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.label {
            None => self.value.serialize(serializer),
            Some(label) => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("value", &self.value)?;
                map.serialize_entry("label", label)?;
                map.end()
            }
        }
    }
}

/// What an option that does not read is told it is.
const AN_OPTION: &str = "an option: a number or a string, or an object with `value`, a number or a string, and \
                         `label`, the words shown for it";

impl<'de> Deserialize<'de> for ChoiceOption {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OptionVisitor;

        impl<'de> Visitor<'de> for OptionVisitor {
            type Value = ChoiceOption;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(AN_OPTION)
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<ChoiceOption, E> {
                Ok(plain(StateValue::Number(value as f64)))
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<ChoiceOption, E> {
                Ok(plain(StateValue::Number(value as f64)))
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<ChoiceOption, E> {
                Ok(plain(StateValue::Number(value)))
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<ChoiceOption, E> {
                Ok(plain(StateValue::Text(value.to_owned())))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<ChoiceOption, E> {
                Ok(plain(StateValue::Text(value)))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<ChoiceOption, A::Error> {
                let (mut value, mut label) = (None, None);
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "value" if value.is_none() => {
                            value = Some(map.next_value::<OptionValue>()?.0);
                        }
                        "label" if label.is_none() => label = Some(map.next_value::<String>()?),
                        "value" | "label" => {
                            return Err(de::Error::custom(format!("duplicate field `{key}`")));
                        }
                        _ => return Err(de::Error::unknown_field(&key, &["value", "label"])),
                    }
                }
                let value = value.ok_or_else(|| de::Error::missing_field("value"))?;
                Ok(ChoiceOption { value, label })
            }
        }

        deserializer.deserialize_any(OptionVisitor)
    }
}

/// An option without words of its own.
fn plain(value: StateValue) -> ChoiceOption {
    ChoiceOption { value, label: None }
}

/// The `value` of an option written as an object: a number or a string.
struct OptionValue(StateValue);

impl<'de> Deserialize<'de> for OptionValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match ChoiceOption::deserialize(deserializer)? {
            ChoiceOption { value, label: None } => Ok(Self(value)),
            ChoiceOption { label: Some(_), .. } => Err(de::Error::custom(
                "an option's `value` is a number or a string, not an object",
            )),
        }
    }
}

/// How a choice lays out its options.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChoiceStyle {
    /// Side by side, as buttons, one of them picked.
    Buttons,
    /// One under another, as radio buttons.
    List,
}

/// A slider the person moves between its two ends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Slider {
    /// Words beside the slider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The number of the board's state it shows within its range, without changing it, and a move sets.
    pub value: Id,
    /// Its lowest value, below `max`.
    #[serde(serialize_with = "write_number")]
    pub min: f64,
    /// Its highest value, above `min`.
    #[serde(serialize_with = "write_number")]
    pub max: f64,
    /// The step a move keeps to, counted from `min`; any value within the range when not given.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "write_some_number"
    )]
    pub step: Option<f64>,
}

/// A number the person drags or types.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Number {
    /// Words beside the number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The number of the board's state it shows within its range, without changing it, and a drag or a number typed
    /// sets.
    pub value: Id,
    /// Its lowest value; none when not given.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "write_some_number"
    )]
    pub min: Option<f64>,
    /// Its highest value; none when not given.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "write_some_number"
    )]
    pub max: Option<f64>,
    /// How far a point of drag moves it, and the step it keeps to, counted from `min`, or from 0 without one; 1 a
    /// point, and any value, when not given.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "write_some_number"
    )]
    pub step: Option<f64>,
}

/// Writes a number as a value of a board's state is written: a whole number within 2^53 as one, `40` and never
/// `40.0`, so that a control reads back as it was put.
fn write_number<S: Serializer>(number: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    StateValue::Number(*number).serialize(serializer)
}

/// Writes a number that is given as [`write_number`] writes it.
fn write_some_number<S: Serializer>(
    number: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match number {
        Some(number) => write_number(number, serializer),
        None => serializer.serialize_none(),
    }
}

/// A field the person types text into.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    /// Words above the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The text of the board's state it shows, which follows the text as the person types.
    pub value: Id,
    /// How many lines of text it shows, 1 to [`Field::MOST_LINES`]; one when not given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<u32>,
    /// Words shown faint in it while it is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
}

impl Field {
    /// The most lines a field shows.
    pub const MOST_LINES: u32 = 40;
}

impl Control {
    /// Every control's kind, as `kind` carries it.
    pub const KINDS: [&'static str; 6] =
        ["button", "toggle", "choice", "slider", "number", "field"];

    /// Its kind's name, as `kind` carries it.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Button(_) => "button",
            Self::Toggle(_) => "toggle",
            Self::Choice(_) => "choice",
            Self::Slider(_) => "slider",
            Self::Number(_) => "number",
            Self::Field(_) => "field",
        }
    }

    /// The value of its board's state it shows and changes.
    pub fn shows(&self) -> Shows<'_> {
        let (name, needs) = match self {
            Self::Button(button) => (&button.value, StateType::Number),
            Self::Toggle(toggle) => (&toggle.value, StateType::Bool),
            Self::Choice(choice) => (&choice.value, choice.needs()),
            Self::Slider(slider) => (&slider.value, StateType::Number),
            Self::Number(number) => (&number.value, StateType::Number),
            Self::Field(field) => (&field.value, StateType::Text),
        };
        Shows {
            kind: self.kind(),
            name,
            needs,
        }
    }

    /// Its words, each with what a failure calls it: its label, a field's placeholder and the labels of a choice's
    /// options.
    fn words(&self) -> Vec<(String, &str)> {
        let label = match self {
            Self::Button(button) => Some(button.label.as_str()),
            Self::Toggle(Toggle { label, .. })
            | Self::Choice(Choice { label, .. })
            | Self::Slider(Slider { label, .. })
            | Self::Number(Number { label, .. })
            | Self::Field(Field { label, .. }) => label.as_deref(),
        };
        let mut words: Vec<(String, &str)> = label
            .map(|label| ("label".to_owned(), label))
            .into_iter()
            .collect();
        match self {
            Self::Field(Field {
                placeholder: Some(placeholder),
                ..
            }) => words.push(("placeholder".to_owned(), placeholder)),
            Self::Choice(choice) => words.extend(choice.options.iter().enumerate().filter_map(
                |(index, option)| {
                    Some((
                        format!("label of option {}", index + 1),
                        option.label.as_deref()?,
                    ))
                },
            )),
            _ => {}
        }
        words
    }

    /// Whether its words keep to [`MAX_LABEL_BYTES`](crate::MAX_LABEL_BYTES), as an item's title and caption do: its
    /// label, a field's placeholder, and the labels of a choice's options.
    pub fn check_labels(&self) -> Result<(), Failure> {
        for (what, words) in self.words() {
            check_label(&what, words)?;
        }
        Ok(())
    }

    /// Whether the canvas can show it as it is: a choice of 1 to [`Choice::MOST_OPTIONS`] options, all numbers or all
    /// texts within a text value's cap, each value given once; a slider whose finite `min` is below its `max`; a
    /// number whose `min`, when it has both, is at most its `max`; a step above 0; and a field of 1 to
    /// [`Field::MOST_LINES`] lines. Whether its board's state declares its value, the board checks ([`Shows`]).
    pub fn check(&self) -> Result<(), Failure> {
        match self {
            Self::Button(_) | Self::Toggle(_) => Ok(()),
            Self::Choice(choice) => check_options(&choice.options),
            Self::Slider(slider) => {
                if !slider.min.is_finite() || !slider.max.is_finite() || slider.min >= slider.max {
                    return Err(Failure::new(
                        Code::BadContent,
                        format!(
                            "a slider's `min` is a number below its `max`, and this one goes from {} to {}",
                            slider.min, slider.max
                        ),
                        "give the slider a range, such as \"min\": 40, \"max\": 200",
                    ));
                }
                check_step("slider", slider.step)
            }
            Self::Number(number) => {
                for (end, given) in [("min", number.min), ("max", number.max)] {
                    if given.is_some_and(|given| !given.is_finite()) {
                        return Err(Failure::new(
                            Code::BadContent,
                            format!("a number's `{end}` is not finite"),
                            "give each end as JSON writes a number, or leave it out",
                        ));
                    }
                }
                if let (Some(min), Some(max)) = (number.min, number.max)
                    && min > max
                {
                    return Err(Failure::new(
                        Code::BadContent,
                        format!(
                            "a number's `min` is at most its `max`, and this one goes from {min} to {max}"
                        ),
                        "give the lower end as `min` and the higher as `max`, or leave one out",
                    ));
                }
                check_step("number", number.step)
            }
            Self::Field(field) => match field.lines {
                Some(lines) if !(1..=Field::MOST_LINES).contains(&lines) => Err(Failure::new(
                    Code::BadContent,
                    format!(
                        "a field shows 1 to {} `lines`, and this one {lines}",
                        Field::MOST_LINES
                    ),
                    "leave `lines` out for one line, or give a few for a field of several lines",
                )),
                _ => Ok(()),
            },
        }
    }
}

/// Whether a control's `step`, when it has one, is a finite number above 0.
fn check_step(kind: &str, step: Option<f64>) -> Result<(), Failure> {
    match step {
        Some(step) if !(step.is_finite() && step > 0.0) => Err(Failure::new(
            Code::BadContent,
            format!("a {kind}'s `step` is a number above 0, and this one's is {step}"),
            "give the step a move keeps to, such as 1 or 0.5, or leave it out for any value",
        )),
        _ => Ok(()),
    }
}

/// Whether a choice's options are 1 to [`Choice::MOST_OPTIONS`], all numbers or all texts, each a value of the
/// board's state could be, and each value given once.
fn check_options(options: &[ChoiceOption]) -> Result<(), Failure> {
    let hint = "give 1 to 100 options, all numbers or all strings, each once, such as [\"A\", \"B\", \"C\"]";
    if options.is_empty() {
        return Err(Failure::new(
            Code::BadContent,
            "a choice has no options",
            hint,
        ));
    }
    if options.len() > Choice::MOST_OPTIONS {
        return Err(Failure::new(
            Code::TooLarge,
            format!(
                "a choice has {} options, past the {} it takes",
                options.len(),
                Choice::MOST_OPTIONS
            ),
            "split the options over several choices, or let the person type in a field",
        ));
    }
    let first = options[0].value.type_of();
    for (index, option) in options.iter().enumerate() {
        let number = index + 1;
        let of = option.value.type_of();
        if of == StateType::Bool {
            return Err(Failure::new(
                Code::BadContent,
                format!(
                    "option {number} of the choice is true or false, and a choice's options are numbers or text"
                ),
                "show true or false with a toggle",
            ));
        }
        if of != first {
            return Err(Failure::new(
                Code::BadContent,
                format!(
                    "option {number} of the choice is {}, and option 1 is {}: a choice's options are all of one type",
                    of.a_value(),
                    first.a_value()
                ),
                hint,
            ));
        }
        match &option.value {
            StateValue::Number(value) if !value.is_finite() => {
                return Err(Failure::new(
                    Code::BadContent,
                    format!("option {number} of the choice is not finite"),
                    hint,
                ));
            }
            StateValue::Text(text) if text.len() > MAX_STATE_TEXT_BYTES => {
                return Err(Failure::new(
                    Code::TooLarge,
                    format!(
                        "option {number} of the choice holds {} bytes, past the {MAX_STATE_TEXT_BYTES} a text value \
                         holds",
                        text.len()
                    ),
                    "give the option a short value, and the words shown for it as its `label`",
                ));
            }
            _ => {}
        }
        if let Some(before) = options[..index]
            .iter()
            .position(|earlier| earlier.value == option.value)
        {
            return Err(Failure::new(
                Code::BadContent,
                format!(
                    "options {} and {number} of the choice are both {}",
                    before + 1,
                    shown(&option.value)
                ),
                hint,
            ));
        }
    }
    Ok(())
}

/// A value as a message or a control shows it: a whole number without a point, text as it is.
pub fn shown(value: &StateValue) -> String {
    match value {
        StateValue::Number(number)
            if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 =>
        {
            format!("{}", *number as i64)
        }
        StateValue::Number(number) => number.to_string(),
        StateValue::Bool(value) => value.to_string(),
        StateValue::Text(text) => text.clone(),
    }
}

/// The value of its board's state a control shows and changes: its name, and the type the control needs it to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shows<'a> {
    /// The control's kind, for what a failure says.
    pub kind: &'static str,
    /// The name of the value, which the board's state must declare.
    pub name: &'a Id,
    /// The type the value must be: a number for a button, a slider and a number, true or false for a toggle, text for
    /// a field, and for a choice the type of its options.
    pub needs: StateType,
}

impl Shows<'_> {
    /// Whether a board whose state declares the value with a starting value of the type `declared`, or does not
    /// declare it when that is `None`, can have this control: [`Code::NoSuchState`] for a value it does not declare,
    /// and [`Code::BadDocument`] for one of another type than the control shows.
    pub fn check(&self, declared: Option<StateType>) -> Result<(), Failure> {
        let Self { kind, name, needs } = *self;
        match declared {
            None => Err(Failure::new(
                Code::NoSuchState,
                format!(
                    "the {kind} control shows `{name}`, which the board's state does not declare"
                ),
                format!(
                    "declare `{name}` in the board's `state` with a starting value, {}, or show a value it declares",
                    needs.a_value()
                ),
            )),
            Some(declared) if declared != needs => Err(Failure::new(
                Code::BadDocument,
                format!(
                    "the {kind} control shows `{name}`, which is {}, and {}",
                    declared.a_value(),
                    self.shows_what()
                ),
                format!(
                    "show a value of that type, or declare `{name}` with a starting value of it: a name keeps the \
                     type of its starting value"
                ),
            )),
            Some(_) => Ok(()),
        }
    }

    /// What a control of its kind shows, as a failure says it.
    pub fn shows_what(&self) -> String {
        if self.kind == "choice" {
            format!(
                "this choice shows {}, as its options are",
                self.needs.a_value()
            )
        } else {
            format!("a {} control shows {}", self.kind, self.needs.a_value())
        }
    }
}

/// The problems of a document's controls with its state: each control's `value` must name a value the document's
/// `state` declares, of the type the control shows ([`Shows::check`]). `items` are the document's items that have no
/// problem of their own, each with its place among the document's items; `declared` gives the type of a name's
/// starting value, `None` for a name the state does not declare, and `Some(None)` for one it declares with a starting
/// value that does not read, which is a problem of its own already. Each problem is at `items[<index>].content.value`,
/// with the item's id. The canvas and the command line check a document with it after its other problems, so that both
/// tell the same problems in the same order.
pub fn control_problems<'a>(
    items: impl IntoIterator<Item = (usize, &'a Item)>,
    declared: impl Fn(&Id) -> Option<Option<StateType>>,
) -> Vec<Problem> {
    items
        .into_iter()
        .filter_map(|(index, item)| {
            let crate::Content::Control(control) = &item.content else {
                return None;
            };
            let shows = control.shows();
            let declared = match declared(shows.name) {
                None => None,
                Some(None) => return None,
                Some(Some(declared)) => Some(declared),
            };
            let failure = shows.check(declared).err()?;
            Some(Problem::new(
                format!("items[{index}].content.value"),
                Some(&item.id),
                failure,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{Content, State};

    fn id(name: &str) -> Id {
        Id::new(name).unwrap()
    }

    fn content(wire: serde_json::Value) -> Result<Content, String> {
        serde_json::from_value::<Content>(wire).map_err(|error| error.to_string())
    }

    /// Reads a control as an item's content carries it, and as a board holds it, and writes it back the same.
    fn round_trip(wire: serde_json::Value) -> Control {
        let Content::Control(control) = content(wire.clone()).unwrap() else {
            panic!("{wire} is no control");
        };
        assert_eq!(serde_json::to_value(&control).unwrap(), wire);
        assert_eq!(
            serde_json::to_value(Content::Control(control.clone())).unwrap(),
            wire
        );
        let held: crate::HeldContent = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(held, crate::HeldContent::Control(control.clone()));
        assert_eq!(serde_json::to_value(&held).unwrap(), wire);
        assert!(control.check().is_ok(), "{wire}");
        control
    }

    #[test]
    fn each_control_reads_and_writes_back_as_it_was_put_and_as_the_board_holds_it() {
        let button = round_trip(json!({"kind": "button", "label": "Start", "value": "presses"}));
        let toggle = round_trip(json!({"kind": "toggle", "value": "looped"}));
        round_trip(json!({"kind": "toggle", "label": "Loop", "value": "looped"}));
        let choice = round_trip(json!({
            "kind": "choice",
            "label": "Key",
            "value": "key",
            "options": ["Am", {"value": "C", "label": "C major"}],
            "style": "list"
        }));
        round_trip(json!({"kind": "choice", "value": "bars", "options": [4, 8, 16.5]}));
        let slider = round_trip(
            json!({"kind": "slider", "label": "Tempo", "value": "bpm", "min": 40, "max": 200, "step": 5}),
        );
        round_trip(json!({"kind": "slider", "value": "gain", "min": -1.5, "max": 1.5}));
        let number =
            round_trip(json!({"kind": "number", "value": "bars", "min": 1, "max": 64, "step": 1}));
        round_trip(json!({"kind": "number", "value": "bars"}));
        let field = round_trip(
            json!({"kind": "field", "label": "Notes", "value": "notes", "lines": 4, "placeholder": "say it"}),
        );
        round_trip(json!({"kind": "field", "value": "title"}));

        let kinds = [&button, &toggle, &choice, &slider, &number, &field].map(Control::kind);
        assert_eq!(kinds, Control::KINDS);
        let needs = [&button, &toggle, &choice, &slider, &number, &field]
            .map(|control| control.shows().needs);
        use StateType::{Bool, Number as Num, Text};
        assert_eq!(needs, [Num, Bool, Text, Num, Num, Text]);
        let Control::Choice(choice) = choice else {
            unreachable!()
        };
        assert_eq!(choice.options[1].label.as_deref(), Some("C major"));
        assert_eq!(choice.style, Some(ChoiceStyle::List));
    }

    #[test]
    fn a_control_without_what_it_needs_or_with_a_field_of_another_kind_does_not_read() {
        for (wrong, reason) in [
            (
                json!({"kind": "button", "value": "presses"}),
                "a button item needs `label`",
            ),
            (
                json!({"kind": "button", "label": "Go"}),
                "a button item needs `value`",
            ),
            (
                json!({"kind": "choice", "value": "key"}),
                "a choice item needs `options`",
            ),
            (
                json!({"kind": "slider", "value": "bpm", "max": 200}),
                "a slider item needs `min`",
            ),
            (
                json!({"kind": "slider", "value": "bpm", "min": 40}),
                "a slider item needs `max`",
            ),
            (
                json!({"kind": "toggle", "value": "on", "min": 0}),
                "a toggle item has no `min`; its fields are label, value",
            ),
            (
                json!({"kind": "button", "label": "Go", "value": "n", "hash": "4a7d1ed414474e40c3b2a19f0e5d6c7b"}),
                "has no `hash`",
            ),
            (
                json!({"kind": "choice", "value": "key", "options": [true]}),
                "an option",
            ),
            (
                json!({"kind": "choice", "value": "key", "options": [{"label": "A"}]}),
                "missing field `value`",
            ),
            (
                json!({"kind": "choice", "value": "key", "options": [{"value": "A", "colour": 1}]}),
                "colour",
            ),
            (
                json!({"kind": "choice", "value": "key", "options": ["A"], "style": "grid"}),
                "grid",
            ),
            (
                json!({"kind": "field", "value": "notes", "lines": -1}),
                "expected u32",
            ),
            (json!({"kind": "toggle", "value": "a/b"}), "not '/'"),
        ] {
            let error = content(wrong.clone()).unwrap_err();
            assert!(error.contains(reason), "{wrong}: {error}");
        }
    }

    #[test]
    fn a_control_that_cannot_be_shown_as_it_is_is_refused_with_the_reason() {
        let check = |wire: serde_json::Value| content(wire).unwrap().check();
        for (wrong, code, says) in [
            (
                json!({"kind": "choice", "value": "k", "options": []}),
                Code::BadContent,
                "no options",
            ),
            (
                json!({"kind": "choice", "value": "k", "options": ["A", 1]}),
                Code::BadContent,
                "all of one type",
            ),
            (
                json!({"kind": "choice", "value": "k", "options": ["A", "B", {"value": "A", "label": "again"}]}),
                Code::BadContent,
                "options 1 and 3",
            ),
            (
                json!({"kind": "choice", "value": "k", "options": [1, 1.0]}),
                Code::BadContent,
                "both 1",
            ),
            (
                json!({"kind": "slider", "value": "v", "min": 5, "max": 5}),
                Code::BadContent,
                "from 5 to 5",
            ),
            (
                json!({"kind": "slider", "value": "v", "min": 9, "max": 1}),
                Code::BadContent,
                "below its `max`",
            ),
            (
                json!({"kind": "slider", "value": "v", "min": 0, "max": 1, "step": 0}),
                Code::BadContent,
                "`step` is a number above 0",
            ),
            (
                json!({"kind": "number", "value": "v", "step": -2}),
                Code::BadContent,
                "this one's is -2",
            ),
            (
                json!({"kind": "number", "value": "v", "min": 3, "max": 2}),
                Code::BadContent,
                "at most its `max`",
            ),
            (
                json!({"kind": "field", "value": "v", "lines": 0}),
                Code::BadContent,
                "this one 0",
            ),
            (
                json!({"kind": "field", "value": "v", "lines": 41}),
                Code::BadContent,
                "1 to 40",
            ),
        ] {
            let failure = check(wrong.clone()).unwrap_err();
            assert_eq!(failure.code, code, "{wrong}");
            assert!(
                failure.message.contains(says),
                "{wrong}: {}",
                failure.message
            );
        }
        let many: Vec<u32> = (0..=100).collect();
        let failure = check(json!({"kind": "choice", "value": "k", "options": many})).unwrap_err();
        assert_eq!(failure.code, Code::TooLarge);
        assert!(check(json!({"kind": "number", "value": "v", "min": 2, "max": 2})).is_ok());
        assert!(check(json!({"kind": "field", "value": "v", "lines": 40})).is_ok());
        let long = "x".repeat(MAX_STATE_TEXT_BYTES + 1);
        let failure =
            check(json!({"kind": "choice", "value": "k", "options": [long]})).unwrap_err();
        assert_eq!(failure.code, Code::TooLarge);
        let bool_option = Control::Choice(Choice {
            label: None,
            value: id("k"),
            options: vec![plain(StateValue::Bool(true))],
            style: None,
        });
        assert!(
            bool_option
                .check()
                .unwrap_err()
                .message
                .contains("true or false")
        );
    }

    #[test]
    fn a_controls_words_keep_to_the_cap_of_a_label() {
        let long = "w".repeat(crate::MAX_LABEL_BYTES + 1);
        for (wire, what) in [
            (
                json!({"kind": "button", "label": long, "value": "n"}),
                "the label holds",
            ),
            (
                json!({"kind": "field", "value": "t", "placeholder": long}),
                "the placeholder holds",
            ),
            (
                json!({"kind": "choice", "value": "k", "options": ["A", {"value": "B", "label": long}]}),
                "the label of option 2 holds",
            ),
        ] {
            let item: Item = serde_json::from_value(json!({"id": "c", "content": wire})).unwrap();
            let failure = item.check_labels().unwrap_err();
            assert_eq!(failure.code, Code::TooLarge);
            assert!(failure.message.starts_with(what), "{}", failure.message);
        }
    }

    #[test]
    fn a_documents_controls_show_values_its_state_declares_of_their_type() {
        let items: Vec<Item> = [
            json!({"id": "go", "content": {"kind": "button", "label": "Go", "value": "presses"}}),
            json!({"id": "intro", "content": {"kind": "text", "text": "hi"}}),
            json!({"id": "loop", "content": {"kind": "toggle", "value": "bpm"}}),
            json!({"id": "key", "content": {"kind": "choice", "value": "key", "options": [1, 2]}}),
            json!({"id": "tempo", "content": {"kind": "slider", "value": "tempo", "min": 0, "max": 1}}),
            json!({"id": "odd", "content": {"kind": "field", "value": "odd"}}),
        ]
        .into_iter()
        .map(|item| serde_json::from_value(item).unwrap())
        .collect();
        let state = State::from([
            (id("presses"), StateValue::Number(0.0)),
            (id("bpm"), StateValue::Number(90.0)),
            (id("key"), StateValue::Text("Am".into())),
        ]);
        let declared = |name: &Id| {
            if name.as_str() == "odd" {
                Some(None)
            } else {
                state.get(name).map(|value| Some(value.type_of()))
            }
        };

        let problems = control_problems(items.iter().enumerate(), declared);

        let told: Vec<(&str, Option<&str>, Code)> = problems
            .iter()
            .map(|problem| {
                (
                    problem.at.as_str(),
                    problem.item.as_ref().map(Id::as_str),
                    problem.code,
                )
            })
            .collect();
        assert_eq!(
            told,
            [
                ("items[2].content.value", Some("loop"), Code::BadDocument),
                ("items[3].content.value", Some("key"), Code::BadDocument),
                ("items[4].content.value", Some("tempo"), Code::NoSuchState),
            ]
        );
        assert!(
            problems[0]
                .message
                .contains("which is a number, and a toggle control shows true or false"),
            "{}",
            problems[0].message
        );
        assert!(
            problems[1]
                .message
                .contains("this choice shows a number, as its options are"),
            "{}",
            problems[1].message
        );
        assert!(
            problems[2].message.contains("does not declare"),
            "{}",
            problems[2].message
        );
    }

    #[test]
    fn a_value_is_shown_as_a_person_reads_it() {
        assert_eq!(shown(&StateValue::Number(120.0)), "120");
        assert_eq!(shown(&StateValue::Number(-0.5)), "-0.5");
        assert_eq!(shown(&StateValue::Number(0.25)), "0.25");
        assert_eq!(shown(&StateValue::Text("Am".into())), "Am");
        assert_eq!(shown(&StateValue::Bool(true)), "true");
    }
}
