//! Layouts: how a board arranges its items.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{Code, Failure, Id, MAX_LAYOUT_DEPTH, MAX_LAYOUT_NODES, MAX_SMALL_LINE_BYTES};

/// One node of a board's layout: a row, a column or an item, with its weight.
///
/// On the wire a node is an object with exactly one of `row`, `column` or `item`, and an optional `weight`:
///
/// ```json
/// {"row": [{"item": "before"}, {"item": "after"}]}
/// {"column": [{"item": "intro"}, {"row": [{"item": "a", "weight": 2}, {"item": "b"}]}]}
/// ```
///
/// A weight is the node's share of its row's width against its siblings' weights; 1 when it is not given. In a
/// column, each node takes the height its content needs, one under another, as a board scrolls and so has no height
/// to share: a column keeps its nodes' weights for when it has one. Items the layout does not name follow below it,
/// in the order they were put. A board without a layout shows its items in one column.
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

    /// Whether a layout's JSON of `len` bytes is read at all where a call carries it beside content, as a
    /// `board_apply` does: it may hold as much as a whole call that carries no content, such as a `layout_set`, so
    /// that a layout costs no more to read there. A layout at its caps fits within it.
    pub fn check_text_len(len: usize) -> Result<(), Failure> {
        if len <= MAX_SMALL_LINE_BYTES {
            return Ok(());
        }
        Err(Failure::new(
            Code::TooLarge,
            format!(
                "the layout's JSON holds {len} bytes, past the {MAX_SMALL_LINE_BYTES} a layout may hold"
            ),
            "write it without the spaces between its parts, or lay out fewer items one by one: the rest follow \
             below the layout in the order they were put",
        ))
    }

    /// How many nodes the layout has: its rows, its columns and its items.
    pub fn nodes(&self) -> usize {
        match &self.part {
            Part::Row(children) | Part::Column(children) => {
                1 + children.iter().map(Self::nodes).sum::<usize>()
            }
            Part::Item(_) => 1,
        }
    }

    /// How deep the layout goes: its nodes from the outermost to an item, both counted, on the longest way down.
    pub fn depth(&self) -> usize {
        match &self.part {
            Part::Row(children) | Part::Column(children) => {
                1 + children.iter().map(Self::depth).max().unwrap_or(0)
            }
            Part::Item(_) => 1,
        }
    }

    /// Whether the layout's shape holds: at most [`MAX_LAYOUT_NODES`] nodes and [`MAX_LAYOUT_DEPTH`] deep, no empty
    /// row or column, every weight a positive number, the weights of each row and column adding up to a number, no
    /// item named twice. Whether every item it names is on the board, the canvas checks against the board.
    pub fn check(&self) -> Result<(), Failure> {
        let nodes = self.nodes();
        if nodes > MAX_LAYOUT_NODES {
            return Err(Failure::new(
                Code::TooLarge,
                format!("the layout has {nodes} nodes, past the cap of {MAX_LAYOUT_NODES}"),
                "lay out fewer items one by one: put the rest on a board of their own, or let them follow below the \
                 layout in the order they were put",
            ));
        }
        let depth = self.depth();
        if depth > MAX_LAYOUT_DEPTH {
            return Err(bad_layout(format!(
                "the layout goes {depth} nodes deep, past the cap of {MAX_LAYOUT_DEPTH}"
            )));
        }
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
        self.without(&|own| own == id)
    }

    /// The layout as removing the items `ids` from the board leaves it, in one pass however many they are: the same
    /// as removing them one by one ([`Node::without_item`]), in any order.
    pub fn without_items(self, ids: &HashSet<Id>) -> Option<Self> {
        self.without(&|own| ids.contains(own))
    }

    /// The layout without the items `gone` picks, and without a row or column they leave empty.
    fn without(self, gone: &impl Fn(&Id) -> bool) -> Option<Self> {
        let part = match self.part {
            Part::Item(own) if gone(&own) => return None,
            Part::Item(own) => Part::Item(own),
            Part::Row(children) => Part::Row(Self::children_without(children, gone)?),
            Part::Column(children) => Part::Column(Self::children_without(children, gone)?),
        };
        Some(Self {
            weight: self.weight,
            part,
        })
    }

    fn children_without(children: Vec<Self>, gone: &impl Fn(&Id) -> bool) -> Option<Vec<Self>> {
        let kept: Vec<Self> = children
            .into_iter()
            .filter_map(|child| child.without(gone))
            .collect();
        (!kept.is_empty()).then_some(kept)
    }
}

fn bad_layout(message: String) -> Failure {
    Failure::new(
        Code::BadLayout,
        message,
        format!(
            "give every row and column at least one node and every weight a positive number, name each item once, \
             and keep rows and columns within {MAX_LAYOUT_DEPTH} nodes deep; docs/protocol.md shows a layout"
        ),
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
    fn a_layout_deeper_than_its_cap_is_refused() {
        // Rows inside one another around one item: as deep as there are nodes.
        let nested =
            |depth: usize| (1..depth).fold(item("a"), |inner, _| Node::new(Part::Row(vec![inner])));

        assert_eq!(nested(1).depth(), 1);
        assert_eq!(nested(MAX_LAYOUT_DEPTH).depth(), MAX_LAYOUT_DEPTH);
        assert!(nested(MAX_LAYOUT_DEPTH).check().is_ok());
        let failure = nested(MAX_LAYOUT_DEPTH + 1).check().unwrap_err();
        assert_eq!(failure.code, Code::BadLayout);
        assert!(failure.message.contains("deep"), "{}", failure.message);
        // At the cap, the layout still reads inside a call, whose JSON reader stops at a depth of its own.
        let call = serde_json::json!({
            "protocol": 1,
            "session": "s1",
            "request": {"command": "layout_set", "board": "plan", "layout": nested(MAX_LAYOUT_DEPTH)}
        });
        assert!(crate::read_call(&call.to_string()).is_ok());
    }

    #[test]
    fn a_layout_past_its_cap_of_nodes_is_too_large() {
        // Columns of one row each: 2 nodes for every item, and the outer column.
        let layout = |items: usize| {
            Node::new(Part::Column(
                (0..items)
                    .map(|number| Node::new(Part::Row(vec![item(&format!("i{number}"))])))
                    .collect(),
            ))
        };
        let most = (MAX_LAYOUT_NODES - 1) / 2;

        assert_eq!(layout(most).nodes(), 2 * most + 1);
        assert!(layout(most).check().is_ok());
        let failure = layout(most + 1).check().unwrap_err();
        assert_eq!(failure.code, Code::TooLarge);
        assert!(
            failure.message.contains(&MAX_LAYOUT_NODES.to_string()),
            "{}",
            failure.message
        );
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

    #[test]
    fn removing_items_at_once_leaves_the_layout_that_removing_them_one_by_one_leaves() {
        let layout: Node = serde_json::from_value(json!({
            "column": [
                { "item": "intro" },
                { "row": [{ "item": "before", "weight": 2 }, { "column": [{ "item": "after" }, { "item": "next" }] }] },
                { "row": [{ "item": "legend" }], "weight": 3 }
            ]
        }))
        .unwrap();
        for names in [
            &[][..],
            &["after"],
            &["after", "next"],
            &["next", "legend", "elsewhere"],
            &["before", "after", "next"],
            &["intro", "before", "after", "next", "legend"],
        ] {
            let ids: HashSet<Id> = names.iter().map(|name| Id::new(*name).unwrap()).collect();
            for order in [names.to_vec(), names.iter().rev().copied().collect()] {
                let one_by_one = order.iter().try_fold(layout.clone(), |layout, name| {
                    layout.without_item(&Id::new(*name).unwrap())
                });
                assert_eq!(
                    layout.clone().without_items(&ids),
                    one_by_one,
                    "{names:?} in the order {order:?}"
                );
            }
        }
        assert_eq!(
            layout
                .without_items(&["after", "next"].map(|name| Id::new(name).unwrap()).into())
                .map(|node| serde_json::to_value(node).unwrap()),
            Some(json!({
                "column": [{ "item": "intro" }, { "row": [{ "item": "before", "weight": 2.0 }] }, {
                    "row": [{ "item": "legend" }], "weight": 3.0
                }]
            }))
        );
    }
}
