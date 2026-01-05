mod common;
mod database;
mod page;
mod query;
mod record;
mod schema;

use anyhow::{Result, bail};
use std::fs::File;

use crate::page::{Page, read_page_size};
use database::Database;
use query::SelectQuery;

fn main() -> Result<()> {
    // Parse arguments
    let args = std::env::args().collect::<Vec<_>>();
    match args.len() {
        0 | 1 => bail!("Missing <database path> and <command>"),
        2 => bail!("Missing <command>"),
        _ => {}
    }

    // Parse command and act accordingly
    let db_path = &args[1];
    let command = &args[2];
    match command.as_str() {
        ".dbinfo" => {
            let mut file = File::open(db_path).unwrap();
            let page_size = read_page_size(&mut file);
            let first_page = Page::read(&mut file, 1, page_size);

            // You can use print statements as follows for debugging, they'll be visible when running tests.
            eprintln!("Logs from your program will appear here!");

            println!("database page size: {}", page_size);
            println!("number of tables: {}", first_page.header.num_cells);
        }

        ".tables" => {
            let mut file = File::open(db_path)?;
            let database = Database::new(&mut file);
            let result = database
                .schema_entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<&str>>()
                .join(" ");
            print!("{}", result);
        }

        command => {
            let mut file = File::open(db_path)?;
            let query = SelectQuery::new(command);
            let database = Database::new(&mut file);
            let table = database.table_by_name(&query.tbl_name);
            query::handle_query(&mut file, &database, &table, &query);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::read_next_be_varint;
    use crate::page::Row;
    use crate::schema::Column;

    #[test]
    fn test_read_next_be_varint_single_byte() {
        let input = [0x05u8];
        let (value, _, rest) = read_next_be_varint(&input);
        assert_eq!(value, 5);
        assert_eq!(rest, &[]);
    }

    #[test]
    fn test_read_next_be_varint_two_bytes() {
        // 0x81 0x05 means: ((0x01)<<7 | 0x05) = (0x01 << 7) | 0x05 = 0x80 | 0x05 = 0x85
        let input = [0x81, 0x05];
        let (value, _, rest) = read_next_be_varint(&input);
        assert_eq!(value, 133);
        assert_eq!(rest, &[]);
    }

    #[test]
    fn test_read_next_be_varint_various_sequences() {
        // 0xC2, 0x91, 0x00 -> (0x42 << 14) | (0x11 << 7) | 0x00
        let input = [0xC2, 0x91, 0x00];
        let (value, _, rest) = read_next_be_varint(&input);
        let expected = ((0x42i64 << 14) | (0x11i64 << 7)) | 0x00i64;
        assert_eq!(value, expected);
        assert_eq!(rest, &[]);
    }

    #[test]
    fn test_read_next_be_varint_rest_slice() {
        let input = [0x05, 0xFF, 0x81, 0x01];
        // Should only read first varint, 0x05
        let (value, _, rest) = read_next_be_varint(&input);
        assert_eq!(value, 5);
        assert_eq!(rest, &input[1..]);
        // Read next varint from rest
        let (value2, _, rest2) = read_next_be_varint(rest);
        // [0xFF, 0x81, 0x01]: should read 0x7F, as 0xFF & 0x7F = 0x7F, but msb not clear, then 0x81 & 0x7F = 0x01, msb set, so go again, 0x01 & 0x7F = 0x01, msb not set, so stop there
        // Actually, the code interprets each byte with msb set as continuation, with each 7 bits appended on the right for each new byte, so:
        // 0xFF: msb set, rest = 0x7F
        // 0x81: msb set, rest = 0x01
        // 0x01: msb not set, rest = 0x01
        // Calculation:
        // (((0x7F << 7) | 0x01) << 7) | 0x01 = ((0x3F80 | 0x01) << 7) | 0x01 = (0x3F81 << 7) | 0x01 = 0x1FC080 | 0x01 = 0x1FC081
        assert_eq!(value2, ((((0x7Fi64 << 7) | 0x01) << 7) | 0x01) as i64);
        assert_eq!(rest2, &[]);
    }

    #[test]
    fn test_read_next_be_varint_empty_slice() {
        let input = [];
        let (value, _, rest) = read_next_be_varint(&input);
        assert_eq!(value, 0);
        assert_eq!(rest, &[]);
    }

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
    fn test_output_format_single_column() {
        let row = Row {
            row_id: 10,
            serial_types: vec![0x09],
            col_values: vec![vec![]], // 0x09 maps to "1" regardless of value
        };
        let col = Column {
            name: "col".to_string(),
            order: 0,
            is_primary_key: false,
        };
        let columns = vec![&col];
        assert_eq!(row.output_format(&columns), "1");
    }

    #[test]
    fn test_output_format_multiple_columns() {
        // Serial types 0x08: "0", 0x09: "1"
        let row = Row {
            row_id: 10,
            serial_types: vec![0x08, 0x09],
            col_values: vec![vec![], vec![]],
        };
        let col1 = Column {
            name: "col1".to_string(),
            order: 0,
            is_primary_key: false,
        };
        let col2 = Column {
            name: "col2".to_string(),
            order: 1,
            is_primary_key: false,
        };
        assert_eq!(row.output_format(&vec![&col1, &col2]), "0|1");
    }

    #[test]
    fn test_output_format_text_column() {
        // Serial type 13: text value "foo"
        let row = Row {
            row_id: 10,
            serial_types: vec![13],
            col_values: vec![b"foo".to_vec()],
        };
        let col = Column {
            name: "col".to_string(),
            order: 0,
            is_primary_key: false,
        };
        assert_eq!(row.output_format(&vec![&col]), "foo");
    }

    #[test]
    fn test_output_format_all_types() {
        // 0x09: "1", 0x08: "0", 13: text
        let row = Row {
            row_id: 10,
            serial_types: vec![0x09, 0x08, 13],
            col_values: vec![vec![], vec![], b"abc".to_vec()],
        };
        let col1 = Column {
            name: "col1".to_string(),
            order: 0,
            is_primary_key: false,
        };
        let col2 = Column {
            name: "col2".to_string(),
            order: 1,
            is_primary_key: false,
        };
        let col3 = Column {
            name: "col3".to_string(),
            order: 2,
            is_primary_key: false,
        };
        assert_eq!(row.output_format(&vec![&col3, &col1, &col2]), "abc|1|0");
    }
}
