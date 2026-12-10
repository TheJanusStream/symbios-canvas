//! Layouts: how a board arranges its items.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{Code, Failure, Id};

/// One node of a board's layout: a row, a column or an item, with its weight.
///
/// On the wire a node is an object with exactly one of `row`, `column` or `item`, and an optional `weight`:
///
/// ```json
/// {"row": [{"item": "before"}, {"item": "after"}]}
/// {"column": [{"item": "intro"}, {"row": [{"item": "a", "weight": 2}, {"item": "b"}]}]}
/// ```
///
/// A weight is the node's share of its row's width, or of its column's height, against its siblings' weights; 1
/// when it is not given. Items the layout does not name follow below it, in the order they were put. A board
/// without a layout shows its items in one column.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "NodeWire", into = "NodeWire")]
pub struct Node {
    /// The node's share of its parent, against its siblings.
    pub weight: f64,
    /// What the node is.
    pub part: Part,
}

/// What a layout [`Node`] is.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    /// Nodes side by side, left to right.
    Row(Vec<Node>),
    /// Nodes one above the other, top to bottom.
    Column(Vec<Node>),
    /// The item of this id.
    Item(Id),
}

impl Node {
    /// A node of weight 1.
    pub fn new(part: Part) -> Self {
        Self { weight: 1.0, part }
    }

    /// The item ids the layout names, depth first, in the order they appear.
    pub fn items(&self) -> Vec<&Id> {
        let mut found = Vec::new();
        self.collect_items(&mut found);
        found
    }

    fn collect_items<'a>(&'a self, found: &mut Vec<&'a Id>) {
        match &self.part {
            Part::Row(children) | Part::Column(children) => {
                for child in children {
                    child.collect_items(found);
                }
            }
            Part::Item(id) => found.push(id),
        }
    }

    /// Whether the layout's shape holds: no empty row or column, every weight a positive number, the weights of
    /// each row and column adding up to a number, no item named twice. Whether every item it names is on the board,
    /// the canvas checks against the board.
    pub fn check(&self) -> Result<(), Failure> {
        self.check_node()?;
        let mut seen = HashSet::new();
        if let Some(twice) = self.items().into_iter().find(|id| !seen.insert(*id)) {
            return Err(bad_layout(format!(
                "the layout names the item `{twice}` twice"
            )));
        }
        Ok(())
    }

    fn check_node(&self) -> Result<(), Failure> {
        if !(self.weight.is_finite() && self.weight > 0.0) {
            return Err(bad_layout(format!(
                "a weight of {} is not a positive number",
                self.weight
            )));
        }
        match &self.part {
            Part::Row(children) | Part::Column(children) if children.is_empty() => {
                Err(bad_layout("the layout has an empty row or column".into()))
            }
            Part::Row(children) | Part::Column(children) => {
                if !children
                    .iter()
                    .map(|child| child.weight)
                    .sum::<f64>()
                    .is_finite()
                {
                    return Err(bad_layout(
                        "the weights of one row or column add up to more than a number can hold"
                            .into(),
                    ));
                }
                children.iter().try_for_each(Self::check_node)
            }
            Part::Item(_) => Ok(()),
        }
    }

    /// The layout as removing the item `id` from the board leaves it: without that item, and without a row or
    /// column that it leaves empty. `None` when nothing is left, which means the default layout, one column.
    pub fn without_item(self, id: &Id) -> Option<Self> {
        let part = match self.part {
            Part::Item(own) if own == *id => return None,
            Part::Item(own) => Part::Item(own),
            Part::Row(children) => Part::Row(Self::children_without(children, id)?),
            Part::Column(children) => Part::Column(Self::children_without(children, id)?),
        };
        Some(Self {
            weight: self.weight,
            part,
        })
    }

    fn children_without(children: Vec<Self>, id: &Id) -> Option<Vec<Self>> {
        let kept: Vec<Self> = children
            .into_iter()
            .filter_map(|child| child.without_item(id))
            .collect();
        (!kept.is_empty()).then_some(kept)
    }
}

fn bad_layout(message: String) -> Failure {
    Failure::new(
        Code::BadLayout,
        message,
        "give every row and column at least one node, every weight a positive number, and name each item once; \
         docs/protocol.md shows a layout",
    )
}

/// The wire shape of a [`Node`]: the three keys it may use, and its weight.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    weight: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    row: Option<Vec<Node>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    column: Option<Vec<Node>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    item: Option<Id>,
}

impl From<Node> for NodeWire {
    fn from(node: Node) -> Self {
        let mut wire = Self {
            // A weight of 1 is what an absent one means, so it is left out.
            weight: (node.weight != 1.0).then_some(node.weight),
            row: None,
            column: None,
            item: None,
        };
        match node.part {
            Part::Row(children) => wire.row = Some(children),
            Part::Column(children) => wire.column = Some(children),
            Part::Item(id) => wire.item = Some(id),
        }
        wire
    }
}

impl TryFrom<NodeWire> for Node {
    type Error = &'static str;

    fn try_from(wire: NodeWire) -> Result<Self, Self::Error> {
        let part = match (wire.row, wire.column, wire.item) {
            (Some(children), None, None) => Part::Row(children),
            (None, Some(children), None) => Part::Column(children),
            (None, None, Some(id)) => Part::Item(id),
            _ => return Err("a layout node has exactly one of `row`, `column` and `item`"),
        };
        Ok(Self {
            weight: wire.weight.unwrap_or(1.0),
            part,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(name: &str) -> Node {
        Node::new(Part::Item(Id::new(name).unwrap()))
    }

    #[test]
    fn a_two_up_and_a_weighted_document_read_back_the_same() {
        let two_up = Node::new(Part::Row(vec![item("before"), item("after")]));
        let wire = json!({ "row": [{ "item": "before" }, { "item": "after" }] });
        assert_eq!(serde_json::to_value(&two_up).unwrap(), wire);
        assert_eq!(serde_json::from_value::<Node>(wire).unwrap(), two_up);

        let document = Node::new(Part::Column(vec![
            item("intro"),
            Node::new(Part::Row(vec![
                Node {
                    weight: 2.0,
                    part: Part::Item(Id::new("figure").unwrap()),
                },
                item("legend"),
            ])),
        ]));
        let wire = json!({
            "column": [
                { "item": "intro" },
                { "row": [{ "item": "figure", "weight": 2.0 }, { "item": "legend" }] }
            ]
        });
        assert_eq!(serde_json::to_value(&document).unwrap(), wire);
        assert_eq!(serde_json::from_value::<Node>(wire).unwrap(), document);
        assert!(document.check().is_ok());
        let names: Vec<&str> = document.items().iter().map(|id| id.as_str()).collect();
        assert_eq!(names, ["intro", "figure", "legend"]);
    }

    #[test]
    fn a_node_with_none_or_two_of_row_column_and_item_or_an_unknown_key_does_not_read() {
        for wrong in [
            json!({}),
            json!({ "weight": 2 }),
            json!({ "row": [], "item": "a" }),
            json!({ "item": "a", "wieght": 2 }),
            json!({ "grid": [] }),
        ] {
            assert!(
                serde_json::from_value::<Node>(wrong.clone()).is_err(),
                "{wrong} was read"
            );
        }
    }

    #[test]
    fn an_empty_container_a_bad_weight_and_an_item_named_twice_are_refused() {
        let empty: Node =
            serde_json::from_value(json!({ "column": [{ "item": "a" }, { "row": [] }] })).unwrap();
        let negative: Node =
            serde_json::from_value(json!({ "row": [{ "item": "a", "weight": -1 }] })).unwrap();
        let zero: Node =
            serde_json::from_value(json!({ "row": [{ "item": "a", "weight": 0 }] })).unwrap();
        let twice: Node =
            serde_json::from_value(json!({ "row": [{ "item": "a" }, { "item": "a" }] })).unwrap();
        let not_a_number = Node {
            weight: f64::NAN,
            part: Part::Item(Id::new("a").unwrap()),
        };
        let too_heavy: Node = serde_json::from_value(
            json!({ "row": [{ "item": "a", "weight": 1e308 }, { "item": "b", "weight": 1e308 }] }),
        )
        .unwrap();
        for wrong in [empty, negative, zero, twice, not_a_number, too_heavy] {
            let failure = wrong.check().unwrap_err();
            assert_eq!(failure.code, Code::BadLayout, "{wrong:?}");
        }
    }

    #[test]
    fn removing_an_item_takes_it_and_the_rows_and_columns_it_empties_out_of_the_layout() {
        let layout: Node = serde_json::from_value(json!({
            "column": [{ "item": "intro" }, { "row": [{ "item": "before" }, { "item": "after" }], "weight": 3 }]
        }))
        .unwrap();
        let without = |layout: &Node, name: &str| {
            layout
                .clone()
                .without_item(&Id::new(name).unwrap())
                .map(|node| serde_json::to_value(node).unwrap())
        };

        assert_eq!(
            without(&layout, "after"),
            Some(
                json!({ "column": [{ "item": "intro" }, { "row": [{ "item": "before" }], "weight": 3.0 }] })
            )
        );
        assert_eq!(
            without(&layout, "intro"),
            Some(
                json!({ "column": [{ "row": [{ "item": "before" }, { "item": "after" }], "weight": 3.0 }] })
            )
        );
        assert_eq!(
            without(&layout, "elsewhere"),
            Some(serde_json::to_value(&layout).unwrap())
        );

        let two_up: Node = serde_json::from_value(
            json!({ "column": [{ "item": "intro" }, { "row": [{ "item": "before" }] }] }),
        )
        .unwrap();
        assert_eq!(
            without(&two_up, "before"),
            Some(json!({ "column": [{ "item": "intro" }] }))
        );
        assert_eq!(without(&item("intro"), "intro"), None);
        let lone_row = Node::new(Part::Row(vec![item("a")]));
        assert_eq!(without(&lone_row, "a"), None);
    }
}
