//! A `VecModel` that is updated from a fresh list by diffing on a key, so a
//! change to one contact redraws one row and keeps the scroll position and the
//! hover state of the rest.

use std::collections::HashSet;
use std::hash::Hash;
use std::rc::Rc;

use slint::{Model, ModelRc, VecModel};

/// Makes `model` hold `next` by position: a row whose data changed is set in
/// place and rows are added or dropped at the end only. For short lists the
/// user is typing into, where each row's element has to survive an edit.
pub fn sync_rows<T: Clone + PartialEq + 'static>(model: &VecModel<T>, next: Vec<T>) {
    while model.row_count() > next.len() {
        model.remove(model.row_count() - 1);
    }
    for (index, row) in next.into_iter().enumerate() {
        match model.row_data(index) {
            Some(current) if current == row => {}
            Some(_) => model.set_row_data(index, row),
            None => model.push(row),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Op<T> {
    Set(usize, T),
    Insert(usize, T),
    Remove(usize),
}

#[derive(Debug, PartialEq)]
enum Plan<T> {
    Ops(Vec<Op<T>>),
    /// More than half the rows come or go, or many change places: one reset is
    /// cheaper than many notifications.
    Reset(Vec<T>),
}

/// How many rows are moved one by one. Each move costs more the longer the list is.
const MOST_MOVES: usize = 100;

/// The operations that turn `current` into `next`, each applied in order to the
/// result of the one before.
fn plan<T: Clone + PartialEq, K: Eq + Hash>(
    current: &[T],
    next: Vec<T>,
    key: impl Fn(&T) -> K,
) -> Plan<T> {
    let mut keys: Vec<K> = current.iter().map(&key).collect();
    let next_keys: Vec<K> = next.iter().map(&key).collect();

    if keys == next_keys {
        let ops = current
            .iter()
            .zip(next)
            .enumerate()
            .filter(|(_, (old, new))| *old != new)
            .map(|(index, (_, new))| Op::Set(index, new))
            .collect();
        return Plan::Ops(ops);
    }

    let wanted: HashSet<&K> = next_keys.iter().collect();
    let present: HashSet<&K> = keys.iter().collect();
    let coming = next_keys
        .iter()
        .filter(|key| !present.contains(key))
        .count();
    let going = keys.iter().filter(|key| !wanted.contains(key)).count();
    if (coming + going) * 2 > current.len().max(next.len()) {
        return Plan::Reset(next);
    }

    let mut rows: Vec<T> = current.to_vec();
    let mut ops = Vec::new();
    for index in (0..keys.len()).rev() {
        if !wanted.contains(&keys[index]) {
            keys.remove(index);
            rows.remove(index);
            ops.push(Op::Remove(index));
        }
    }
    let mut moves = 0;
    let mut next_keys = next_keys.into_iter();
    for (index, row) in next.iter().enumerate() {
        let wanted_key = next_keys.next().expect("one key per row");
        if keys.get(index) == Some(&wanted_key) {
            if rows[index] != *row {
                rows[index] = row.clone();
                ops.push(Op::Set(index, row.clone()));
            }
            continue;
        }
        // Either a new row, or one that moved up from further down.
        if let Some(offset) = keys[index.min(keys.len())..]
            .iter()
            .position(|existing| *existing == wanted_key)
        {
            moves += 1;
            if moves > MOST_MOVES {
                return Plan::Reset(next);
            }
            keys.remove(index + offset);
            rows.remove(index + offset);
            ops.push(Op::Remove(index + offset));
        }
        keys.insert(index, wanted_key);
        rows.insert(index, row.clone());
        ops.push(Op::Insert(index, row.clone()));
    }
    Plan::Ops(ops)
}

pub struct KeyedModel<T: Clone + PartialEq + 'static, K: Eq + Hash> {
    rows: Rc<VecModel<T>>,
    key: fn(&T) -> K,
}

impl<T: Clone + PartialEq + 'static, K: Eq + Hash> KeyedModel<T, K> {
    pub fn new(key: fn(&T) -> K) -> Self {
        Self {
            rows: Rc::new(VecModel::default()),
            key,
        }
    }

    /// The model to hand to a Slint property.
    pub fn model(&self) -> ModelRc<T> {
        ModelRc::from(Rc::clone(&self.rows))
    }

    /// Changes rows where they are, for what can be redrawn without building
    /// the list again, such as a tick.
    pub fn amend(&self, change: impl Fn(&mut T)) {
        for index in 0..self.rows.row_count() {
            let Some(current) = self.rows.row_data(index) else {
                continue;
            };
            let mut row = current.clone();
            change(&mut row);
            if row != current {
                self.rows.set_row_data(index, row);
            }
        }
    }

    /// Makes the rows equal `next`, touching only those that differ.
    pub fn apply(&self, next: Vec<T>) {
        let current: Vec<T> = self.rows.iter().collect();
        match plan(&current, next, self.key) {
            Plan::Reset(rows) => self.rows.set_vec(rows),
            Plan::Ops(ops) => {
                for op in ops {
                    match op {
                        Op::Set(index, row) => self.rows.set_row_data(index, row),
                        Op::Insert(index, row) => self.rows.insert(index, row),
                        Op::Remove(index) => {
                            self.rows.remove(index);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synced_rows_change_in_place_and_grow_or_shrink_at_the_end() {
        let model = Rc::new(VecModel::from(vec![1, 2, 3]));
        sync_rows(&model, vec![1, 9, 3, 4]);
        assert_eq!(model.iter().collect::<Vec<_>>(), [1, 9, 3, 4]);
        sync_rows(&model, vec![9, 3]);
        assert_eq!(model.iter().collect::<Vec<_>>(), [9, 3]);
        sync_rows(&model, vec![]);
        assert_eq!(model.row_count(), 0);
    }

    type Row = (&'static str, u32);

    fn run(current: &[Row], next: &[Row]) -> (Plan<Row>, Vec<Row>) {
        let plan = plan(current, next.to_vec(), |row| row.0);
        let mut rows = current.to_vec();
        match &plan {
            Plan::Reset(all) => rows = all.clone(),
            Plan::Ops(ops) => {
                for op in ops {
                    match op {
                        Op::Set(index, row) => rows[*index] = *row,
                        Op::Insert(index, row) => rows.insert(*index, *row),
                        Op::Remove(index) => {
                            rows.remove(*index);
                        }
                    }
                }
            }
        }
        (plan, rows)
    }

    const SIX: [Row; 6] = [("a", 1), ("b", 2), ("c", 3), ("d", 4), ("e", 5), ("f", 6)];

    #[test]
    fn an_unchanged_list_needs_nothing() {
        let (plan, rows) = run(&SIX, &SIX);
        assert_eq!(plan, Plan::Ops(vec![]));
        assert_eq!(rows, SIX);
    }

    #[test]
    fn one_edited_row_sets_only_that_row() {
        let mut next = SIX;
        next[1] = ("b", 9);
        let (plan, rows) = run(&SIX, &next);
        assert_eq!(plan, Plan::Ops(vec![Op::Set(1, ("b", 9))]));
        assert_eq!(rows, next);
    }

    #[test]
    fn an_added_row_is_one_insert() {
        let mut next = SIX.to_vec();
        next.insert(2, ("new", 0));
        let (plan, rows) = run(&SIX, &next);
        assert_eq!(plan, Plan::Ops(vec![Op::Insert(2, ("new", 0))]));
        assert_eq!(rows, next);
    }

    #[test]
    fn a_removed_row_is_one_remove() {
        let mut next = SIX.to_vec();
        next.remove(3);
        let (plan, rows) = run(&SIX, &next);
        assert_eq!(plan, Plan::Ops(vec![Op::Remove(3)]));
        assert_eq!(rows, next);
    }

    #[test]
    fn a_mostly_new_list_resets_once() {
        let next = [("x", 1), ("y", 2), ("z", 3), ("c", 3)];
        let (plan, rows) = run(&SIX, &next);
        assert!(matches!(plan, Plan::Reset(_)));
        assert_eq!(rows, next);
    }

    #[test]
    fn a_long_list_turned_round_resets_once() {
        let current: Vec<usize> = (0..1000).collect();
        let next: Vec<usize> = (0..1000).rev().collect();
        assert_eq!(plan(&current, next.clone(), |row| *row), Plan::Reset(next));
    }

    #[test]
    fn any_rearrangement_ends_equal_to_the_target() {
        let targets: Vec<Vec<Row>> = vec![
            vec![],
            SIX.iter().rev().copied().collect(),
            vec![("b", 2), ("c", 3), ("d", 4), ("e", 5), ("f", 6), ("a", 7)],
            vec![("a", 1), ("c", 3), ("g", 0), ("d", 4), ("e", 5), ("f", 6)],
            vec![("a", 1), ("d", 4), ("b", 2), ("c", 3), ("e", 5), ("f", 6)],
            vec![("f", 6), ("a", 1), ("b", 2), ("c", 3), ("d", 4), ("e", 5)],
        ];
        for target in targets {
            let (_, rows) = run(&SIX, &target);
            assert_eq!(rows, target);
        }
    }

    #[test]
    fn the_model_follows_the_plan() {
        let model: KeyedModel<Row, &'static str> = KeyedModel::new(|row| row.0);
        model.apply(SIX.to_vec());
        let next = vec![("a", 1), ("d", 4), ("b", 8), ("new", 0), ("e", 5)];
        model.apply(next.clone());
        assert_eq!(model.rows.iter().collect::<Vec<_>>(), next);
    }

    #[test]
    fn sliding_a_conversation_keeps_the_rows_that_stay() {
        use crate::chats::model::{STEP, WINDOW};
        let current: Vec<usize> = (STEP..STEP + WINDOW).collect();
        let earlier: Vec<usize> = (0..WINDOW).collect();
        assert!(matches!(plan(&current, earlier, |row| *row), Plan::Ops(_)));
    }
}
