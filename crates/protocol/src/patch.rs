//! Patches: small changes to a board, applied in their order, together or not at all, as one revision
//! (`board_patch`).

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

use crate::{
    Code, Failure, Id, Item, MAX_PATCH_CHANGES, MAX_SMALL_LINE_BYTES, Node, StateValue, check_label,
};

/// One change of a `board_patch`: an object of one key, which names it.
///
/// ```json
/// {"put": {"id": "after", "caption": "0.26.2", "content": {"kind": "image", "hash": "0e7d91c4b2f35a6819e2d3c4b5a69788"}}}
/// {"remove": "times"}
/// {"set": {"item": "after", "caption": "0.26.3"}}
/// {"layout": {"row": [{"item": "before"}, {"item": "after"}]}}
/// {"title": "Before and after"}
/// {"state": {"bpm": 120, "swing": null}}
/// ```
///
/// `put`, `remove` and `layout` do what `item_put`, `item_remove` and `layout_set` do, and `title` what `board_new`
/// does to a board there is; `set` gives an item on the board new words, and leaves its content and its place as they
/// are; `state` declares names of the board's state, as a document's `state` does. Each change meets the board as the
/// changes before it left it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    /// Put an item: one of an id the board has replaces that item in its place, and a new one goes at the end.
    Put(Item),
    /// Remove the item of this id, and take it out of the layout with any row or column it leaves empty. One the
    /// board does not have is no failure.
    Remove(Id),
    /// Give an item on the board new words.
    Set(ItemSet),
    /// Set the board's layout, every item of which must be on the board; `null` goes back to the default, one column.
    Layout(Option<Node>),
    /// Set the title on the board's tab.
    Title(String),
    /// Declare names of the board's state, each with its starting value, or with `null` declare a name no more,
    /// which takes its value away. A name the board declares already keeps its value when the starting value is of
    /// its type, and starts again from the starting value when it is not; a new name starts from it. The board's
    /// state holds at most [`MAX_STATE_NAMES`](crate::MAX_STATE_NAMES) names after the change.
    State(#[serde(deserialize_with = "crate::state::names")] BTreeMap<Id, Option<StateValue>>),
}

impl Change {
    /// Every change's name, as its key writes it.
    pub const NAMES: [&'static str; 6] = ["put", "remove", "set", "layout", "title", "state"];

    /// The item the change is about, when it is about one: the item its problem is in.
    pub fn item(&self) -> Option<&Id> {
        match self {
            Self::Put(item) => Some(&item.id),
            Self::Remove(id) => Some(id),
            Self::Set(set) => Some(&set.item),
            Self::Layout(_) | Self::Title(_) | Self::State(_) => None,
        }
    }
}

/// What a `set` gives an item on the board: new words, each in place of the item's own, `null` taking one away; a
/// field left out stays as it is. The item keeps its content and its place.
///
/// ```json
/// {"item": "after", "caption": "0.26.3", "title": null}
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemSet {
    /// The item, which must be on the board.
    pub item: Id,
    /// The heading above the item: `Some(None)` takes it away, and `None` leaves it as it is.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "given"
    )]
    pub title: Option<Option<String>>,
    /// The line below the item, as `title` says.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "given"
    )]
    pub caption: Option<Option<String>>,
    /// The words that stand in for the item where it cannot be seen, as `title` says; the item must be an image.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "given"
    )]
    pub alt: Option<Option<String>>,
}

impl ItemSet {
    /// Whether it gives the item something, and each of its words keeps to
    /// [`MAX_LABEL_BYTES`](crate::MAX_LABEL_BYTES). That the board has the item, and that an item given `alt` is an
    /// image, the canvas checks against the board.
    pub fn check(&self) -> Result<(), Failure> {
        let words = [
            ("title", &self.title),
            ("caption", &self.caption),
            ("alt", &self.alt),
        ];
        if words.iter().all(|(_, given)| given.is_none()) {
            return Err(Failure::new(
                Code::BadDocument,
                format!("the `set` of the item `{}` gives it nothing", self.item),
                "give it one or more of `title`, `caption` and `alt`, each a string, or null to take it away",
            ));
        }
        for (what, given) in words {
            if let Some(Some(label)) = given {
                check_label(what, label)?;
            }
        }
        Ok(())
    }
}

/// A field that `null` gives as well as a string: read as `Some(None)` for `null`, so that it differs from the field
/// left out, which its default reads as `None`.
fn given<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

/// Whether the layouts one patch carries, `len` bytes of JSON together, are read at all: together they may hold as
/// much as the one layout of a `board_apply` ([`Node::check_text_len`]), so that a patch's layouts cost no more to
/// read than that one.
pub fn check_layouts_len(len: usize) -> Result<(), Failure> {
    if len <= MAX_SMALL_LINE_BYTES {
        return Ok(());
    }
    Err(Failure::new(
        Code::TooLarge,
        format!(
            "the layouts of the patch hold {len} bytes of JSON together, past the {MAX_SMALL_LINE_BYTES} a patch's \
             layouts may hold"
        ),
        "set the layout once, after the last change it needs: each layout replaces the one before",
    ))
}

/// The failure for a patch of more changes than [`MAX_PATCH_CHANGES`], where reading stopped.
pub(crate) fn too_many_changes() -> Failure {
    Failure::new(
        Code::TooLarge,
        format!("a patch carries at most {MAX_PATCH_CHANGES} changes"),
        "send the rest in a patch of their own, or the whole board in one `board_apply`",
    )
}

/// The failure for a read that stopped where a patch passed [`MAX_PATCH_CHANGES`], when `error` is that.
pub(crate) fn changes_cap_failure(error: &serde_json::Error) -> Option<Failure> {
    let message = error.to_string();
    Some(too_many_changes())
        .filter(|failure| message.starts_with(&failure.message))
        .map(|failure| Failure { message, ..failure })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Content, MAX_LABEL_BYTES, Part};
    use serde_json::{Value, json};

    fn id(name: &str) -> Id {
        Id::new(name).unwrap()
    }

    fn round_trip(change: &Change, wire: Value) {
        assert_eq!(serde_json::to_value(change).unwrap(), wire);
        assert_eq!(
            &serde_json::from_value::<Change>(wire.clone()).unwrap(),
            change
        );
        assert_eq!(
            &serde_json::from_str::<Change>(&wire.to_string()).unwrap(),
            change
        );
    }

    fn set(item: &str) -> ItemSet {
        ItemSet {
            item: id(item),
            title: None,
            caption: None,
            alt: None,
        }
    }

    #[test]
    fn every_change_is_an_object_of_one_key_that_names_it_and_reads_back_the_same() {
        let put = Item {
            id: id("intro"),
            title: None,
            caption: Some("Where we are".into()),
            content: Content::Text {
                text: "Two ways to go.".into(),
            },
        };
        round_trip(
            &Change::Put(put),
            json!({"put": {"id": "intro", "caption": "Where we are", "content": {"kind": "text", "text": "Two ways to go."}}}),
        );
        round_trip(&Change::Remove(id("times")), json!({"remove": "times"}));
        round_trip(
            &Change::Set(ItemSet {
                caption: Some(Some("0.26.3".into())),
                title: Some(None),
                ..set("after")
            }),
            json!({"set": {"item": "after", "title": null, "caption": "0.26.3"}}),
        );
        round_trip(
            &Change::Layout(Some(Node::new(Part::Row(vec![
                Node::new(Part::Item(id("before"))),
                Node::new(Part::Item(id("after"))),
            ])))),
            json!({"layout": {"row": [{"item": "before"}, {"item": "after"}]}}),
        );
        round_trip(&Change::Layout(None), json!({"layout": null}));
        round_trip(
            &Change::Title("Before and after".into()),
            json!({"title": "Before and after"}),
        );
        round_trip(
            &Change::State(BTreeMap::from([
                (id("bpm"), Some(StateValue::Number(120.0))),
                (id("key"), Some(StateValue::Text("Am".into()))),
                (id("swing"), None),
            ])),
            json!({"state": {"bpm": 120, "key": "Am", "swing": null}}),
        );
        for (change, name) in [
            json!({"put": {"id": "a", "content": {"kind": "text", "text": ""}}}),
            json!({"remove": "a"}),
            json!({"set": {"item": "a", "caption": "b"}}),
            json!({"layout": null}),
            json!({"title": "a"}),
            json!({"state": {"a": true}}),
        ]
        .iter()
        .zip(Change::NAMES)
        {
            assert!(change.get(name).is_some(), "{change} is not named {name}");
            serde_json::from_value::<Change>(change.clone()).unwrap();
        }
    }

    #[test]
    fn a_change_of_no_key_two_keys_or_an_unknown_one_does_not_read() {
        for wire in [
            json!({}),
            json!({"remove": "a", "title": "b"}),
            json!({"move": "a"}),
            json!("remove"),
            json!({"set": {"item": "a", "content": {"kind": "text", "text": ""}}}),
            json!({"state": {"bpm": [90]}}),
            json!({"state": {"a b": 1}}),
            json!({"state": [["bpm", 90]]}),
        ] {
            assert!(
                serde_json::from_str::<Change>(&wire.to_string()).is_err(),
                "{wire} reads"
            );
        }
        // A name given twice in one change is in doubt, and is refused rather than read as its last value.
        let twice = serde_json::from_str::<Change>(r#"{"state": {"bpm": 90, "bpm": 120}}"#)
            .unwrap_err()
            .to_string();
        assert!(twice.contains("the name `bpm` is given twice"), "{twice}");
    }

    #[test]
    fn a_set_tells_a_word_taken_away_from_one_left_as_it_is_and_gives_at_least_one() {
        let read: ItemSet = serde_json::from_value(json!({"item": "a", "caption": null})).unwrap();
        assert_eq!(
            read,
            ItemSet {
                caption: Some(None),
                ..set("a")
            }
        );
        assert_eq!(read.check(), Ok(()));

        let nothing = set("a").check().unwrap_err();
        assert_eq!(nothing.code, Code::BadDocument);
        assert_eq!(
            nothing.message,
            "the `set` of the item `a` gives it nothing"
        );

        let long = "x".repeat(MAX_LABEL_BYTES + 1);
        for (what, words) in [
            (
                "title",
                ItemSet {
                    title: Some(Some(long.clone())),
                    ..set("a")
                },
            ),
            (
                "alt",
                ItemSet {
                    alt: Some(Some(long.clone())),
                    caption: Some(None),
                    ..set("a")
                },
            ),
        ] {
            let failure = words.check().unwrap_err();
            assert_eq!(failure.code, Code::TooLarge);
            assert!(failure.message.starts_with(&format!("the {what} holds")));
        }
    }

    #[test]
    fn the_layouts_of_a_patch_hold_together_what_one_layout_may() {
        assert_eq!(check_layouts_len(MAX_SMALL_LINE_BYTES), Ok(()));
        let past = check_layouts_len(MAX_SMALL_LINE_BYTES + 1).unwrap_err();
        assert_eq!(past.code, Code::TooLarge);
        assert!(
            past.message
                .contains(&(MAX_SMALL_LINE_BYTES + 1).to_string())
        );
    }

    #[test]
    fn a_change_names_the_item_it_is_about() {
        let changes = [
            Change::Remove(id("a")),
            Change::Set(set("b")),
            Change::Layout(None),
            Change::Title("t".into()),
            Change::State(BTreeMap::from([(id("bpm"), None)])),
        ];
        let items: Vec<Option<&str>> = changes
            .iter()
            .map(|change| change.item().map(Id::as_str))
            .collect();
        assert_eq!(items, [Some("a"), Some("b"), None, None, None]);
    }
}
