use crate::common::value_to_string;
use crate::database::Database;
use crate::page::{
    CellIndexBtreeInterior, CellTableBtreeLeaf, PAGE_TYPE_INDEX_BTREE_INTERIOR,
    PAGE_TYPE_INDEX_BTREE_LEAF, PAGE_TYPE_TABLE_BTREE_INTERIOR, PAGE_TYPE_TABLE_BTREE_LEAF, Page,
};
use crate::schema::{Column, Table, TableIndex};
use regex::Regex;
use std::collections::HashSet;
use std::fs::File;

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

fn count_rows(file: &mut File, database: &Database, table: &Table) -> u16 {
    let page = Page::read(file, table.rootpage, database.page_size);
    count_rows_for_page(file, database, &page)
}

fn count_rows_for_page(file: &mut File, database: &Database, page: &Page) -> u16 {
    match page.header.page_type {
        PAGE_TYPE_TABLE_BTREE_LEAF => page.header.num_cells,

        PAGE_TYPE_TABLE_BTREE_INTERIOR => {
            let cells = page.read_cells_table_btree_interior();
            let mut child_page_numbers: Vec<u32> = Vec::with_capacity(cells.len() + 1);
            cells.iter().for_each(|cell| {
                child_page_numbers.push(cell.left_child_page_number);
            });
            child_page_numbers.push(page.header.right_most_page_number.unwrap());

            child_page_numbers
                .into_iter()
                .map(|page_number| {
                    let page = Page::read(file, page_number, database.page_size);
                    count_rows_for_page(file, database, &page)
                })
                .sum()
        }

        _ => unreachable!("invalid page type: {}", page.header.page_type),
    }
}

fn scan_rows_by_query_for_page(
    file: &mut File,
    database: &Database,
    table: &Table,
    query: &SelectQuery,
    page: &Page,
) -> Vec<CellTableBtreeLeaf> {
    match page.header.page_type {
        PAGE_TYPE_TABLE_BTREE_LEAF => {
            let column = query
                .condition
                .as_ref()
                .map(|cond| table.column_by_name(&cond.col_name));
            let mut rows: Vec<CellTableBtreeLeaf> = page.read_cells_table_btree_leaf();
            rows.retain(|row| {
                if let Some(cond) = &query.condition {
                    row_match_column_value(row, column.unwrap(), &cond.value)
                } else {
                    true
                }
            });
            rows
        }

        PAGE_TYPE_TABLE_BTREE_INTERIOR => {
            let cells = page.read_cells_table_btree_interior();
            let mut child_page_numbers: Vec<u32> = Vec::with_capacity(cells.len() + 1);
            cells.iter().for_each(|cell| {
                child_page_numbers.push(cell.left_child_page_number);
            });
            child_page_numbers.push(page.header.right_most_page_number.unwrap());

            child_page_numbers
                .into_iter()
                .map(|page_number| {
                    let page = Page::read(file, page_number, database.page_size);
                    scan_rows_by_query_for_page(file, database, table, query, &page)
                })
                // this could potentially allocate a lot of memory if the result has many rows
                .flatten()
                .collect()
        }

        _ => unreachable!("invalid page type: {}", page.header.page_type),
    }
}

fn scan_rows_by_query(
    file: &mut File,
    database: &Database,
    table: &Table,
    query: &SelectQuery,
) -> Vec<CellTableBtreeLeaf> {
    let page = Page::read(file, table.rootpage, database.page_size);
    scan_rows_by_query_for_page(file, database, table, query, &page)
}

fn row_ids_for_index_page(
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

fn filter_rows_by_row_ids_for_page(
    file: &mut File,
    database: &Database,
    table: &Table,
    page: &Page,
    row_ids: &[u64],
) -> Vec<CellTableBtreeLeaf> {
    match page.header.page_type {
        PAGE_TYPE_TABLE_BTREE_LEAF => {
            let row_ids_set: HashSet<u64> = row_ids.iter().cloned().collect();
            let mut rows: Vec<CellTableBtreeLeaf> = page.read_cells_table_btree_leaf();
            rows.retain(|row| row_ids_set.contains(&row.row_id));
            rows
        }

        PAGE_TYPE_TABLE_BTREE_INTERIOR => {
            let mut rows: Vec<CellTableBtreeLeaf> = Vec::new();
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

            // any remaining candidate row ids are potentially in the right most page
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

fn filter_rows(
    file: &mut File,
    database: &Database,
    table: &Table,
    query: &SelectQuery,
    index: &TableIndex,
) -> Vec<CellTableBtreeLeaf> {
    let index_page = Page::read(file, index.rootpage, database.page_size);

    let mut row_ids = row_ids_for_index_page(
        file,
        database,
        table,
        query.condition.as_ref().unwrap(),
        &index_page,
    );
    // this is important for key partitioning logic in filter_rows_by_row_ids_for_page
    row_ids.sort();

    let data_page = Page::read(file, table.rootpage, database.page_size);
    filter_rows_by_row_ids_for_page(file, database, table, &data_page, &row_ids)
}

fn scan_or_filter_rows(
    file: &mut File,
    database: &Database,
    table: &Table,
    query: &SelectQuery,
) -> Vec<CellTableBtreeLeaf> {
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
    let select_columns = table.columns_by_names(&query.columns);
    let result = rows
        .iter()
        .map(|row| output_row(row, &select_columns))
        .collect::<Vec<String>>()
        .join("\n");
    println!("{}", result);
}

fn row_match_column_value(row: &CellTableBtreeLeaf, col: &Column, value: &str) -> bool {
    let col_value = &row.payload.raw_columns[col.order];
    let serial_type = row.payload.header.serial_types[col.order];
    value_to_string(serial_type, col_value) == value
}

fn output_row(row: &CellTableBtreeLeaf, columns: &Vec<&Column>) -> String {
    let result = columns
        .iter()
        .map(|&col| {
            if col.is_primary_key {
                return row.row_id.to_string();
            }
            let col_value = &row.payload.raw_columns[col.order];
            let serial_type = row.payload.header.serial_types[col.order];
            value_to_string(serial_type, col_value)
        })
        .collect::<Vec<String>>()
        .join("|");
    result.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_sql_query_multi_columns() {
        let query = SelectQuery::new("SELECT name, color FROM apples");
        assert_eq!(query.tbl_name, "apples");
        assert!(!query.is_count);
        assert_eq!(query.columns, vec!["name", "color"]);
        assert!(query.condition.is_none());
    }

    #[test]
    fn test_parse_sql_query_count() {
        let query = SelectQuery::new("SELECT COUNT(*) FROM apples");
        assert_eq!(query.tbl_name, "apples");
        assert!(query.is_count);
        assert!(query.condition.is_none());
    }

    #[test]
    fn test_parse_sql_query_with_where_clause() {
        let query = SelectQuery::new("SELECT name, color FROM apples WHERE color = 'Yellow'");
        assert_eq!(query.tbl_name, "apples");
        assert!(!query.is_count);
        assert_eq!(query.columns, vec!["name", "color"]);
        assert!(query.condition.is_some());
        let cond = query.condition.unwrap();
        assert_eq!(cond.col_name, "color");
        assert_eq!(cond.value, "Yellow");
    }

    #[test]
    fn test_output_row_single_column() {
        use crate::page::CellTableBtreeLeaf;
        use crate::record::{RecordFormat, RecordFormatHeader};

        let row = CellTableBtreeLeaf {
            num_of_bytes: 0,
            row_id: 10,
            payload: RecordFormat {
                header: RecordFormatHeader {
                    header_size: 3,
                    serial_types: vec![0x09],
                },
                raw_columns: vec![vec![]], // 0x09 maps to "1" regardless of value
            },
        };
        let col = crate::schema::Column {
            name: "col".to_string(),
            order: 0,
            is_primary_key: false,
        };
        let columns = vec![&col];
        assert_eq!(output_row(&row, &columns), "1");
    }

    #[test]
    fn test_output_row_multiple_columns() {
        use crate::page::CellTableBtreeLeaf;
        use crate::record::{RecordFormat, RecordFormatHeader};

        // Serial types 0x08: "0", 0x09: "1"
        let row = CellTableBtreeLeaf {
            num_of_bytes: 0,
            row_id: 10,
            payload: RecordFormat {
                header: RecordFormatHeader {
                    header_size: 4,
                    serial_types: vec![0x08, 0x09],
                },
                raw_columns: vec![vec![], vec![]],
            },
        };
        let col1 = crate::schema::Column {
            name: "col1".to_string(),
            order: 0,
            is_primary_key: false,
        };
        let col2 = crate::schema::Column {
            name: "col2".to_string(),
            order: 1,
            is_primary_key: false,
        };
        assert_eq!(output_row(&row, &vec![&col1, &col2]), "0|1");
    }

    #[test]
    fn test_output_row_text_column() {
        use crate::page::CellTableBtreeLeaf;
        use crate::record::{RecordFormat, RecordFormatHeader};

        // Serial type 13: text value "foo"
        let row = CellTableBtreeLeaf {
            num_of_bytes: 0,
            row_id: 10,
            payload: RecordFormat {
                header: RecordFormatHeader {
                    header_size: 4,
                    serial_types: vec![13],
                },
                raw_columns: vec![b"foo".to_vec()],
            },
        };
        let col = crate::schema::Column {
            name: "col".to_string(),
            order: 0,
            is_primary_key: false,
        };
        assert_eq!(output_row(&row, &vec![&col]), "foo");
    }

    #[test]
    fn test_output_row_all_types() {
        use crate::page::CellTableBtreeLeaf;
        use crate::record::{RecordFormat, RecordFormatHeader};

        // 0x09: "1", 0x08: "0", 13: text
        let row = CellTableBtreeLeaf {
            num_of_bytes: 0,
            row_id: 10,
            payload: RecordFormat {
                header: RecordFormatHeader {
                    header_size: 5,
                    serial_types: vec![0x09, 0x08, 13],
                },
                raw_columns: vec![vec![], vec![], b"abc".to_vec()],
            },
        };
        let col1 = crate::schema::Column {
            name: "col1".to_string(),
            order: 0,
            is_primary_key: false,
        };
        let col2 = crate::schema::Column {
            name: "col2".to_string(),
            order: 1,
            is_primary_key: false,
        };
        let col3 = crate::schema::Column {
            name: "col3".to_string(),
            order: 2,
            is_primary_key: false,
        };
        assert_eq!(output_row(&row, &vec![&col3, &col1, &col2]), "abc|1|0");
    }
}
