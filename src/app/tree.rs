//! Containers that nest, such as notebooks, collections and folders: the walk
//! that lists them in tree order and the colour a nested one inherits.

use std::collections::{HashMap, HashSet};

use sealbook_core::{
    flagged_with_descendants, resolved_parents, CoreBookmarkCollection, CoreChatCollection,
    CoreDriveFolder, CoreNotebook, CoreTaskList,
};

/// A container that can sit inside another of its kind.
pub trait TreeItem {
    fn id(&self) -> &str;
    fn parent(&self) -> Option<&str>;
    fn color(&self) -> Option<&str>;
}

macro_rules! tree_item {
    ($($kind:ty),*) => {$(
        impl TreeItem for $kind {
            fn id(&self) -> &str {
                &self.id
            }
            fn parent(&self) -> Option<&str> {
                self.parent_id.as_deref()
            }
            fn color(&self) -> Option<&str> {
                self.color.as_deref()
            }
        }
    )*};
}

tree_item!(
    CoreNotebook,
    CoreBookmarkCollection,
    CoreDriveFolder,
    CoreChatCollection,
    CoreTaskList
);

/// `(id, parent)` for each item, the form core's tree functions take.
pub fn pairs<T: TreeItem>(items: &[&T]) -> Vec<(String, Option<String>)> {
    items
        .iter()
        .map(|item| (item.id().to_string(), item.parent().map(str::to_string)))
        .collect()
}

/// The items `flag` picks, and everything nested under one.
pub fn flagged<T: TreeItem>(items: &[&T], flag: impl Fn(&T) -> bool) -> HashSet<String> {
    let flags: Vec<_> = items
        .iter()
        .map(|item| {
            (
                item.id().to_string(),
                item.parent().map(str::to_string),
                flag(item),
            )
        })
        .collect();
    flagged_with_descendants(&flags)
}

/// The `picked` ids that sit inside no other picked one, which are all that a
/// move or a delete has to act on: the rest go with them.
pub fn outermost(pairs: &[(String, Option<String>)], picked: &[String]) -> Vec<String> {
    let parents = resolved_parents(pairs);
    let chosen: HashSet<&str> = picked.iter().map(String::as_str).collect();
    picked
        .iter()
        .filter(|id| {
            // resolved_parents breaks cycles, so this walk ends.
            !std::iter::successors(Some(id.as_str()), |at| parents.get(*at)?.as_deref())
                .skip(1)
                .any(|above| chosen.contains(above))
        })
        .cloned()
        .collect()
}

/// The top-level item each item sits under, itself when it is one. One under a
/// missing parent counts as top level.
pub fn top_levels<T: TreeItem>(items: &[&T]) -> HashMap<String, String> {
    let parents = resolved_parents(&pairs(items));
    parents
        .keys()
        .map(|id| {
            let mut top = id.as_str();
            // resolved_parents breaks cycles, so this walk ends.
            while let Some(Some(parent)) = parents.get(top) {
                top = parent;
            }
            (id.clone(), top.to_string())
        })
        .collect()
}

/// The colour each item shows: its top-level item's own. An uncoloured one is absent.
pub fn inherited_colours<T: TreeItem>(items: &[&T]) -> HashMap<String, String> {
    let own: HashMap<&str, &str> = items
        .iter()
        .filter_map(|item| {
            let color = item.color()?.trim();
            (!color.is_empty()).then_some((item.id(), color))
        })
        .collect();
    top_levels(items)
        .into_iter()
        .filter_map(|(id, top)| Some((id, own.get(top.as_str())?.to_string())))
        .collect()
}

/// Items grouped under their parents, for walking depth first.
pub struct Forest<'a> {
    children: HashMap<Option<&'a str>, Vec<&'a str>>,
}

impl<'a> Forest<'a> {
    /// `entries` are `(id, parent)` in the order siblings should come. An entry
    /// whose parent is not among them sits at the top. One in a loop is never reached.
    pub fn new(entries: impl IntoIterator<Item = (&'a str, Option<&'a str>)>) -> Self {
        let entries: Vec<_> = entries.into_iter().collect();
        let present: HashSet<&str> = entries.iter().map(|(id, _)| *id).collect();
        let mut children: HashMap<Option<&str>, Vec<&str>> = HashMap::new();
        for (id, parent) in entries {
            let parent = parent.filter(|parent| present.contains(parent));
            children.entry(parent).or_default().push(id);
        }
        Self { children }
    }

    pub fn has_children(&self, id: &'a str) -> bool {
        self.children.contains_key(&Some(id))
    }

    /// Visits each item after its parent, with its depth. What `visit` returns
    /// says whether to go on into the item's children.
    pub fn walk(&self, mut visit: impl FnMut(&'a str, i32) -> bool) {
        let mut stack: Vec<(&str, i32)> = self
            .children
            .get(&None)
            .into_iter()
            .flatten()
            .rev()
            .map(|id| (*id, 0))
            .collect();
        while let Some((id, depth)) = stack.pop() {
            if !visit(id, depth) {
                continue;
            }
            if let Some(below) = self.children.get(&Some(id)) {
                stack.extend(below.iter().rev().map(|child| (*child, depth + 1)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealbook_core::{notebook_parse, notebook_write};

    fn walked(
        entries: &[(&'static str, Option<&'static str>)],
        open: &[&str],
    ) -> Vec<(String, i32)> {
        let forest = Forest::new(entries.iter().copied());
        let mut out = Vec::new();
        forest.walk(|id, depth| {
            out.push((id.to_string(), depth));
            open.contains(&id)
        });
        out
    }

    #[test]
    fn children_follow_their_parent_in_the_given_order() {
        let entries = [
            ("b", None),
            ("a", None),
            ("b1", Some("b")),
            ("a1", Some("a")),
            ("b2", Some("b")),
        ];
        let all: Vec<_> = walked(&entries, &["a", "b"]);
        let ids: Vec<&str> = all.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["b", "b1", "b2", "a", "a1"]);
        assert_eq!(all[1].1, 1);
    }

    #[test]
    fn a_missing_parent_puts_the_item_at_the_top_and_a_loop_is_never_reached() {
        let entries = [("x", Some("gone")), ("p", Some("q")), ("q", Some("p"))];
        assert_eq!(walked(&entries, &[]), [("x".to_string(), 0)]);
    }

    #[test]
    fn a_closed_item_keeps_its_children_out() {
        let entries = [("a", None), ("a1", Some("a"))];
        assert_eq!(walked(&entries, &[]).len(), 1);
        assert!(Forest::new(entries.iter().copied()).has_children("a"));
    }

    #[test]
    fn only_what_is_inside_nothing_else_picked_is_outermost() {
        let pairs: Vec<(String, Option<String>)> = [
            ("a", None),
            ("b", Some("a")),
            ("c", Some("b")),
            ("p", Some("q")),
            ("q", Some("p")),
        ]
        .map(|(id, parent)| (id.to_string(), parent.map(str::to_string)))
        .to_vec();
        let picked = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        assert_eq!(outermost(&pairs, &picked(&["c", "a"])), picked(&["a"]));
        assert_eq!(outermost(&pairs, &picked(&["c"])), picked(&["c"]));
        // In a loop neither is inside the other, so neither is dropped.
        assert_eq!(outermost(&pairs, &picked(&["p", "q"])), picked(&["p", "q"]));
    }

    #[test]
    fn a_nested_item_wears_its_top_level_colour() {
        let book = |id: &str, parent: Option<&str>, color: Option<&str>| {
            let raw = notebook_write(
                "Book",
                parent,
                color,
                false,
                false,
                None,
                "2026-01-01T00:00:00Z",
            )
            .unwrap();
            notebook_parse(id, &raw)
        };
        let top = book("top", None, Some("#112233"));
        let plain = book("plain", None, Some("  "));
        let inner = book("inner", Some("top"), Some("#445566"));
        let in_plain = book("in-plain", Some("plain"), Some("#778899"));
        let tones = inherited_colours(&[&top, &plain, &inner, &in_plain]);
        assert_eq!(tones.get("inner").map(String::as_str), Some("#112233"));
        assert_eq!(tones.get("top").map(String::as_str), Some("#112233"));
        assert_eq!(tones.get("plain"), None);
        assert_eq!(tones.get("in-plain"), None);
    }
}
