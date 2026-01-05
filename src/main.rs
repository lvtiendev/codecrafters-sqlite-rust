use anyhow::{Result, bail};
use regex::Regex;
use std::collections::HashSet;
use std::fs::File;
use std::os::unix::fs::FileExt;

const FILE_HEADER_LENGTH: usize = 100;
const PAGE_HEADER_LENGTH_BASE: usize = 8;
const PAGE_HEADER_LENGTH_RIGHT_MOST_PAGE_NUMBER: usize = 4;

const SCHEMA_OBJ_TYPE_TABLE: &str = "table";
const SCHEMA_OBJ_TYPE_INDEX: &str = "index";

const PAGE_TYPE_TABLE_BTREE_LEAF: u8 = 0x0d;
const PAGE_TYPE_TABLE_BTREE_INTERIOR: u8 = 0x05;
const PAGE_TYPE_INDEX_BTREE_LEAF: u8 = 0x0a;
const PAGE_TYPE_INDEX_BTREE_INTERIOR: u8 = 0x02;

struct SqliteSchemaEntry {
    obj_type: String, // because `type` is a Rust keyword
    name: String,
    tbl_name: String,
    rootpage: u32,
    sql: String,
}

impl SqliteSchemaEntry {
    fn from_cell(cell: &CellTableBtreeLeaf) -> SqliteSchemaEntry {
        let obj_type = str::from_utf8(&cell.payload.raw_columns[0])
            .unwrap()
            .to_string();
        let name = str::from_utf8(&cell.payload.raw_columns[1])
            .unwrap()
            .to_string();
        let tbl_name = str::from_utf8(&cell.payload.raw_columns[2])
            .unwrap()
            .to_string();
        let rootpage_serial_type = cell.payload.header.serial_types[3];
        let rootpage_serial_raw = &cell.payload.raw_columns[3];
        let rootpage =
            IndexValue::value_to_row_id(rootpage_serial_type, &rootpage_serial_raw) as u32;
        let sql = str::from_utf8(&cell.payload.raw_columns[4])
            .unwrap()
            .to_string();
        SqliteSchemaEntry {
            obj_type,
            name,
            tbl_name,
            rootpage,
            sql,
        }
    }
}

struct PageHeader {
    page_type: u8,
    num_cells: u16,
    cell_content_offset: u16,
    right_most_page_number: Option<u32>,
}

struct Page {
    page_number: u32,
    header: PageHeader,
    cell_pointers: Vec<u16>,
    raw_page: Vec<u8>,
}

struct CellTableBtreeLeaf {
    num_of_bytes: u16,
    row_id: u64,
    payload: RecordFormat,
}

impl CellTableBtreeLeaf {
    fn read(page: &Page, cell_offset: u16) -> CellTableBtreeLeaf {
        let cell = &page.raw_page[cell_offset as usize..];
        let mut current_offset: usize = 0;

        let (num_of_bytes, read, _) = read_next_be_varint(&cell[current_offset..]);
        current_offset += read;

        let (row_id, read, _) = read_next_be_varint(&cell[current_offset..]);
        current_offset += read;

        let payload = RecordFormat::read(&cell[current_offset..]);
        CellTableBtreeLeaf {
            num_of_bytes: num_of_bytes as u16,
            row_id: row_id as u64,
            payload: payload,
        }
    }
}

struct CellTableBtreeInterior {
    left_child_page_number: u32,
    integer_key: u64,
}

impl CellTableBtreeInterior {
    fn read(page: &Page, cell_offset: u16) -> CellTableBtreeInterior {
        let cell = &page.raw_page[cell_offset as usize..];
        let left_child_page_number = u32::from_be_bytes([cell[0], cell[1], cell[2], cell[3]]);
        let (integer_key, _, _) = read_next_be_varint(&cell[4..]);
        CellTableBtreeInterior {
            left_child_page_number: left_child_page_number,
            integer_key: integer_key as u64,
        }
    }
}

struct CellIndexBtreeLeaf {
    index_value: IndexValue,
}

impl CellIndexBtreeLeaf {
    fn read(page: &Page, cell_offset: u16) -> CellIndexBtreeLeaf {
        let cell = &page.raw_page[cell_offset as usize..];
        let mut current_offset: usize = 0;

        let (_, read, _) = read_next_be_varint(&cell[current_offset..]);
        current_offset += read;

        let payload = RecordFormat::read(&cell[current_offset..]);
        let index_value = IndexValue::new(payload);

        CellIndexBtreeLeaf {
            index_value: index_value,
        }
    }
}

struct CellIndexBtreeInterior {
    left_child_page_number: u32,
    index_value: IndexValue,
}

impl CellIndexBtreeInterior {
    fn read(page: &Page, cell_offset: u16) -> CellIndexBtreeInterior {
        let cell = &page.raw_page[cell_offset as usize..];
        let left_child_page_number = u32::from_be_bytes([cell[0], cell[1], cell[2], cell[3]]);

        let mut current_offset = 4;
        let (_, read, _) = read_next_be_varint(&cell[current_offset..]);
        current_offset += read;

        let payload = RecordFormat::read(&cell[current_offset..]);
        let index_value = IndexValue::new(payload);

        CellIndexBtreeInterior {
            left_child_page_number: left_child_page_number,
            index_value: index_value,
        }
    }
}

struct RecordFormatHeader {
    header_size: u16,
    serial_types: Vec<u16>,
}

struct RecordFormat {
    header: RecordFormatHeader,
    raw_columns: Vec<Vec<u8>>,
}

impl RecordFormat {
    fn read(data: &[u8]) -> RecordFormat {
        let (header_size, read, _) = read_next_be_varint(data);
        let mut current_offset = read;

        let mut serial_types: Vec<u16> = Vec::new();
        let mut num_cols = 0;
        while current_offset < (header_size as usize) {
            let (serial_type, read, _) = read_next_be_varint(&data[current_offset..]);
            serial_types.push(serial_type as u16);
            current_offset += read;
            num_cols += 1;
        }

        let record_format_header = RecordFormatHeader {
            header_size: header_size as u16,
            serial_types: serial_types,
        };

        let (raw_columns, _) = (0..num_cols).fold(
            (Vec::with_capacity(num_cols as usize), current_offset),
            |(mut cols, offset), i| {
                let content_length =
                    num_bytes_from_serial_code(record_format_header.serial_types[i as usize]);
                let end = offset + content_length as usize;
                cols.push(data[offset..end].to_vec());
                (cols, end)
            },
        );

        RecordFormat {
            header: record_format_header,
            raw_columns: raw_columns,
        }
    }
}

struct Column {
    name: String,
    order: usize,
    is_primary_key: bool,
}

struct Table {
    tbl_name: String,
    columns: Vec<Column>,
    rootpage: u32,
}

impl Table {
    fn new(entry: &SqliteSchemaEntry) -> Table {
        let open_brace = entry.sql.find('(').unwrap();
        let close_brace = entry.sql.find(')').unwrap();
        let columns: Vec<Column> = entry.sql[open_brace + 1..close_brace]
            .split(',')
            .enumerate()
            .map(|(order, part)| {
                let name = part.split_whitespace().next().unwrap().to_string();
                let is_primary_key = part.to_uppercase().contains("PRIMARY KEY");
                Column {
                    name: name,
                    order: order,
                    is_primary_key: is_primary_key,
                }
            })
            .collect();
        Table {
            tbl_name: entry.tbl_name.clone(),
            columns: columns,
            rootpage: entry.rootpage,
        }
    }

    fn columns_by_names(&self, col_names: &Vec<String>) -> Vec<&Column> {
        col_names
            .iter()
            .map(|col| self.column_by_name(col))
            .collect()
    }

    fn column_by_name(&self, col_name: &str) -> &Column {
        self.columns
            .iter()
            .find(|col| col.name == col_name)
            .unwrap()
    }
}

struct TableIndex {
    tbl_name: String,
    column: String,
    rootpage: u32,
}

impl TableIndex {
    fn new(entry: &SqliteSchemaEntry) -> TableIndex {
        let open_brace = entry.sql.find('(').unwrap();
        let close_brace = entry.sql.find(')').unwrap();
        let column = entry.sql[open_brace + 1..close_brace].to_string();
        TableIndex {
            tbl_name: entry.tbl_name.clone(),
            column: column,
            rootpage: entry.rootpage,
        }
    }
}

struct Row {
    row_id: u64,
    serial_types: Vec<u16>,   // serial type of each column
    col_values: Vec<Vec<u8>>, // value of each column, in bytes
}

impl Row {
    fn from_cell(cell: CellTableBtreeLeaf) -> Row {
        Row {
            row_id: cell.row_id,
            serial_types: cell.payload.header.serial_types,
            col_values: cell.payload.raw_columns,
        }
    }

    fn value_to_string(serial_type: u16, value: &[u8]) -> String {
        if serial_type >= 13 && serial_type % 2 == 1 {
            return str::from_utf8(value).unwrap().to_string();
        }

        match serial_type {
            0x00 => String::from("NULL"),
            0x01 | 0x02 | 0x03 | 0x04 | 0x05 | 0x06 => {
                // TODO: Support negative numbers
                IndexValue::value_to_row_id(serial_type, value).to_string()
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

    fn output_format(&self, columns: &Vec<&Column>) -> String {
        let result = columns
            .iter()
            .map(|&col| {
                if col.is_primary_key {
                    return self.row_id.to_string();
                }
                let col_value = &self.col_values[col.order];
                let serial_type = self.serial_types[col.order];
                Row::value_to_string(serial_type, col_value)
            })
            .collect::<Vec<String>>()
            .join("|");
        result.to_string()
    }

    fn match_column(&self, col: &Column, value: &str) -> bool {
        let col_value = &self.col_values[col.order];
        let serial_type = self.serial_types[col.order];
        Row::value_to_string(serial_type, col_value) == value
    }
}

struct IndexValue {
    row_id: u64,
    value_as_string: String,
}

impl IndexValue {
    fn new(payload: RecordFormat) -> IndexValue {
        // only support one STRING column followed by rowid for now
        let col_serial_type = payload.header.serial_types[0];
        let col_value = &payload.raw_columns[0];
        let row_id_serial_type = payload.header.serial_types[1];
        let row_id_value = &payload.raw_columns[1];
        let row_id = IndexValue::value_to_row_id(row_id_serial_type, row_id_value);

        IndexValue {
            row_id: row_id,
            value_as_string: Row::value_to_string(col_serial_type, col_value),
        }
    }

    fn value_to_row_id(serial_type: u16, value: &[u8]) -> u64 {
        match serial_type {
            0x01 => u8::from_be_bytes(value.try_into().unwrap()) as u64,
            0x02 => u16::from_be_bytes(value.try_into().unwrap()) as u64,
            0x03 => {
                // prepend 24 bits to 32 bits
                let mut arr = [0u8; 4];
                arr[1..].copy_from_slice(value);
                u32::from_be_bytes(arr) as u64
            }
            0x04 => u32::from_be_bytes(value.try_into().unwrap()) as u64,
            0x05 => {
                // prepend 48 bits to 64 bits
                let mut arr = [0u8; 8];
                arr[2..].copy_from_slice(value);
                u64::from_be_bytes(arr)
            }
            0x08 => 0,
            0x09 => 1,
            _ => unreachable!("invalid serial type: {} for row_id", serial_type),
        }
    }
}

struct Database {
    schema_entries: Vec<SqliteSchemaEntry>,
    page_size: u16,
}

impl Database {
    fn new(file: &mut File) -> Database {
        let page_size = read_page_size(file);
        let page = read_page(file, 1, page_size);
        let schema_entries = read_cells_table_btree_leaf(&page)
            .into_iter()
            .map(|cell| SqliteSchemaEntry::from_cell(&cell))
            .collect();
        Database {
            schema_entries,
            page_size,
        }
    }

    fn table_by_name(&self, tbl_name: &str) -> Table {
        let entry = self
            .schema_entries
            .iter()
            .find(|&entry| entry.tbl_name == tbl_name)
            .unwrap();
        Table::new(&entry)
    }

    fn index_by_table(&self, tbl_name: &str, col_name: &str) -> Option<TableIndex> {
        for entry in self.schema_entries.iter() {
            if entry.obj_type == SCHEMA_OBJ_TYPE_INDEX && entry.tbl_name == tbl_name {
                let index = TableIndex::new(&entry);
                if index.column == col_name {
                    return Some(index);
                }
            }
        }
        return None;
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
fn read_next_be_varint(data: &[u8]) -> (i64, usize, &[u8]) {
    let length = data.len();
    let mut result: u64 = 0;
    for i in 0..length {
        let current = data[i] as u64;
        result = (result << 7) | (current & 0x7f);
        if (current & 0x80) == 0 {
            return (result as i64, i + 1, &data[i + 1..]);
        }
    }
    // should not reach here
    (result as i64, length, &[] as &[u8])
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

fn read_page(file: &mut File, page_number: u32, page_size: u16) -> Page {
    let is_first_page = page_number == 1;

    let mut raw_page: Vec<u8> = vec![0; page_size as usize];
    let page_offset: u64 = (page_number - 1) as u64 * page_size as u64;
    file.read_exact_at(&mut raw_page, page_offset as u64)
        .unwrap();

    let header_offset = if is_first_page { FILE_HEADER_LENGTH } else { 0 };

    // Read header, with optional right most page number
    let page_type = raw_page[header_offset];
    let header_length = match page_type {
        PAGE_TYPE_TABLE_BTREE_INTERIOR | PAGE_TYPE_INDEX_BTREE_INTERIOR => {
            PAGE_HEADER_LENGTH_BASE + PAGE_HEADER_LENGTH_RIGHT_MOST_PAGE_NUMBER
        }
        PAGE_TYPE_TABLE_BTREE_LEAF | PAGE_TYPE_INDEX_BTREE_LEAF => PAGE_HEADER_LENGTH_BASE,
        _ => unreachable!("invalid page type: {}", page_type),
    };
    let raw_header = &raw_page[header_offset..header_offset + header_length];
    let num_cells = u16::from_be_bytes([raw_header[3], raw_header[4]]);
    let cell_content_offset = u16::from_be_bytes([raw_header[5], raw_header[6]]);
    let right_most = if page_type == PAGE_TYPE_TABLE_BTREE_INTERIOR
        || page_type == PAGE_TYPE_INDEX_BTREE_INTERIOR
    {
        Some(u32::from_be_bytes([
            raw_header[8],
            raw_header[9],
            raw_header[10],
            raw_header[11],
        ]))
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

fn read_cells_table_btree_leaf(page: &Page) -> Vec<CellTableBtreeLeaf> {
    let mut cells = Vec::with_capacity(page.header.num_cells as usize);
    for i in 0..page.header.num_cells {
        let cell = CellTableBtreeLeaf::read(&page, page.cell_pointers[i as usize]);
        cells.push(cell);
    }
    cells
}

fn read_cells_table_btree_interior(page: &Page) -> Vec<CellTableBtreeInterior> {
    let mut cells = Vec::with_capacity(page.header.num_cells as usize);
    for i in 0..page.header.num_cells {
        let cell = CellTableBtreeInterior::read(&page, page.cell_pointers[i as usize]);
        cells.push(cell);
    }
    cells
}

fn read_cells_index_btree_leaf(page: &Page) -> Vec<CellIndexBtreeLeaf> {
    let mut cells = Vec::with_capacity(page.header.num_cells as usize);
    for i in 0..page.header.num_cells {
        let cell = CellIndexBtreeLeaf::read(&page, page.cell_pointers[i as usize]);
        cells.push(cell);
    }
    cells
}

fn read_cells_index_btree_interior(page: &Page) -> Vec<CellIndexBtreeInterior> {
    let mut cells = Vec::with_capacity(page.header.num_cells as usize);
    for i in 0..page.header.num_cells {
        let cell = CellIndexBtreeInterior::read(&page, page.cell_pointers[i as usize]);
        cells.push(cell);
    }
    cells
}

fn count_rows(file: &mut File, database: &Database, table: &Table) -> u16 {
    let rootpage_offset = (table.rootpage - 1) as u64 * database.page_size as u64;
    let mut rootpage_header: [u8; PAGE_HEADER_LENGTH_BASE] = [0; PAGE_HEADER_LENGTH_BASE];
    file.read_exact_at(&mut rootpage_header, rootpage_offset)
        .unwrap();
    // assuming this is a btree leaf page, number of cells is number of rows
    u16::from_be_bytes([rootpage_header[3], rootpage_header[4]])
}

fn scan_rows_by_query_for_page(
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
            let mut child_page_numbers: Vec<u32> = read_cells_table_btree_interior(page)
                .into_iter()
                .map(|interior| interior.left_child_page_number)
                .collect();
            child_page_numbers.push(page.header.right_most_page_number.unwrap());

            child_page_numbers
                .into_iter()
                .map(|page_number| {
                    let page = read_page(file, page_number, database.page_size);
                    scan_rows_by_query_for_page(file, database, table, query, &page)
                })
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
) -> Vec<Row> {
    let page = read_page(file, table.rootpage, database.page_size);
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
            let cells = read_cells_index_btree_leaf(page);
            let row_ids = cells
                .into_iter()
                .filter(|c| c.index_value.value_as_string == cond.value)
                .map(|c| c.index_value.row_id)
                .collect();

            row_ids
        }

        PAGE_TYPE_INDEX_BTREE_INTERIOR => {
            let right_most = page.header.right_most_page_number.unwrap();
            let cells = read_cells_index_btree_interior(page);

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
                    let page = read_page(file, page_number, database.page_size);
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
) -> Vec<Row> {
    match page.header.page_type {
        PAGE_TYPE_TABLE_BTREE_LEAF => {
            let row_ids_set: HashSet<u64> = row_ids.iter().cloned().collect();
            read_cells_table_btree_leaf(page)
                .into_iter()
                .filter(|cell| row_ids_set.contains(&cell.row_id))
                .map(Row::from_cell)
                .collect()
        }

        PAGE_TYPE_TABLE_BTREE_INTERIOR => {
            let mut rows: Vec<Row> = Vec::new();
            let mut candidates = row_ids.to_vec();

            let cells = read_cells_table_btree_interior(page);
            cells.into_iter().for_each(|cell| {
                let key = cell.integer_key;
                let (current_row_ids, next_row_ids): (Vec<u64>, Vec<u64>) =
                    candidates.iter().partition(|&&id| id <= key);
                candidates = next_row_ids;
                if !current_row_ids.is_empty() {
                    let page = read_page(file, cell.left_child_page_number, database.page_size);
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
                let page = read_page(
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
) -> Vec<Row> {
    let index_page = read_page(file, index.rootpage, database.page_size);

    let mut row_ids = row_ids_for_index_page(
        file,
        database,
        table,
        query.condition.as_ref().unwrap(),
        &index_page,
    );
    row_ids.sort();

    let data_page = read_page(file, table.rootpage, database.page_size);
    filter_rows_by_row_ids_for_page(file, database, table, &data_page, &row_ids)
}

fn scan_or_filter_rows(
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

fn handle_query(file: &mut File, database: &Database, table: &Table, query: &SelectQuery) {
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
            let first_page = read_page(&mut file, 1, page_size);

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
            handle_query(&mut file, &database, &table, &query);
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
