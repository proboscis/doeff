//! The limit on the list: at most `LIMIT` items over crate items, tables, views together.
//!
//! What is over is dropped in a fixed order: the items of dependency crates from the back come first, views from the back next, tables from the back after them, the
//! items of changed crates from the back last. The number dropped is written as `omitted`, together with the files that were not read.

use super::wire::{Crate, Extracted, Role, Store, Table, View};

/// The most items one inventory holds.
pub(super) const LIMIT: usize = 4000;

/// Everything collected, before the limit.
pub(super) struct Collected {
    pub(super) crates: Vec<Crate>,
    pub(super) tables: Vec<Table>,
    pub(super) views: Vec<View>,
    /// The Rust files the read budget kept from being read.
    pub(super) unread: usize,
}

impl Collected {
    /// The number of items over crates, tables, views together.
    fn total(&self) -> usize {
        self.crates.iter().map(|one| one.items.len()).sum::<usize>() + self.tables.len() + self.views.len()
    }
}

/// The crates with up to `excess` items of `role` taken off from the last crate's last item backwards, with the count taken.
/// A crate left with no items goes. Crates of the other role stay as they are.
fn trimmed(crates: Vec<Crate>, role: Role, excess: usize) -> (Vec<Crate>, usize) {
    let mut left = excess;
    let mut kept = Vec::new();
    for mut one in crates.into_iter().rev() {
        let taken = if one.role == role { left.min(one.items.len()) } else { 0 };
        left -= taken;
        one.items.truncate(one.items.len() - taken);
        if taken == 0 || !one.items.is_empty() {
            kept.push(one);
        }
    }
    kept.reverse();
    (kept, excess - left)
}

impl Collected {
    /// The list cut to `limit` items (the same input gives the same list).
    pub(super) fn capped(self, limit: usize) -> Extracted {
        let before = self.total();
        let unread = self.unread;
        let Collected { mut crates, mut tables, mut views, .. } = self;
        let mut excess = before.saturating_sub(limit);
        if excess > 0 {
            let (kept, dropped) = trimmed(crates, Role::Dependency, excess);
            crates = kept;
            excess -= dropped;
        }
        let view_cut = excess.min(views.len());
        views.truncate(views.len() - view_cut);
        excess -= view_cut;
        let table_cut = excess.min(tables.len());
        tables.truncate(tables.len() - table_cut);
        excess -= table_cut;
        if excess > 0 {
            crates = trimmed(crates, Role::Changed, excess).0;
        }
        let kept = Collected { crates, tables, views, unread };
        let omitted = before - kept.total() + unread;
        let stores = kept.tables.into_iter().map(Store::Table).chain(kept.views.into_iter().map(Store::View)).collect();
        Extracted { crates: kept.crates, stores, omitted }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::wire::{Item, Kind};

    fn crate_of(name: &str, role: Role, count: usize) -> Crate {
        let items = (0..count).map(|at| Item { kind: Kind::Struct, name: format!("{}{}", name, at), path: "p.rs".to_string(), line: 1, variants: None }).collect();
        Crate { name: name.to_string(), role, dir: name.to_string(), items }
    }

    fn collected() -> Collected {
        Collected { crates: vec![crate_of("c1", Role::Changed, 3), crate_of("d1", Role::Dependency, 2), crate_of("d2", Role::Dependency, 4)], tables: Vec::new(), views: Vec::new(), unread: 0 }
    }

    fn shape(list: &Extracted) -> Vec<(&str, usize)> {
        list.crates.iter().map(|one| (one.name.as_str(), one.items.len())).collect()
    }

    #[test]
    fn the_limit_drops_dependency_items_from_the_back_and_counts_them() {
        assert_eq!(collected().capped(9).omitted, 0, "within the limit nothing is dropped");
        assert_eq!(shape(&collected().capped(8)), vec![("c1", 3), ("d1", 2), ("d2", 3)]);
        let four = collected().capped(4);
        assert_eq!(shape(&four), vec![("c1", 3), ("d1", 1)]);
        assert_eq!(four.omitted, 5);
        assert_eq!(four.crates[1].items[0].name, "d10");
        assert_eq!(shape(&collected().capped(3)), vec![("c1", 3)], "a dependency with every item dropped goes");
        let two = collected().capped(2);
        assert_eq!((shape(&two), two.omitted), (vec![("c1", 2)], 7), "when the dependencies are used up, the changed crate's last items go");
        assert_eq!(collected().capped(4), collected().capped(4));
    }

    #[test]
    fn files_the_read_budget_kept_unread_are_added_to_omitted() {
        let mut list = collected();
        list.unread = 3;
        assert_eq!(list.capped(9).omitted, 3, "nothing is cut by the limit");
        let mut cut = collected();
        cut.unread = 3;
        assert_eq!(cut.capped(4).omitted, 8, "5 items dropped by the limit and 3 files unread");
    }

    #[test]
    fn views_then_tables_go_before_the_items_of_a_changed_crate() {
        let table = |name: &str| Table { name: name.to_string(), columns: Vec::new() };
        let view = |name: &str| View { name: name.to_string(), path: "a.sql".to_string() };
        let collected = || Collected { crates: vec![crate_of("c1", Role::Changed, 2)], tables: vec![table("t1"), table("t2")], views: vec![view("v1"), view("v2")], unread: 0 };
        let names = |list: &Extracted| {
            list.stores
                .iter()
                .map(|store| match store {
                    Store::Table(table) => table.name.clone(),
                    Store::View(view) => view.name.clone(),
                })
                .collect::<Vec<String>>()
        };
        assert_eq!(names(&collected().capped(5)), vec!["t1", "t2", "v1"]);
        assert_eq!(names(&collected().capped(3)), vec!["t1"]);
        let one = collected().capped(1);
        assert_eq!((shape(&one), names(&one), one.omitted), (vec![("c1", 1)], Vec::<String>::new(), 5));
    }
}
