use crate::page::{Page, read_page_size};
use crate::schema::{SCHEMA_OBJ_TYPE_INDEX, SqliteSchemaEntry, Table, TableIndex};
use std::fs::File;

#[derive(Debug)]
pub struct Database {
    pub schema_entries: Vec<SqliteSchemaEntry>,
    pub page_size: u16,
}

impl Database {
    pub fn new(file: &mut File) -> Database {
        let page_size = read_page_size(file);
        let page = Page::read(file, 1, page_size);
        let schema_entries = page
            .read_cells_table_btree_leaf()
            .into_iter()
            .map(|cell| SqliteSchemaEntry::from_cell(&cell))
            .collect();
        Database {
            schema_entries,
            page_size,
        }
    }

    pub fn table_by_name(&self, tbl_name: &str) -> Table {
        let entry = self
            .schema_entries
            .iter()
            .find(|&entry| entry.tbl_name == tbl_name)
            .unwrap();
        Table::new(&entry)
    }

    pub fn index_by_table(&self, tbl_name: &str, col_name: &str) -> Option<TableIndex> {
        for entry in self.schema_entries.iter() {
            if entry.obj_type == SCHEMA_OBJ_TYPE_INDEX && entry.tbl_name == tbl_name {
                let index = TableIndex::new(&entry);
                if index.column == col_name {
                    return Some(index);
                }
            }
        }
        None
    }
}
