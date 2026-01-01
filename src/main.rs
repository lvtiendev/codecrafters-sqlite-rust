use anyhow::{Result, bail};
use regex::Regex;
use std::fs::File;
use std::os::unix::fs::FileExt;

const FILE_HEADER_LENGTH: usize = 100;
const HEADER_LENGTH_BASE: usize = 8;
const HEADER_LENGTH_RIGHT_MOST_PAGE_NUMBER: usize = 4;

const PAGE_TYPE_TABLE_BTREE_LEAF: u8 = 0x0d;
const PAGE_TYPE_TABLE_BTREE_INTERIOR: u8 = 0x05;

struct PageHeader {
    page_type: u8,
    num_cells: u16,
    cell_content_offset: u16,
    right_most_page_number: Option<u16>,
}

struct Page {
    page_number: u16,
    header: PageHeader,
    cell_pointers: Vec<u16>,
    raw_page: Vec<u8>,
}

struct TableBtreeLeaf {
    num_of_bytes: u16,
    rowid: u16,
    record_format: RecordFormat,
}

struct TableBtreeInterior {
    left_child_page_number: u16,
    integer_key: u16,
}

struct RecordFormatHeader {
    header_size: u16,
    serial_types: Vec<u16>,
}

struct RecordFormat {
    header: RecordFormatHeader,
    raw_columns: Vec<Vec<u8>>,
}

struct SqliteSchemaEntry {
    obj_type: String, // because `type` is a Rust keyword
    name: String,
    tbl_name: String,
    rootpage: u16,
    sql: String,
}

impl SqliteSchemaEntry {
    fn from_cell(cell: &TableBtreeLeaf) -> SqliteSchemaEntry {
        let obj_type = String::from_utf8(cell.record_format.raw_columns[0].clone()).unwrap();
        let name = String::from_utf8(cell.record_format.raw_columns[1].clone()).unwrap();
        let tbl_name = String::from_utf8(cell.record_format.raw_columns[2].clone()).unwrap();
        // TODO: fix this
        let rootpage = cell.record_format.raw_columns[3][0] as u16;
        let sql = String::from_utf8(cell.record_format.raw_columns[4].clone()).unwrap();
        SqliteSchemaEntry {
            obj_type,
            name,
            tbl_name,
            rootpage,
            sql,
        }
    }
}

struct Column {
    name: String,
    is_primary_key: bool,
}

struct Table {
    tbl_name: String,
    columns: Vec<Column>,
    primary_key_col_index: usize,
    rootpage: u16,
}

impl Table {
    fn new(tbl_name: &str, sql: &str, rootpage: u16) -> Table {
        let open_brace = sql.find('(').unwrap();
        let close_brace = sql.find(')').unwrap();
        let columns: Vec<Column> = sql[open_brace + 1..close_brace]
            .split(',')
            .map(|part| {
                let name = part.split_whitespace().next().unwrap().to_string();
                let is_primary_key = part.to_uppercase().contains("PRIMARY KEY");
                Column {
                    name: name,
                    is_primary_key: is_primary_key,
                }
            })
            .collect();
        let primary_key_col_index = columns.iter().position(|col| col.is_primary_key).unwrap();
        Table {
            tbl_name: tbl_name.to_string(),
            columns: columns,
            primary_key_col_index: primary_key_col_index,
            rootpage: rootpage,
        }
    }

    fn col_indices_by_name(&self, col_names: &Vec<String>) -> Vec<usize> {
        col_names
            .iter()
            .map(|col| self.col_index_by_name(col))
            .collect()
    }

    fn col_index_by_name(&self, col_name: &str) -> usize {
        self.columns
            .iter()
            .position(|col| col.name == col_name)
            .expect(&format!(
                "Column '{}' not found in table '{}'",
                col_name, self.tbl_name
            ))
    }
}

struct Row {
    rowid: u16,
    serial_types: Vec<u16>,   // serial type of each column
    col_values: Vec<Vec<u8>>, // value of each column, in bytes
}

impl Row {
    fn from_cell(cell: TableBtreeLeaf) -> Row {
        Row {
            rowid: cell.rowid,
            serial_types: cell.record_format.header.serial_types,
            col_values: cell.record_format.raw_columns,
        }
    }

    fn value_to_string(serial_type: u16, value: &[u8]) -> String {
        if serial_type >= 13 && serial_type % 2 == 1 {
            return String::from_utf8(value.to_vec()).unwrap();
        }

        match serial_type {
            0x00 => String::from("NULL"),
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

    fn output_format(&self, columns: &[usize], primary_key_col_index: usize) -> String {
        let result = columns
            .iter()
            .map(|&col_idx| {
                if col_idx == primary_key_col_index {
                    return self.rowid.to_string();
                }
                let col_value = &self.col_values[col_idx];
                let serial_type = self.serial_types[col_idx];
                Row::value_to_string(serial_type, col_value)
            })
            .collect::<Vec<String>>()
            .join("|");
        result.to_string()
    }

    fn match_column(&self, col_idx: usize, value: &str) -> bool {
        if col_idx >= self.col_values.len() {
            return false;
        }
        let col_value = &self.col_values[col_idx];
        let serial_type = self.serial_types[col_idx];
        Row::value_to_string(serial_type, col_value) == value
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

fn num_bytes_from_serial_code(code: u16) -> u16 {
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

fn read_page(file: &mut File, page_number: u16, page_size: u16) -> Page {
    let is_first_page = page_number == 1;

    let mut raw_page: Vec<u8> = vec![0; page_size as usize];
    let page_offset: u64 = (page_number - 1) as u64 * page_size as u64;
    file.read_exact_at(&mut raw_page, page_offset as u64)
        .unwrap();

    let header_offset = if is_first_page { FILE_HEADER_LENGTH } else { 0 };

    // Read header, with optional right most page number
    let page_type = raw_page[header_offset];
    let header_length = if page_type == PAGE_TYPE_TABLE_BTREE_INTERIOR {
        HEADER_LENGTH_BASE + HEADER_LENGTH_RIGHT_MOST_PAGE_NUMBER
    } else {
        HEADER_LENGTH_BASE
    };
    let raw_header = &raw_page[header_offset..header_offset + header_length];
    let num_cells = u16::from_be_bytes([raw_header[3], raw_header[4]]);
    let cell_content_offset = u16::from_be_bytes([raw_header[5], raw_header[6]]);
    let right_most = if page_type == PAGE_TYPE_TABLE_BTREE_INTERIOR {
        Some(
            u32::from_be_bytes([raw_header[8], raw_header[9], raw_header[10], raw_header[11]])
                as u16,
        )
    } else {
        None
    };
    let header = PageHeader {
        page_type: page_type,
        num_cells: num_cells,
        cell_content_offset: cell_content_offset,
        right_most_page_number: right_most,
    };

    // Read cell pointers
    let cell_offsets_start = header_offset + header_length;
    let cell_pointers = (0..num_cells as usize)
        .map(|i| {
            u16::from_be_bytes([
                raw_page[cell_offsets_start + i * 2],
                raw_page[cell_offsets_start + i * 2 + 1],
            ])
        })
        .collect();

    Page {
        page_number: page_number,
        header: header,
        cell_pointers,
        raw_page: raw_page,
    }
}

fn read_cell_btree_leaf(page: &Page, cell_offset: u16) -> TableBtreeLeaf {
    let cell = &page.raw_page[cell_offset as usize..];
    let mut current_offset: usize = 0;

    let (num_of_bytes, read, _) = read_next_be_varint(&cell[current_offset..]);
    current_offset += read;

    let (row_id, read, _) = read_next_be_varint(&cell[current_offset..]);
    current_offset += read;

    let (record_format_header_size, read, _) = read_next_be_varint(&cell[current_offset..]);
    let header_offset_end = current_offset + record_format_header_size as usize;
    current_offset += read;

    let mut serial_types: Vec<u16> = Vec::new();
    let mut num_cols = 0;
    while current_offset < header_offset_end {
        let (serial_type, read, _) = read_next_be_varint(&cell[current_offset..]);
        serial_types.push(serial_type);
        current_offset += read;
        num_cols += 1;
    }

    let record_format_header = RecordFormatHeader {
        header_size: record_format_header_size,
        serial_types: serial_types,
    };

    let (raw_columns, _) = (0..num_cols).fold(
        (Vec::with_capacity(num_cols as usize), current_offset),
        |(mut cols, offset), i| {
            let content_length =
                num_bytes_from_serial_code(record_format_header.serial_types[i as usize]);
            let end = offset + content_length as usize;
            cols.push(cell[offset..end].to_vec());
            (cols, end)
        },
    );

    let record_format = RecordFormat {
        header: record_format_header,
        raw_columns,
    };

    TableBtreeLeaf {
        num_of_bytes: num_of_bytes,
        rowid: row_id,
        record_format,
    }
}

fn read_cell_btree_interior(page: &Page, cell_offset: u16) -> TableBtreeInterior {
    let cell = &page.raw_page[cell_offset as usize..];
    let left_child_page_number = u32::from_be_bytes([cell[0], cell[1], cell[2], cell[3]]) as u16;
    let (integer_key, _, _) = read_next_be_varint(&cell[4..]);
    TableBtreeInterior {
        left_child_page_number: left_child_page_number,
        integer_key: integer_key,
    }
}

fn read_cells_table_btree_leaf(page: &Page) -> Vec<TableBtreeLeaf> {
    (0..page.header.num_cells)
        .map(|i| read_cell_btree_leaf(&page, page.cell_pointers[i as usize]))
        .collect()
}

fn read_cells_table_btree_interior(page: &Page) -> Vec<TableBtreeInterior> {
    (0..page.header.num_cells)
        .map(|i| read_cell_btree_interior(&page, page.cell_pointers[i as usize]))
        .collect()
}

fn read_all_schema_entries(file: &mut File) -> Vec<SqliteSchemaEntry> {
    let page_size = read_page_size(file);
    let page = read_page(file, 1, page_size);
    read_cells_table_btree_leaf(&page)
        .into_iter()
        .map(|cell| SqliteSchemaEntry::from_cell(&cell))
        .collect()
}

fn count_rows(file: &mut File, table: &Table) -> u16 {
    let page_size = read_page_size(file);
    let rootpage_offset = (table.rootpage - 1) as u64 * page_size as u64;
    // assume 8-bytes
    let mut rootpage_header: [u8; 8] = [0; 8];
    file.read_exact_at(&mut rootpage_header, rootpage_offset)
        .unwrap();
    // number of cells is number of rows
    u16::from_be_bytes([rootpage_header[3], rootpage_header[4]])
}

fn select_rows_for_page(
    file: &mut File,
    table: &Table,
    query: &SelectQuery,
    page: &Page,
) -> Vec<Row> {
    match page.header.page_type {
        PAGE_TYPE_TABLE_BTREE_LEAF => {
            let col_idx = query
                .condition
                .as_ref()
                .map(|cond| table.col_index_by_name(&cond.col_name));
            read_cells_table_btree_leaf(page)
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
            let page_size = read_page_size(file);

            let mut child_page_numbers: Vec<u16> = read_cells_table_btree_interior(page)
                .into_iter()
                .map(|interior| interior.left_child_page_number)
                .collect();
            child_page_numbers.push(page.header.right_most_page_number.unwrap());

            child_page_numbers
                .into_iter()
                .map(|page_number| {
                    let page = read_page(file, page_number, page_size);
                    select_rows_for_page(file, table, query, &page)
                })
                .flatten()
                .collect()
        }

        _ => unreachable!("invalid page type: {}", page.header.page_type),
    }
}

fn select_rows(file: &mut File, table: &Table, query: &SelectQuery) -> Vec<Row> {
    // assume table only consists of 1 data page
    let page_size = read_page_size(file);
    let page = read_page(file, table.rootpage, page_size);
    select_rows_for_page(file, table, query, &page)
}

fn handle_query(file: &mut File, table: &Table, query: &SelectQuery) {
    if query.is_count {
        println!("{}", count_rows(file, table));
    } else {
        let rows = select_rows(file, table, query);
        let col_indices = table.col_indices_by_name(&query.columns);
        let result = rows
            .iter()
            .map(|row| row.output_format(&col_indices, table.primary_key_col_index))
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
            let first_page = read_page(&mut file, 0, page_size);

            // You can use print statements as follows for debugging, they'll be visible when running tests.
            eprintln!("Logs from your program will appear here!");

            println!("database page size: {}", page_size);
            println!("number of tables: {}", first_page.header.num_cells);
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
            let table = Table::new(&entry.tbl_name, &entry.sql, entry.rootpage);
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
    fn test_read_next_be_varint_two_bytes_specific() {
        let input = [0x0f, 0xee, 0x00];
        let (value, _, rest) = read_next_be_varint(&input);
        assert_eq!(value, 4078);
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
