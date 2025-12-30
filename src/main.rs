use anyhow::{Result, bail};
use regex::Regex;
use std::fs::File;
use std::os::unix::fs::FileExt;

struct SqliteSchemaEntry {
    obj_type: String, // because `type` is a Rust keyword
    name: String,
    tbl_name: String,
    rootpage: usize,
    sql: String,
}

struct Table {
    tbl_name: String,
    col_names: Vec<String>,
    rootpage_offset: usize,
}

impl Table {
    fn new(tbl_name: &str, sql: &str, offset: usize) -> Table {
        let open_brace = sql.find('(').unwrap();
        let close_brace = sql.find(')').unwrap();
        let mut col_names: Vec<String> = Vec::new();
        for part in sql[open_brace + 1..close_brace].split(',') {
            let col = part.split_whitespace().next().unwrap();
            col_names.push(col.to_string());
        }
        Table {
            tbl_name: tbl_name.to_string(),
            col_names: col_names,
            rootpage_offset: offset,
        }
    }

    fn col_indices_by_name(&self, col_names: &Vec<String>) -> Vec<usize> {
        col_names
            .iter()
            .map(|col| {
                self.col_names
                    .iter()
                    .position(|name| name == col)
                    .expect(&format!(
                        "Column '{}' not found in table '{}'",
                        col, self.tbl_name
                    ))
            })
            .collect()
    }
}

struct Row {
    serial_types: Vec<u8>,    // serial type of each column
    col_values: Vec<Vec<u8>>, // value of each column, in bytes
}

impl Row {
    fn value_to_string(serial_type: u8, value: &[u8]) -> String {
        if serial_type >= 13 && serial_type % 2 == 1 {
            return String::from_utf8(value.to_vec()).unwrap();
        }

        match serial_type {
            0x01 | 0x02 | 0x03 | 0x04 | 0x05 | 0x06 => {
                i64::from_be_bytes(value.try_into().unwrap()).to_string()
            }
            0x07 => {
                let float = f64::from_be_bytes(value.try_into().unwrap());
                float.to_string()
            }
            0x08 => String::from("0"),
            0x09 => String::from("1"),
            _ => unreachable!("invalid serial type: {}", serial_type),
        }
    }

    fn output_format(&self, columns: &[usize]) -> String {
        let result = columns
            .iter()
            .map(|&col_idx| {
                let col_value = &self.col_values[col_idx];
                let serial_type = self.serial_types[col_idx];
                Row::value_to_string(serial_type, col_value)
            })
            .collect::<Vec<String>>()
            .join("|");
        result.to_string()
    }
}

struct EqualCondition {
    col_name: String,
    value: String,
}

struct SelectQuery {
    tbl_name: String,
    is_count: bool,
    columns: Vec<String>,
    condition: Option<EqualCondition>,
}

impl SelectQuery {
    fn new(command: &str) -> SelectQuery {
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

const FILE_HEADER_LENGTH: usize = 100;
const FIRST_PAGE_HEADER_LENGTH: usize = 8;

/// Read the next big-endian varint from `data`.
/// Return the value, and number of bytes read and remaining slice.
fn read_next_be_varint(data: &[u8]) -> (u16, usize, &[u8]) {
    let length = data.len();
    let mut result: u16 = 0;
    for i in 0..length {
        let current = data[i] as u16;
        result = (result << 7) | (current & 0x7f);
        if (current & 0x80) == 0 {
            return (result, i + 1, &data[i + 1..]);
        }
    }
    // should not reach here
    (result, length, &[] as &[u8])
}

fn content_length_from_serial_code(code: u16) -> u16 {
    if code >= 12 && code % 2 == 0 {
        return (code - 12) / 2;
    }

    if code >= 13 && code % 2 == 1 {
        return (code - 13) / 2;
    }

    match code {
        0 => 0,
        1 => 1,
        2 => 2,
        3 => 3,
        4 => 4,
        5 => 6,
        7 => 8,
        8 => 0,
        9 => 0,
        _ => unreachable!("invalid serial code: {}", code),
    }
}

fn read_page_size(file: &mut File) -> u16 {
    let mut header: [u8; FILE_HEADER_LENGTH] = [0; FILE_HEADER_LENGTH];
    file.read_exact_at(&mut header, 0).unwrap();
    // The page size is stored at the 16th byte offset, using 2 bytes in big-endian order
    u16::from_be_bytes([header[16], header[17]])
}

fn read_schema_entry(page: &[u8], cell_offset: u16) -> SqliteSchemaEntry {
    let cell = &page[cell_offset as usize..];
    let rest: &[u8] = cell;
    // record size
    let (_, _, rest) = read_next_be_varint(rest);
    // rowid
    let (_, _, rest) = read_next_be_varint(rest);

    // record header size
    let (_, _, rest) = read_next_be_varint(rest);

    let (schema_type_serial_code, _, rest) = read_next_be_varint(rest);
    let schema_type_length = content_length_from_serial_code(schema_type_serial_code);

    let (schema_name_serial_code, _, rest) = read_next_be_varint(rest);
    let schema_name_length = content_length_from_serial_code(schema_name_serial_code);

    let (table_name_serial_code, _, rest) = read_next_be_varint(rest);
    let table_name_length = content_length_from_serial_code(table_name_serial_code);

    let (_, _, rest) = read_next_be_varint(rest);
    let rootpage_length: u16 = 1; // assume rootpage_serial_code is always 0x01

    let (sql_serial_code, _, rest) = read_next_be_varint(rest);
    let sql_length = content_length_from_serial_code(sql_serial_code);

    // obj_type
    let schema_type_offset: usize = 0;
    let schema_type_bytes =
        &rest[schema_type_offset..(schema_type_offset + schema_type_length as usize)];
    let schema_type = String::from_utf8(schema_type_bytes.to_vec()).unwrap();

    // name
    let schema_name_offset: usize = schema_type_length as usize;
    let schema_name_bytes =
        &rest[schema_name_offset..(schema_name_offset + schema_name_length as usize)];
    let schema_name = String::from_utf8(schema_name_bytes.to_vec()).unwrap();

    // table name
    let table_name_offset: usize = (schema_type_length + schema_name_length) as usize;
    let table_name_bytes =
        &rest[table_name_offset..(table_name_offset + table_name_length as usize)];
    let table_name = String::from_utf8(table_name_bytes.to_vec()).unwrap();

    // rootpage
    let rootpage_offset: usize =
        (schema_type_length + schema_name_length + table_name_length) as usize;
    let rootpage_bytes = rest[rootpage_offset];
    let rootpage = rootpage_bytes as usize;

    // sql
    let sql_offset =
        (schema_type_length + schema_name_length + table_name_length + rootpage_length) as usize;
    let sql_bytes = &rest[sql_offset..(sql_offset + sql_length as usize)];
    let sql = String::from_utf8(sql_bytes.to_vec()).unwrap();

    SqliteSchemaEntry {
        obj_type: schema_type,
        name: schema_name,
        tbl_name: table_name,
        rootpage: rootpage,
        sql: sql,
    }
}

fn read_all_schema_entries(file: &mut File) -> Vec<SqliteSchemaEntry> {
    let page_size = read_page_size(file);

    // because the first page includes the file header, so we need to read the first page from the offset 0
    let mut first_page: Vec<u8> = vec![0; page_size as usize];
    file.read_exact_at(&mut first_page, 0).unwrap();

    let first_page_header_offset = FILE_HEADER_LENGTH;
    let first_page_header =
        &first_page[first_page_header_offset..first_page_header_offset + FIRST_PAGE_HEADER_LENGTH];
    let num_cells: usize =
        u16::from_be_bytes([first_page_header[3], first_page_header[4]]) as usize;

    let cell_offsets_start = first_page_header_offset + FIRST_PAGE_HEADER_LENGTH;
    let mut cell_offsets: Vec<u16> = vec![0; num_cells];
    for i in 0..num_cells {
        cell_offsets[i] = u16::from_be_bytes([
            first_page[cell_offsets_start + i * 2],
            first_page[cell_offsets_start + i * 2 + 1],
        ]);
    }

    let mut entries: Vec<SqliteSchemaEntry> = Vec::new();
    for i in 0..num_cells {
        entries.push(read_schema_entry(&first_page, cell_offsets[i]));
    }
    entries
}

fn count_rows(file: &mut File, table: &Table) -> u16 {
    // assume 8-bytes
    let mut rootpage_header: [u8; 8] = [0; 8];
    file.read_exact_at(&mut rootpage_header, table.rootpage_offset as u64)
        .unwrap();
    // number of cells is number of rows
    u16::from_be_bytes([rootpage_header[3], rootpage_header[4]])
}

fn select_rows(file: &mut File, table: &Table) -> Vec<Row> {
    Vec::new()
}

fn handle_query(file: &mut File, table: &Table, query: &SelectQuery) {
    if query.is_count {
        println!("{}", count_rows(file, table));
    } else {
        let rows = select_rows(file, table);
        let col_indices = table.col_indices_by_name(&query.columns);
        let result = rows
            .iter()
            .map(|row| row.output_format(&col_indices))
            .collect::<Vec<String>>()
            .join("\n");
        println!("{}", result);
    }
}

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
            let mut file = File::open(db_path)?;
            let page_size = read_page_size(&mut file);

            // b-tree page header can be 8 or 12 bytes
            let mut first_page_header: [u8; FIRST_PAGE_HEADER_LENGTH] =
                [0; FIRST_PAGE_HEADER_LENGTH];
            file.read_exact_at(&mut first_page_header, 100)?;
            let num_cells: u16 = u16::from_be_bytes([first_page_header[3], first_page_header[4]]);

            // You can use print statements as follows for debugging, they'll be visible when running tests.
            eprintln!("Logs from your program will appear here!");

            println!("database page size: {}", page_size);
            println!("number of tables: {}", num_cells);
        }

        ".tables" => {
            let mut file = File::open(db_path)?;
            let all_entries = read_all_schema_entries(&mut file);
            let result = all_entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<&str>>()
                .join(" ");
            print!("{}", result);
        }

        command => {
            let mut file = File::open(db_path)?;
            let query = SelectQuery::new(command);
            let all_entries = read_all_schema_entries(&mut file);
            let entry = all_entries
                .iter()
                .find(|&entry| entry.tbl_name == query.tbl_name)
                .unwrap();
            let page_size = read_page_size(&mut file);
            let table_rootpage_offset = (entry.rootpage - 1) * (page_size as usize);
            let table = Table::new(&entry.tbl_name, &entry.sql, table_rootpage_offset);
            handle_query(&mut file, &table, &query);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let expected = (((0x42u16 << 7) | 0x11) << 7) | 0x00;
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
        assert_eq!(value2, (((0x7Fu16 << 7) | 0x01) << 7) | 0x01);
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
            serial_types: vec![0x09],
            col_values: vec![vec![]], // 0x09 maps to "1" regardless of value
        };
        let columns = vec![0];
        assert_eq!(row.output_format(&columns), "1");
    }

    #[test]
    fn test_output_format_multiple_columns() {
        // Serial types 0x08: "0", 0x09: "1"
        let row = Row {
            serial_types: vec![0x08, 0x09],
            col_values: vec![vec![], vec![]],
        };
        assert_eq!(row.output_format(&[0, 1]), "0|1");
    }

    #[test]
    fn test_output_format_text_column() {
        // Serial type 13: text value "foo"
        let row = Row {
            serial_types: vec![13],
            col_values: vec![b"foo".to_vec()],
        };
        assert_eq!(row.output_format(&[0]), "foo");
    }

    #[test]
    fn test_output_format_all_types() {
        // 0x09: "1", 0x08: "0", 13: text
        let row = Row {
            serial_types: vec![0x09, 0x08, 13],
            col_values: vec![vec![], vec![], b"abc".to_vec()],
        };
        assert_eq!(row.output_format(&[2, 0, 1]), "abc|1|0");
    }
}
