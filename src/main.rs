use anyhow::{Result, bail};
use std::fs::File;
use std::io::prelude::*;
use std::os::unix::fs::FileExt;

#[allow(dead_code)]
struct SqliteSchemaEntry {
    obj_type: String, // because `type` is a Rust keyword
    name: String,
    tbl_name: String,
    rootpage: usize,
    sql: String,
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

fn read_all_schema_entries(db_path: &String) -> Vec<SqliteSchemaEntry> {
    let mut file = File::open(db_path).unwrap();
    let file_header_length: usize = 100;
    let mut file_header: Vec<u8> = vec![0; file_header_length];
    file.read_exact(&mut file_header).unwrap();

    let page_size = u16::from_be_bytes([file_header[16], file_header[17]]);

    // because the first page includes the file header, so we need to read the first page from the offset 0
    let mut first_page: Vec<u8> = vec![0; page_size as usize];
    file.read_exact_at(&mut first_page, 0).unwrap();

    let first_page_header_offset = file_header_length;
    let first_page_header_length: usize = 8;
    let first_page_header =
        &first_page[first_page_header_offset..first_page_header_offset + first_page_header_length];
    let num_cells: usize =
        u16::from_be_bytes([first_page_header[3], first_page_header[4]]) as usize;

    let cell_offsets_start = first_page_header_offset + first_page_header_length;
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
            let mut header: [u8; 100] = [0; 100];
            file.read_exact(&mut header)?;

            // The page size is stored at the 16th byte offset, using 2 bytes in big-endian order
            #[allow(unused_variables)]
            let page_size = u16::from_be_bytes([header[16], header[17]]);

            // b-tree page header can be 8 or 12 bytes
            let mut first_page_header: [u8; 8] = [0; 8];
            file.read_exact(&mut first_page_header)?;
            let num_cells: u16 = u16::from_be_bytes([first_page_header[3], first_page_header[4]]);

            // You can use print statements as follows for debugging, they'll be visible when running tests.
            eprintln!("Logs from your program will appear here!");

            println!("database page size: {}", page_size);
            println!("number of tables: {}", num_cells);
        }

        ".tables" => {
            let all_entries = read_all_schema_entries(db_path);
            let result = all_entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<&str>>()
                .join(", ");
            print!("{}", result);
        }

        _ => bail!("Missing or invalid command passed: {}", command),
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
}
