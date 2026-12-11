//! A whole board's document, as `board_apply` carries it and `canvas board apply` reads it: the checks of the
//! document as a whole, which the canvas and the command line both make, so that the two find the same problems, in
//! the same order, in the same words.

use std::collections::{HashMap, HashSet};

use crate::{Code, Failure, Id, MAX_BOARD_ITEMS, MAX_LAYOUT_NODES, Node, Problem, check_label};

/// Every problem of a whole board's document, each with its place, in the document's order: its title; its number
/// of items, past [`MAX_BOARD_ITEMS`] of which no item is checked; an id given twice; each item as `check` finds
/// it; and its layout, its shape and the items it names, which must be the document's.
///
/// `items` are as the side that checks them holds them, `id` gives an item's id where it reads, and `check` gives
/// an item's own problem, or none. `check` is called for each item in order, with its index, but not for an item
/// whose id an item before it has, which is a problem of its own, nor for any item of a document of too many items.
/// The names a layout gives are not checked in a document of too many items, nor in a layout past
/// [`MAX_LAYOUT_NODES`], so that the problems stay as few as a board's items and a layout's nodes may be. A layout
/// that does not read is the caller's to add, after these.
pub fn document_problems<T>(
    title: Option<&str>,
    items: &[T],
    id: impl Fn(&T) -> Option<Id>,
    layout: Option<&Node>,
    mut check: impl FnMut(usize, &T) -> Option<Failure>,
) -> Vec<Problem> {
    let mut problems = Vec::new();
    if let Some(title) = title
        && let Err(failure) = check_label("title", title)
    {
        problems.push(Problem::new("title", None, failure));
    }
    let counted = items.len() <= MAX_BOARD_ITEMS;
    // Where each id is first given.
    let mut given: HashMap<Id, usize> = HashMap::new();
    if counted {
        for (index, item) in items.iter().enumerate() {
            let at = format!("items[{index}]");
            let id = id(item);
            if let Some(id) = &id {
                if let Some(first) = given.get(id) {
                    problems.push(Problem::new(
                        at,
                        Some(id),
                        Failure::new(
                            Code::BadDocument,
                            format!("the id `{id}` is given to items[{first}] already"),
                            "give each item an id of its own: an id names one item on its board",
                        ),
                    ));
                    continue;
                }
                given.insert(id.clone(), index);
            }
            if let Some(failure) = check(index, item) {
                problems.push(Problem::new(at, id.as_ref(), failure));
            }
        }
    } else {
        // Nothing of so many is read: their contents could cost much, and the board would take none of them.
        problems.push(Problem::new(
            "items",
            None,
            Failure::new(
                Code::TooLarge,
                format!(
                    "the document has {} items, past the {MAX_BOARD_ITEMS} a board holds",
                    items.len()
                ),
                "put the rest on a board of their own",
            ),
        ));
    }
    if let Some(layout) = layout {
        if let Err(failure) = layout.check() {
            problems.push(Problem::new("layout", None, failure));
        }
        // A layout past its cap of nodes is not read for the names it gives, which could be many more than a
        // board's items, each a problem of its own.
        if counted && layout.nodes() <= MAX_LAYOUT_NODES {
            let mut named = HashSet::new();
            for missing in layout.items() {
                if !given.contains_key(missing) && named.insert(missing) {
                    problems.push(Problem::new(
                        "layout",
                        None,
                        Failure::new(
                            Code::BadLayout,
                            format!(
                                "the layout names the item `{missing}`, which the document does not have"
                            ),
                            "add that item to the document's items, or leave it out of the layout",
                        ),
                    ));
                }
            }
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MAX_LABEL_BYTES, Part};

    fn id(name: &str) -> Id {
        Id::new(name).unwrap()
    }

    fn row(names: &[&str]) -> Node {
        Node::new(Part::Row(
            names
                .iter()
                .map(|name| Node::new(Part::Item(id(name))))
                .collect(),
        ))
    }

    /// A problem as a test compares it: its place, its item's id, and its code.
    type Found = (String, Option<String>, Code);

    /// The problems of a document whose items are their ids, `None` for one whose id does not read, and whose items
    /// named in `bad` are refused by the check, with the items the check was asked about.
    fn problems_of(
        title: Option<&str>,
        items: &[Option<&str>],
        layout: Option<&Node>,
        bad: &[&str],
    ) -> (Vec<Found>, Vec<usize>) {
        let mut asked = Vec::new();
        let problems = document_problems(
            title,
            items,
            |item| item.map(id),
            layout,
            |index, item| {
                asked.push(index);
                item.filter(|name| bad.contains(name))
                    .map(|name| Failure::new(Code::BadContent, format!("{name} is bad"), "mend it"))
            },
        );
        let found = problems
            .into_iter()
            .map(|problem| {
                (
                    problem.at,
                    problem.item.map(|id| id.as_str().to_owned()),
                    problem.code,
                )
            })
            .collect();
        (found, asked)
    }

    fn at(at: &str, item: Option<&str>, code: Code) -> Found {
        (at.to_owned(), item.map(str::to_owned), code)
    }

    #[test]
    fn problems_come_in_the_documents_order_and_an_id_given_twice_is_not_checked_again() {
        let long = "x".repeat(MAX_LABEL_BYTES + 1);
        let layout = row(&["a", "gone", "b"]);

        let (found, asked) = problems_of(
            Some(&long),
            &[Some("a"), Some("b"), Some("a"), None, Some("c")],
            Some(&layout),
            &["b"],
        );

        assert_eq!(
            found,
            [
                at("title", None, Code::TooLarge),
                at("items[1]", Some("b"), Code::BadContent),
                at("items[2]", Some("a"), Code::BadDocument),
                at("layout", None, Code::BadLayout),
            ]
        );
        assert_eq!(asked, [0, 1, 3, 4], "an id given twice is not checked");
        assert_eq!(
            problems_of(None, &[Some("a"), Some("b")], Some(&row(&["b", "a"])), &[]).0,
            [],
            "a document without problems has none"
        );
        assert_eq!(problems_of(None, &[], None, &[]).0, []);
    }

    #[test]
    fn a_layout_is_checked_for_its_shape_and_for_each_item_it_names_once() {
        let empty = Node::new(Part::Row(Vec::new()));
        let twice = row(&["a", "a", "lost"]);

        let (shape, _) = problems_of(None, &[Some("a")], Some(&empty), &[]);
        let (named, _) = problems_of(None, &[Some("a")], Some(&twice), &[]);

        assert_eq!(shape, [at("layout", None, Code::BadLayout)]);
        // An item named twice is the layout's own problem; one the document lacks is named once.
        assert_eq!(
            named,
            [
                at("layout", None, Code::BadLayout),
                at("layout", None, Code::BadLayout)
            ]
        );
    }

    #[test]
    fn a_layout_past_its_cap_of_nodes_is_one_problem_however_many_names_it_gives() {
        let names: Vec<String> = (0..MAX_LAYOUT_NODES).map(|n| format!("n{n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();

        let (found, _) = problems_of(None, &[Some("a")], Some(&row(&names)), &[]);

        assert_eq!(found, [at("layout", None, Code::TooLarge)]);
    }

    #[test]
    fn a_document_of_too_many_items_checks_none_of_them_nor_the_names_its_layout_gives() {
        let names: Vec<String> = (0..=MAX_BOARD_ITEMS).map(|n| format!("i{n}")).collect();
        let items: Vec<Option<&str>> = names.iter().map(|name| Some(name.as_str())).collect();

        let (found, asked) = problems_of(None, &items, Some(&row(&["i0", "i1"])), &["i0"]);

        assert_eq!(found, [at("items", None, Code::TooLarge)]);
        assert!(asked.is_empty(), "{} items were checked", asked.len());
    }
}
