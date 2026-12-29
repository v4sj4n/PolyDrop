//! A list whose rows stay in place while the service sends updates, so a button
//! under the pointer is never swapped out in the middle of a click.

use std::cell::RefCell;

use gtk::prelude::*;

pub trait Row {
    fn widget(&self) -> &gtk::Widget;
}

pub struct List<R> {
    pub widget: gtk::ListBox,
    rows: RefCell<Vec<(String, R)>>,
}

impl<R: Row> List<R> {
    pub fn new() -> Self {
        Self {
            widget: gtk::ListBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .css_classes(["boxed-list"])
                .build(),
            rows: RefCell::new(Vec::new()),
        }
    }

    /// Shows one row for each item, and keeps the rows of items it already shows.
    pub fn sync<T>(
        &self,
        items: &[T],
        key: impl Fn(&T) -> &str,
        create: impl Fn(&T) -> R,
        update: impl Fn(&R, &T),
    ) {
        let mut rows = self.rows.borrow_mut();
        rows.retain(|(id, row)| {
            let keep = items.iter().any(|item| key(item) == id);
            if !keep {
                self.widget.remove(row.widget());
            }
            keep
        });
        for (at, item) in items.iter().enumerate() {
            match rows.iter().position(|(id, _)| id == key(item)) {
                Some(found) if found == at => {}
                Some(found) => {
                    let moved = rows.remove(found);
                    self.widget.remove(moved.1.widget());
                    self.widget.insert(moved.1.widget(), at as i32);
                    rows.insert(at, moved);
                }
                None => {
                    let row = create(item);
                    self.widget.insert(row.widget(), at as i32);
                    rows.insert(at, (key(item).to_owned(), row));
                }
            }
            update(&rows[at].1, item);
        }
        self.widget.set_visible(!items.is_empty());
    }
}
