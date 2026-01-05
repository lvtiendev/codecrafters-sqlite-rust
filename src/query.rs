use crate::database::Database;
use crate::page::{
    CellIndexBtreeInterior, PAGE_HEADER_LENGTH_BASE, PAGE_TYPE_INDEX_BTREE_INTERIOR,
    PAGE_TYPE_INDEX_BTREE_LEAF, PAGE_TYPE_TABLE_BTREE_INTERIOR, PAGE_TYPE_TABLE_BTREE_LEAF, Page,
    Row,
};
use crate::schema::{Table, TableIndex};
use regex::Regex;
use std::collections::HashSet;
use std::fs::File;
use std::os::unix::fs::FileExt;

#[derive(Debug)]
pub struct EqualCondition {
    pub col_name: String,
    pub value: String,
}

#[derive(Debug)]
pub struct SelectQuery {
    pub tbl_name: String,
    pub is_count: bool,
    pub columns: Vec<String>,
    pub condition: Option<EqualCondition>,
}

impl SelectQuery {
    pub fn new(command: &str) -> SelectQuery {
        let re = Regex::new(r"(?i)SELECT\s+(?P<cols>.+?)\s+FROM\s+(?P<table>\w+)(?:\s+WHERE\s+(?P<w_col>\w+)\s*=\s*'(?P<w_val>[^']+)')?").unwrap();

        let caps = re
            .captures(command)
            .expect("SQL query did not match expected SELECT format");

        let columns_raw = &caps["cols"];
        let (columns, is_count) = match columns_raw.to_uppercase().as_str() {
            "COUNT(*)" => (Vec::<String>::new(), true),
            _ => (
                columns_raw
                    .split(',')
                    .map(|s| String::from(s.trim()))
                    .collect(),
                false,
            ),
        };

        let table = String::from(&caps["table"]);

        let condition: Option<EqualCondition> =
            caps.name("w_col").map(|col_match| EqualCondition {
                col_name: col_match.as_str().to_string(),
                value: caps.name("w_val").unwrap().as_str().to_string(),
            });

        SelectQuery {
            tbl_name: table,
            is_count: is_count,
            columns: columns,
            condition: condition,
        }
    }
}

pub fn count_rows(file: &mut File, database: &Database, table: &Table) -> u16 {
    let rootpage_offset = (table.rootpage - 1) as u64 * database.page_size as u64;
    let mut rootpage_header: [u8; PAGE_HEADER_LENGTH_BASE] = [0; PAGE_HEADER_LENGTH_BASE];
    file.read_exact_at(&mut rootpage_header, rootpage_offset)
        .unwrap();
    // assuming this is a btree leaf page, number of cells is number of rows
    u16::from_be_bytes([rootpage_header[3], rootpage_header[4]])
}

pub fn scan_rows_by_query_for_page(
    file: &mut File,
    database: &Database,
    table: &Table,
    query: &SelectQuery,
    page: &Page,
) -> Vec<Row> {
    match page.header.page_type {
        PAGE_TYPE_TABLE_BTREE_LEAF => {
            let col_idx = query
                .condition
                .as_ref()
                .map(|cond| table.column_by_name(&cond.col_name));
            page.read_cells_table_btree_leaf()
                .into_iter()
                .map(Row::from_cell)
                .filter(|row| {
                    if let Some(cond) = &query.condition {
                        row.match_column(col_idx.unwrap(), &cond.value)
                    } else {
                        true
                    }
                })
                .collect()
        }

        PAGE_TYPE_TABLE_BTREE_INTERIOR => {
            let mut child_page_numbers: Vec<u32> = page
                .read_cells_table_btree_interior()
                .into_iter()
                .map(|interior| interior.left_child_page_number)
                .collect();
            child_page_numbers.push(page.header.right_most_page_number.unwrap());

            child_page_numbers
                .into_iter()
                .map(|page_number| {
                    let page = Page::read(file, page_number, database.page_size);
                    scan_rows_by_query_for_page(file, database, table, query, &page)
                })
                .flatten()
                .collect()
        }

        _ => unreachable!("invalid page type: {}", page.header.page_type),
    }
}

pub fn scan_rows_by_query(
    file: &mut File,
    database: &Database,
    table: &Table,
    query: &SelectQuery,
) -> Vec<Row> {
    let page = Page::read(file, table.rootpage, database.page_size);
    scan_rows_by_query_for_page(file, database, table, query, &page)
}

pub fn row_ids_for_index_page(
    file: &mut File,
    database: &Database,
    table: &Table,
    cond: &EqualCondition,
    page: &Page,
) -> Vec<u64> {
    match page.header.page_type {
        PAGE_TYPE_INDEX_BTREE_LEAF => {
            let cells = page.read_cells_index_btree_leaf();
            let row_ids = cells
                .into_iter()
                .filter(|c| c.index_value.value_as_string == cond.value)
                .map(|c| c.index_value.row_id)
                .collect();

            row_ids
        }

        PAGE_TYPE_INDEX_BTREE_INTERIOR => {
            let right_most = page.header.right_most_page_number.unwrap();
            let cells = page.read_cells_index_btree_interior();

            let chosen_cells: Vec<CellIndexBtreeInterior> = cells
                .into_iter()
                .filter(|c| c.index_value.value_as_string >= cond.value)
                .collect();

            let row_ids_from_chosen_cells: Vec<u64> = chosen_cells
                .iter()
                .filter(|c| c.index_value.value_as_string == cond.value)
                .map(|c| c.index_value.row_id)
                .collect();

            let mut child_page_numbers: Vec<u32> = chosen_cells
                .iter()
                .map(|c| c.left_child_page_number)
                .collect();
            child_page_numbers.push(right_most);

            let mut row_ids: Vec<u64> = child_page_numbers
                .into_iter()
                .map(|page_number| {
                    let page = Page::read(file, page_number, database.page_size);
                    row_ids_for_index_page(file, database, table, cond, &page)
                })
                .flatten()
                .collect();

            row_ids.extend(row_ids_from_chosen_cells.iter());
            row_ids
        }

        _ => unreachable!("invalid page type: {}", page.header.page_type),
    }
}

pub fn filter_rows_by_row_ids_for_page(
    file: &mut File,
    database: &Database,
    table: &Table,
    page: &Page,
    row_ids: &[u64],
) -> Vec<Row> {
    match page.header.page_type {
        PAGE_TYPE_TABLE_BTREE_LEAF => {
            let row_ids_set: HashSet<u64> = row_ids.iter().cloned().collect();
            page.read_cells_table_btree_leaf()
                .into_iter()
                .filter(|cell| row_ids_set.contains(&cell.row_id))
                .map(Row::from_cell)
                .collect()
        }

        PAGE_TYPE_TABLE_BTREE_INTERIOR => {
            let mut rows: Vec<Row> = Vec::new();
            let mut candidates = row_ids.to_vec();

            let cells = page.read_cells_table_btree_interior();
            cells.into_iter().for_each(|cell| {
                let key = cell.integer_key;
                let (current_row_ids, next_row_ids): (Vec<u64>, Vec<u64>) =
                    candidates.iter().partition(|&&id| id <= key);
                candidates = next_row_ids;
                if !current_row_ids.is_empty() {
                    let page = Page::read(file, cell.left_child_page_number, database.page_size);
                    rows.extend(filter_rows_by_row_ids_for_page(
                        file,
                        database,
                        table,
                        &page,
                        &current_row_ids,
                    ));
                }
            });

            if !candidates.is_empty() {
                let page = Page::read(
                    file,
                    page.header.right_most_page_number.unwrap(),
                    database.page_size,
                );
                rows.extend(filter_rows_by_row_ids_for_page(
                    file,
                    database,
                    table,
                    &page,
                    &candidates,
                ));
            }

            rows
        }

        _ => unreachable!("invalid page type: {}", page.header.page_type),
    }
}

pub fn filter_rows(
    file: &mut File,
    database: &Database,
    table: &Table,
    query: &SelectQuery,
    index: &TableIndex,
) -> Vec<Row> {
    let index_page = Page::read(file, index.rootpage, database.page_size);

    let mut row_ids = row_ids_for_index_page(
        file,
        database,
        table,
        query.condition.as_ref().unwrap(),
        &index_page,
    );
    row_ids.sort();

    let data_page = Page::read(file, table.rootpage, database.page_size);
    filter_rows_by_row_ids_for_page(file, database, table, &data_page, &row_ids)
}

pub fn scan_or_filter_rows(
    file: &mut File,
    database: &Database,
    table: &Table,
    query: &SelectQuery,
) -> Vec<Row> {
    if let Some(cond) = &query.condition {
        let index = database.index_by_table(&table.tbl_name, &cond.col_name);
        if let Some(index) = index {
            return filter_rows(file, database, table, query, &index);
        }
    }
    scan_rows_by_query(file, database, table, query)
}

pub fn handle_query(file: &mut File, database: &Database, table: &Table, query: &SelectQuery) {
    if query.is_count {
        println!("{}", count_rows(file, database, table));
        return;
    }
    let rows = scan_or_filter_rows(file, database, table, query);
    let columns = table.columns_by_names(&query.columns);
    let result = rows
        .iter()
        .map(|row| row.output_format(&columns))
        .collect::<Vec<String>>()
        .join("\n");
    println!("{}", result);
}
