//! A board's state: named values, each a number, true or false, or text ([`StateValue`]). A board's document
//! declares each name with its starting value, whose type the name keeps; the agent reads the values with
//! `state_get` and sets them with `state_set`, and the person's controls are to change them as well. Values are not
//! revisions: the canvas keeps them on disk beside a board's revisions, and an apply keeps the value of each name the
//! document still declares with a starting value of the same type, unless it is told to start again.

use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

use crate::{
    Code, Failure, Id, IdError, MAX_STATE_BYTES, MAX_STATE_NAMES, MAX_STATE_TEXT_BYTES, Problem,
};

/// A board's state, or the starting values its document declares: each name with its value, in the order of the
/// names. On the wire an object, `{"bpm": 90, "key": "Am"}`, which gives a name once and at most
/// [`MAX_STATE_NAMES`] names.
pub type State = BTreeMap<Id, StateValue>;

/// One value of a board's state. On the wire it is a plain JSON scalar: `90`, `0.5`, `true`, `"Am"`. `null` is no
/// value: a name is declared with its starting value, and taken away by declaring it no more.
#[derive(Debug, Clone, PartialEq)]
pub enum StateValue {
    /// A number, never NaN nor infinite. A whole number within 2^53 is written as one, `90` and never `90.0`, so
    /// that it reads back as it was written; any other number is read as the nearest 64-bit float.
    Number(f64),
    /// `true` or `false`.
    Bool(bool),
    /// Text, at most [`MAX_STATE_TEXT_BYTES`] of UTF-8.
    Text(String),
}

/// The type of a [`StateValue`]. A name keeps the type of the starting value its document declares: a value of
/// another type is refused, and a document that declares the name with a starting value of another type starts it
/// again from that.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StateType {
    /// A number.
    Number,
    /// `true` or `false`.
    Bool,
    /// Text.
    Text,
}

impl StateType {
    /// Every type, in the order the protocol page lists them.
    pub const ALL: [Self; 3] = [Self::Number, Self::Bool, Self::Text];

    /// The type's name, as `describe` lists it: `number`, `bool` or `text`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Number => "number",
            Self::Bool => "bool",
            Self::Text => "text",
        }
    }

    /// A value of the type, as a message says it: `a number`, `true or false`, `text`.
    pub fn a_value(self) -> &'static str {
        match self {
            Self::Number => "a number",
            Self::Bool => "true or false",
            Self::Text => "text",
        }
    }
}

impl StateValue {
    /// The value's type.
    pub fn type_of(&self) -> StateType {
        match self {
            Self::Number(_) => StateType::Number,
            Self::Bool(_) => StateType::Bool,
            Self::Text(_) => StateType::Text,
        }
    }

    /// Whether the value keeps the caps of a value given to the name `name`: a number is finite, as one read from
    /// JSON always is, and a text holds at most [`MAX_STATE_TEXT_BYTES`].
    pub fn check(&self, name: &str) -> Result<(), Failure> {
        match self {
            Self::Number(number) if !number.is_finite() => Err(Failure::new(
                Code::BadDocument,
                format!("the number of `{name}` is not finite"),
                "give a number as JSON writes one: never NaN nor infinite",
            )),
            Self::Text(text) if text.len() > MAX_STATE_TEXT_BYTES => Err(Failure::new(
                Code::TooLarge,
                format!(
                    "the text of `{name}` holds {} bytes, past the cap of {MAX_STATE_TEXT_BYTES}",
                    text.len()
                ),
                "keep a value of a board's state short, such as a key or a name: a long text is an item's content",
            )),
            _ => Ok(()),
        }
    }

    /// Reads the value given to the name `name` from its JSON, for a side that reads a document or a call's values
    /// one value at a time, so that a value of no state type is a problem of its own: `null`, an array and an
    /// object are refused with [`Code::BadDocument`], and so is a number past what a 64-bit float holds.
    pub fn read(name: &str, json: &RawValue) -> Result<Self, Failure> {
        serde_json::from_str(json.get()).map_err(|_| {
            let what = match json.get().trim_start().bytes().next() {
                Some(b'n') => "null",
                Some(b'[') => "an array",
                Some(b'{') => "an object",
                _ => "a number past what a 64-bit float holds",
            };
            Failure::new(
                Code::BadDocument,
                format!(
                    "`{name}` is {what}, and a value of a board's state is a number, true or false, or a string"
                ),
                format!("give `{name}` a number, true or false, or a string"),
            )
        })
    }
}

/// `number` as a whole number, when it is one within 2^53, past which a 64-bit float no longer holds every whole
/// number, so that it is written as one.
fn whole(number: f64) -> Option<i64> {
    /// 2^53.
    const EXACT: f64 = 9_007_199_254_740_992.0;
    // A whole number within 2^53 converts exactly.
    (number.fract() == 0.0 && number.abs() < EXACT).then_some(number as i64)
}

impl Serialize for StateValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Number(number) => match whole(*number) {
                Some(whole) => serializer.serialize_i64(whole),
                None => serializer.serialize_f64(*number),
            },
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Text(text) => serializer.serialize_str(text),
        }
    }
}

/// Read by what the value is, with no copy first, as a call may carry many.
impl<'de> Deserialize<'de> for StateValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ValueVisitor;

        impl Visitor<'_> for ValueVisitor {
            type Value = StateValue;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a value of a board's state: a number, true or false, or a string")
            }

            fn visit_bool<E: de::Error>(self, value: bool) -> Result<StateValue, E> {
                Ok(StateValue::Bool(value))
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<StateValue, E> {
                Ok(StateValue::Number(value as f64))
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<StateValue, E> {
                Ok(StateValue::Number(value as f64))
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<StateValue, E> {
                if value.is_finite() {
                    Ok(StateValue::Number(value))
                } else {
                    Err(E::custom("a number of a board's state is finite"))
                }
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<StateValue, E> {
                Ok(StateValue::Text(value.to_owned()))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<StateValue, E> {
                Ok(StateValue::Text(value))
            }
        }

        deserializer.deserialize_any(ValueVisitor)
    }
}

/// Reads an object of names, each with its value: a document's `state`, a patch's `state` change, a `state_set`'s
/// values. A name given twice is refused rather than read as its last value, so that what a call says is never in
/// doubt, and reading stops at the first name past [`MAX_STATE_NAMES`], as a board holds no more.
pub(crate) fn names<'de, D, V>(deserializer: D) -> Result<BTreeMap<Id, V>, D::Error>
where
    D: Deserializer<'de>,
    V: Deserialize<'de>,
{
    struct Names<V>(PhantomData<V>);

    impl<'de, V: Deserialize<'de>> Visitor<'de> for Names<V> {
        type Value = BTreeMap<Id, V>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an object of names, each with its value")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut names = BTreeMap::new();
            while let Some(name) = map.next_key::<Id>()? {
                if names.len() == MAX_STATE_NAMES {
                    return Err(de::Error::custom(too_many_names().message));
                }
                if names.contains_key(&name) {
                    return Err(de::Error::custom(format!(
                        "the name `{name}` is given twice"
                    )));
                }
                let value = map.next_value()?;
                names.insert(name, value);
            }
            Ok(names)
        }
    }

    deserializer.deserialize_map(Names(PhantomData))
}

/// Reads a document's `state` as [`names`] reads it, with `null` read as no state, as a document's `title` and
/// `layout` read `null` as none given.
pub(crate) fn names_or_none<'de, D: Deserializer<'de>>(deserializer: D) -> Result<State, D::Error> {
    /// A state that reads as [`names`] reads it.
    struct Named(State);

    impl<'de> Deserialize<'de> for Named {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            names(deserializer).map(Named)
        }
    }

    Ok(Option::<Named>::deserialize(deserializer)?
        .map(|Named(state)| state)
        .unwrap_or_default())
}

/// Reads the names a `state_get` asks for, a list of ids, and stops at the first past [`MAX_STATE_NAMES`], as a board
/// declares no more, so that a long list costs no more than reading it.
pub(crate) fn asked_names<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Id>, D::Error> {
    struct Asked;

    impl<'de> Visitor<'de> for Asked {
        type Value = Vec<Id>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a list of names")
        }

        fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut names = Vec::new();
            while let Some(name) = seq.next_element::<Id>()? {
                if names.len() == MAX_STATE_NAMES {
                    return Err(de::Error::custom(too_many_asked().message));
                }
                names.push(name);
            }
            Ok(names)
        }
    }

    deserializer.deserialize_seq(Asked)
}

/// The failure for a state of more names than [`MAX_STATE_NAMES`], where reading stopped.
fn too_many_names() -> Failure {
    Failure::new(
        Code::TooLarge,
        format!("a board's state holds at most {MAX_STATE_NAMES} names"),
        format!("declare at most {MAX_STATE_NAMES} names on one board"),
    )
}

/// The failure for a `state_get` that asks for more names than [`MAX_STATE_NAMES`], where reading stopped.
fn too_many_asked() -> Failure {
    Failure::new(
        Code::TooLarge,
        format!(
            "a `state_get` asks for at most {MAX_STATE_NAMES} names, as many as a board's state holds"
        ),
        "ask for fewer names at once, or for none, which reads every value",
    )
}

/// The failure for a read that stopped where a state, or the names a `state_get` asks for, passed
/// [`MAX_STATE_NAMES`], when `error` is that.
pub(crate) fn names_cap_failure(error: &serde_json::Error) -> Option<Failure> {
    let message = error.to_string();
    [too_many_names(), too_many_asked()]
        .into_iter()
        .find(|failure| message.starts_with(&failure.message))
        .map(|failure| Failure { message, ..failure })
}

/// The bytes of text that `values`, values of a board's state, hold together: the UTF-8 of each text value, added up;
/// numbers and true or false do not count.
fn state_text_len<'v>(values: impl IntoIterator<Item = &'v StateValue>) -> usize {
    values
        .into_iter()
        .map(|value| match value {
            StateValue::Text(text) => text.len(),
            StateValue::Number(_) | StateValue::Bool(_) => 0,
        })
        .sum()
}

/// Whether `values`, the starting values of a board or its values now, keep to [`MAX_STATE_BYTES`] of text together:
/// the UTF-8 of each text value, added up, as numbers and true or false do not count. `whose` says whose they are,
/// with its verb, for the message, such as "the document's starting values hold" or "the values of board `song`
/// would hold".
pub fn check_state_len<'v>(
    whose: &str,
    values: impl IntoIterator<Item = &'v StateValue>,
) -> Result<(), Failure> {
    let len = state_text_len(values);
    if len <= MAX_STATE_BYTES {
        return Ok(());
    }
    Err(Failure::new(
        Code::TooLarge,
        format!(
            "{whose} {len} bytes of text together, past the cap of {MAX_STATE_BYTES} for a board's state"
        ),
        "keep a board's state to settings such as keys and names: a long text is an item's content",
    ))
}

/// Every problem of a document's `state`, each with its place, in the order of its names: their number, past
/// [`MAX_STATE_NAMES`] of which none is checked; a name that is not an id, at `state`; each starting value, as the
/// side that checks it read it, and its caps, at `state.<name>`; and, last, the text of the starting values without
/// a problem of their own, past [`MAX_STATE_BYTES`] together ([`check_state_len`]), at `state`. They come after the
/// problems that [`document_problems`](crate::document_problems) finds, and after a layout that does not read, so
/// that the canvas and the command line find the same problems in the same order.
///
/// `state` gives each name as it is written with its starting value, or the failure that says why that does not read
/// as one, in the order of the names, as a [`State`] holds them.
pub fn state_problems<'s>(
    state: impl ExactSizeIterator<Item = (&'s str, Result<&'s StateValue, &'s Failure>)>,
) -> Vec<Problem> {
    if state.len() > MAX_STATE_NAMES {
        // None of so many is read: the board would take none of them.
        return vec![Problem::new(
            "state",
            None,
            Failure::new(
                Code::TooLarge,
                format!(
                    "the document declares {} names, past the {MAX_STATE_NAMES} a board's state holds",
                    state.len()
                ),
                format!("declare at most {MAX_STATE_NAMES} names on one board"),
            ),
        )];
    }
    let mut problems = Vec::new();
    let mut fine = Vec::new();
    for (name, value) in state {
        if let Err(error) = Id::new(name) {
            problems.push(Problem::new("state", None, bad_name(name, &error)));
            continue;
        }
        let at = format!("state.{name}");
        let failure = match value {
            Err(failure) => Some(failure.clone()),
            Ok(value) => value.check(name).err(),
        };
        match (failure, value) {
            (Some(failure), _) => problems.push(Problem::new(at, None, failure)),
            (None, Ok(value)) => fine.push(value),
            (None, Err(_)) => {}
        }
    }
    if let Err(failure) = check_state_len("the document's starting values hold", fine) {
        problems.push(Problem::new("state", None, failure));
    }
    problems
}

/// The failure for a name of a board's state that is not an id.
fn bad_name(name: &str, error: &IdError) -> Failure {
    Failure::new(
        Code::BadId,
        format!("the name `{name}` in `state` is not an id: {error}"),
        format!(
            "name each value of a board's state with 1 to {} ASCII letters, digits, `-` and `_`, starting with a \
             letter or a digit",
            Id::MAX_LEN
        ),
    )
}

/// The problem of a patch's `state` change, or none: it names a value, and each starting value it gives keeps its
/// caps. Whether the board holds the names it leaves declared, the canvas checks against the board.
pub fn check_state_change(names: &BTreeMap<Id, Option<StateValue>>) -> Result<(), Failure> {
    if names.is_empty() {
        return Err(Failure::new(
            Code::BadDocument,
            "the `state` change names no value",
            "give it one or more names, each with its starting value, or with null to declare the name no more",
        ));
    }
    for (name, value) in names {
        if let Some(value) = value {
            value.check(name.as_str())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn id(name: &str) -> Id {
        Id::new(name).unwrap()
    }

    /// Reads `json` as an object of names, as a call's `state` or `values` are read.
    fn read_names(json: &str) -> Result<State, serde_json::Error> {
        let mut deserializer = serde_json::Deserializer::from_str(json);
        names(&mut deserializer)
    }

    #[test]
    fn a_value_is_a_plain_json_scalar_and_a_whole_number_reads_back_as_it_was_written() {
        for (json, value) in [
            ("90", StateValue::Number(90.0)),
            ("-3", StateValue::Number(-3.0)),
            ("0.5", StateValue::Number(0.5)),
            ("true", StateValue::Bool(true)),
            ("false", StateValue::Bool(false)),
            ("\"Am\"", StateValue::Text("Am".to_owned())),
            ("\"\"", StateValue::Text(String::new())),
        ] {
            assert_eq!(serde_json::from_str::<StateValue>(json).unwrap(), value);
            assert_eq!(serde_json::to_string(&value).unwrap(), json, "{json}");
            assert_eq!(
                serde_json::from_value::<StateValue>(serde_json::from_str(json).unwrap()).unwrap(),
                value
            );
        }
        // A whole number written with a point is the same number, and is written without it.
        assert_eq!(
            serde_json::to_string(&serde_json::from_str::<StateValue>("90.0").unwrap()).unwrap(),
            "90"
        );
        // Past 2^53 a float no longer holds every whole number: it is written as a float.
        let past = serde_json::from_str::<StateValue>("9007199254740993").unwrap();
        assert_eq!(past, StateValue::Number(9_007_199_254_740_992.0));
        assert_eq!(serde_json::to_string(&past).unwrap(), "9007199254740992.0");
        assert_eq!(
            serde_json::to_string(&StateValue::Number(9_007_199_254_740_991.0)).unwrap(),
            "9007199254740991"
        );
        assert_eq!(
            StateType::ALL.map(StateType::name),
            ["number", "bool", "text"]
        );
        assert_eq!(StateValue::Bool(true).type_of(), StateType::Bool);
    }

    #[test]
    fn null_an_array_an_object_and_a_number_past_a_float_are_no_value() {
        for json in ["null", "[1]", "{\"a\": 1}", "1e400"] {
            assert!(serde_json::from_str::<StateValue>(json).is_err(), "{json}");
        }
        let raw = |json: &str| RawValue::from_string(json.to_owned()).unwrap();
        for (json, says) in [
            ("null", "`bpm` is null"),
            ("[90]", "`bpm` is an array"),
            ("{\"value\": 90}", "`bpm` is an object"),
            ("1e400", "`bpm` is a number past"),
        ] {
            let failure = StateValue::read("bpm", &raw(json)).unwrap_err();
            assert_eq!(failure.code, Code::BadDocument, "{json}");
            assert!(failure.message.starts_with(says), "{}", failure.message);
            assert!(failure.hint.contains("`bpm`"), "{}", failure.hint);
        }
        assert_eq!(
            StateValue::read("bpm", &raw("90")).unwrap(),
            StateValue::Number(90.0)
        );
    }

    #[test]
    fn a_value_keeps_its_caps() {
        let most = StateValue::Text("w".repeat(MAX_STATE_TEXT_BYTES));
        assert!(most.check("key").is_ok());
        let past = StateValue::Text("w".repeat(MAX_STATE_TEXT_BYTES + 1));
        let failure = past.check("key").unwrap_err();
        assert_eq!(failure.code, Code::TooLarge);
        assert_eq!(
            failure.message,
            format!(
                "the text of `key` holds {} bytes, past the cap of {MAX_STATE_TEXT_BYTES}",
                MAX_STATE_TEXT_BYTES + 1
            )
        );
        assert_eq!(
            StateValue::Number(f64::NAN).check("bpm").unwrap_err().code,
            Code::BadDocument
        );
        assert!(StateValue::Number(f64::MAX).check("bpm").is_ok());
    }

    #[test]
    fn names_are_ids_each_given_once_and_reading_stops_past_the_cap() {
        let read = read_names(r#"{"key": "Am", "bpm": 90}"#).unwrap();
        assert_eq!(
            read.keys().map(Id::as_str).collect::<Vec<_>>(),
            ["bpm", "key"],
            "in the order of the names"
        );
        let twice = read_names(r#"{"bpm": 90, "bpm": 120}"#).unwrap_err();
        assert!(
            twice.to_string().contains("the name `bpm` is given twice"),
            "{twice}"
        );
        assert!(read_names(r#"{"a b": 1}"#).is_err());
        assert!(read_names(r#"{"bpm": null}"#).is_err());
        assert!(read_names("[]").is_err());

        let object = |count: usize| {
            let entries: Vec<String> = (0..count).map(|n| format!("\"n{n}\": {n}")).collect();
            format!("{{{}}}", entries.join(", "))
        };
        assert_eq!(
            read_names(&object(MAX_STATE_NAMES)).unwrap().len(),
            MAX_STATE_NAMES
        );
        let past = read_names(&object(MAX_STATE_NAMES + 1)).unwrap_err();
        let failure = names_cap_failure(&past).expect("the cap's failure");
        assert_eq!(failure.code, Code::TooLarge);
        assert!(
            failure.message.starts_with(&format!(
                "a board's state holds at most {MAX_STATE_NAMES} names"
            )),
            "{}",
            failure.message
        );
        assert_eq!(names_cap_failure(&twice), None);
    }

    /// A problem as a test compares it: its place and its code.
    fn places(problems: &[Problem]) -> Vec<(&str, Code)> {
        problems
            .iter()
            .map(|problem| (problem.at.as_str(), problem.code))
            .collect()
    }

    #[test]
    fn a_documents_state_is_checked_name_by_name_in_the_order_of_its_names() {
        let unread = Failure::new(Code::BadDocument, "`mode` is null", "give it a value");
        let long = StateValue::Text("w".repeat(MAX_STATE_TEXT_BYTES + 1));
        let fine = StateValue::Number(90.0);
        let entries: Vec<(&str, Result<&StateValue, &Failure>)> = vec![
            ("a b", Ok(&fine)),
            ("bpm", Ok(&fine)),
            ("key", Ok(&long)),
            ("mode", Err(&unread)),
        ];

        let problems = state_problems(entries.into_iter());

        assert_eq!(
            places(&problems),
            [
                ("state", Code::BadId),
                ("state.key", Code::TooLarge),
                ("state.mode", Code::BadDocument)
            ]
        );
        assert!(
            problems[0]
                .message
                .starts_with("the name `a b` in `state` is not an id"),
            "{}",
            problems[0].message
        );
        assert_eq!(problems[2].message, "`mode` is null");
        assert!(problems.iter().all(|problem| problem.item.is_none()));

        let declared: State = BTreeMap::from([(id("bpm"), fine.clone())]);
        assert!(
            state_problems(
                declared
                    .iter()
                    .map(|(name, value)| (name.as_str(), Ok(value)))
            )
            .is_empty()
        );
    }

    #[test]
    fn a_documents_starting_values_hold_at_most_a_mebibyte_of_text_together_and_numbers_do_not_count()
     {
        let full = StateValue::Text("w".repeat(MAX_STATE_TEXT_BYTES));
        let count = MAX_STATE_BYTES / MAX_STATE_TEXT_BYTES;
        let names: Vec<String> = (0..=count).map(|n| format!("t{n:02}")).collect();
        let one = StateValue::Text("w".to_owned());
        let number = StateValue::Number(1.0);
        let long = StateValue::Text("w".repeat(MAX_STATE_TEXT_BYTES + 1));
        let checked = |last: &str, value: &StateValue| {
            let mut entries: Vec<(&str, Result<&StateValue, &Failure>)> = names[..count]
                .iter()
                .map(|name| (name.as_str(), Ok(&full)))
                .collect();
            entries.push((last, Ok(value)));
            state_problems(entries.into_iter())
        };

        let at_the_cap = checked("bpm", &number);
        let past = checked("key", &one);
        // A value past its own cap is told once, at its name, and not counted in the whole.
        let told_once = checked("key", &long);

        assert_eq!(
            state_text_len([&full, &number, &one]),
            MAX_STATE_TEXT_BYTES + 1
        );
        assert!(at_the_cap.is_empty(), "{at_the_cap:?}");
        assert_eq!(places(&past), [("state", Code::TooLarge)]);
        assert_eq!(
            past[0].message,
            format!(
                "the document's starting values hold {} bytes of text together, past the cap of {MAX_STATE_BYTES} \
                 for a board's state",
                MAX_STATE_BYTES + 1
            )
        );
        assert_eq!(places(&told_once), [("state.key", Code::TooLarge)]);
        assert!(check_state_len("the values hold", [&full]).is_ok());
    }

    #[test]
    fn a_document_of_too_many_names_checks_none_of_them() {
        let names: Vec<String> = (0..=MAX_STATE_NAMES)
            .map(|n| format!("bad name {n}"))
            .collect();
        let value = StateValue::Bool(true);

        let problems = state_problems(names.iter().map(|name| (name.as_str(), Ok(&value))));

        assert_eq!(places(&problems), [("state", Code::TooLarge)]);
        assert_eq!(
            problems[0].message,
            format!(
                "the document declares {} names, past the {MAX_STATE_NAMES} a board's state holds",
                MAX_STATE_NAMES + 1
            )
        );
    }

    #[test]
    fn a_state_change_names_a_value_and_its_starting_values_keep_their_caps() {
        let change =
            |entries: Vec<(&str, Option<StateValue>)>| -> BTreeMap<Id, Option<StateValue>> {
                entries
                    .into_iter()
                    .map(|(name, value)| (id(name), value))
                    .collect()
            };
        assert!(
            check_state_change(&change(vec![
                ("bpm", Some(StateValue::Number(120.0))),
                ("swing", None)
            ]))
            .is_ok()
        );
        assert_eq!(
            check_state_change(&change(vec![])).unwrap_err().code,
            Code::BadDocument
        );
        let long = StateValue::Text("w".repeat(MAX_STATE_TEXT_BYTES + 1));
        assert_eq!(
            check_state_change(&change(vec![("key", Some(long))]))
                .unwrap_err()
                .code,
            Code::TooLarge
        );
        let written = serde_json::to_value(change(vec![
            ("bpm", Some(StateValue::Number(120.0))),
            ("swing", None),
        ]))
        .unwrap();
        assert_eq!(written, json!({"bpm": 120, "swing": null}));
    }
}
