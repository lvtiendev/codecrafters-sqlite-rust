use crate::common::{value_to_row_id, value_to_string};
use crate::record::RecordFormat;
use std::fs::File;
use std::os::unix::fs::FileExt;

pub const FILE_HEADER_LENGTH: usize = 100;

pub const PAGE_HEADER_LENGTH_BASE: usize = 8;
pub const PAGE_HEADER_LENGTH_RIGHT_MOST_PAGE_NUMBER: usize = 4;

pub const PAGE_TYPE_TABLE_BTREE_LEAF: u8 = 0x0d;
pub const PAGE_TYPE_TABLE_BTREE_INTERIOR: u8 = 0x05;
pub const PAGE_TYPE_INDEX_BTREE_LEAF: u8 = 0x0a;
pub const PAGE_TYPE_INDEX_BTREE_INTERIOR: u8 = 0x02;

#[derive(Debug)]
pub struct PageHeader {
    pub page_type: u8,
    pub num_cells: u16,
    pub cell_content_offset: u16,
    pub right_most_page_number: Option<u32>,
}

#[derive(Debug)]
pub struct Page {
    pub page_number: u32,
    pub header: PageHeader,
    pub cell_pointers: Vec<u16>,
    pub raw_page: Vec<u8>,
}

impl Page {
    pub fn read(file: &mut File, page_number: u32, page_size: u16) -> Page {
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
            Some(u32::from_be_bytes(raw_header[8..12].try_into().unwrap()))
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

    pub fn read_cells_table_btree_leaf(&self) -> Vec<CellTableBtreeLeaf> {
        let mut cells = Vec::with_capacity(self.header.num_cells as usize);
        for i in 0..self.header.num_cells {
            cells.push(CellTableBtreeLeaf::read(
                self,
                self.cell_pointers[i as usize],
            ));
        }
        cells
    }

    pub fn read_cells_table_btree_interior(&self) -> Vec<CellTableBtreeInterior> {
        let mut cells = Vec::with_capacity(self.header.num_cells as usize);
        for i in 0..self.header.num_cells {
            cells.push(CellTableBtreeInterior::read(
                self,
                self.cell_pointers[i as usize],
            ));
        }
        cells
    }

    pub fn read_cells_index_btree_leaf(&self) -> Vec<CellIndexBtreeLeaf> {
        let mut cells = Vec::with_capacity(self.header.num_cells as usize);
        for i in 0..self.header.num_cells {
            cells.push(CellIndexBtreeLeaf::read(
                self,
                self.cell_pointers[i as usize],
            ));
        }
        cells
    }

    pub fn read_cells_index_btree_interior(&self) -> Vec<CellIndexBtreeInterior> {
        let mut cells = Vec::with_capacity(self.header.num_cells as usize);
        for i in 0..self.header.num_cells {
            cells.push(CellIndexBtreeInterior::read(
                self,
                self.cell_pointers[i as usize],
            ));
        }
        cells
    }
}

#[derive(Debug)]
pub struct CellTableBtreeLeaf {
    pub num_of_bytes: u16,
    pub row_id: u64,
    pub payload: RecordFormat,
}

impl CellTableBtreeLeaf {
    pub fn read(page: &Page, cell_offset: u16) -> CellTableBtreeLeaf {
        let cell = &page.raw_page[cell_offset as usize..];
        let mut current_offset: usize = 0;

        let (num_of_bytes, read, _) = crate::common::read_next_be_varint(&cell[current_offset..]);
        current_offset += read;

        let (row_id, read, _) = crate::common::read_next_be_varint(&cell[current_offset..]);
        current_offset += read;

        let payload = RecordFormat::read(&cell[current_offset..]);
        CellTableBtreeLeaf {
            num_of_bytes: num_of_bytes as u16,
            row_id: row_id as u64,
            payload: payload,
        }
    }
}

#[derive(Debug)]
pub struct CellTableBtreeInterior {
    pub left_child_page_number: u32,
    pub integer_key: u64,
}

impl CellTableBtreeInterior {
    pub fn read(page: &Page, cell_offset: u16) -> CellTableBtreeInterior {
        let cell = &page.raw_page[cell_offset as usize..];
        let left_child_page_number = u32::from_be_bytes([cell[0], cell[1], cell[2], cell[3]]);
        let (integer_key, _, _) = crate::common::read_next_be_varint(&cell[4..]);
        CellTableBtreeInterior {
            left_child_page_number: left_child_page_number,
            integer_key: integer_key as u64,
        }
    }
}

#[derive(Debug)]
pub struct CellIndexBtreeLeaf {
    pub index_value: IndexValue,
}

impl CellIndexBtreeLeaf {
    pub fn read(page: &Page, cell_offset: u16) -> CellIndexBtreeLeaf {
        let cell = &page.raw_page[cell_offset as usize..];
        let mut current_offset: usize = 0;

        let (_, read, _) = crate::common::read_next_be_varint(&cell[current_offset..]);
        current_offset += read;

        let payload = RecordFormat::read(&cell[current_offset..]);
        let index_value = IndexValue::new(payload);

        CellIndexBtreeLeaf {
            index_value: index_value,
        }
    }
}

#[derive(Debug)]
pub struct CellIndexBtreeInterior {
    pub left_child_page_number: u32,
    pub index_value: IndexValue,
}

impl CellIndexBtreeInterior {
    pub fn read(page: &Page, cell_offset: u16) -> CellIndexBtreeInterior {
        let cell = &page.raw_page[cell_offset as usize..];
        let left_child_page_number = u32::from_be_bytes([cell[0], cell[1], cell[2], cell[3]]);

        let mut current_offset = 4;
        let (_, read, _) = crate::common::read_next_be_varint(&cell[current_offset..]);
        current_offset += read;

        let payload = RecordFormat::read(&cell[current_offset..]);
        let index_value = IndexValue::new(payload);

        CellIndexBtreeInterior {
            left_child_page_number: left_child_page_number,
            index_value: index_value,
        }
    }
}

pub fn read_page_size(file: &mut File) -> u16 {
    let mut header: [u8; FILE_HEADER_LENGTH] = [0; FILE_HEADER_LENGTH];
    file.read_exact_at(&mut header, 0).unwrap();
    // The page size is stored at the 16th byte offset, using 2 bytes in big-endian order
    u16::from_be_bytes([header[16], header[17]])
}

#[derive(Debug)]
pub struct Row {
    pub row_id: u64,
    pub serial_types: Vec<u16>,   // serial type of each column
    pub col_values: Vec<Vec<u8>>, // value of each column, in bytes
}

impl Row {
    pub fn from_cell(cell: CellTableBtreeLeaf) -> Row {
        Row {
            row_id: cell.row_id,
            serial_types: cell.payload.header.serial_types,
            col_values: cell.payload.raw_columns,
        }
    }

    pub fn output_format(&self, columns: &Vec<&crate::schema::Column>) -> String {
        let result = columns
            .iter()
            .map(|&col| {
                if col.is_primary_key {
                    return self.row_id.to_string();
                }
                let col_value = &self.col_values[col.order];
                let serial_type = self.serial_types[col.order];
                value_to_string(serial_type, col_value)
            })
            .collect::<Vec<String>>()
            .join("|");
        result.to_string()
    }

    pub fn match_column(&self, col: &crate::schema::Column, value: &str) -> bool {
        let col_value = &self.col_values[col.order];
        let serial_type = self.serial_types[col.order];
        value_to_string(serial_type, col_value) == value
    }
}

#[derive(Debug)]
pub struct IndexValue {
    pub row_id: u64,
    pub value_as_string: String,
}

impl IndexValue {
    pub fn new(payload: RecordFormat) -> IndexValue {
        // only support one STRING column followed by rowid for now
        let col_serial_type = payload.header.serial_types[0];
        let col_value = &payload.raw_columns[0];
        let row_id_serial_type = payload.header.serial_types[1];
        let row_id_value = &payload.raw_columns[1];
        let row_id = value_to_row_id(row_id_serial_type, row_id_value);

        IndexValue {
            row_id: row_id,
            value_as_string: value_to_string(col_serial_type, col_value),
        }
    }
}
