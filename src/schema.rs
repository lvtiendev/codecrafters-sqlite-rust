use crate::common::value_to_row_id;
use crate::page::CellTableBtreeLeaf;

pub const SCHEMA_OBJ_TYPE_TABLE: &str = "table";
pub const SCHEMA_OBJ_TYPE_INDEX: &str = "index";

#[derive(Debug)]
pub struct SqliteSchemaEntry {
    pub obj_type: String, // because `type` is a Rust keyword
    pub name: String,
    pub tbl_name: String,
    pub rootpage: u32,
    pub sql: String,
}

impl SqliteSchemaEntry {
    pub fn from_cell(cell: &CellTableBtreeLeaf) -> SqliteSchemaEntry {
        let obj_type = std::str::from_utf8(&cell.payload.raw_columns[0])
            .unwrap()
            .to_string();
        let name = std::str::from_utf8(&cell.payload.raw_columns[1])
            .unwrap()
            .to_string();
        let tbl_name = std::str::from_utf8(&cell.payload.raw_columns[2])
            .unwrap()
            .to_string();
        let rootpage_serial_type = cell.payload.header.serial_types[3];
        let rootpage_serial_raw = &cell.payload.raw_columns[3];
        let rootpage = value_to_row_id(rootpage_serial_type, rootpage_serial_raw) as u32;
        let sql = std::str::from_utf8(&cell.payload.raw_columns[4])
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

#[derive(Debug)]
pub struct Column {
    pub name: String,
    pub order: usize,
    pub is_primary_key: bool,
}

#[derive(Debug)]
pub struct Table {
    pub tbl_name: String,
    pub columns: Vec<Column>,
    pub rootpage: u32,
}

impl Table {
    pub fn new(entry: &SqliteSchemaEntry) -> Table {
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

    pub fn columns_by_names(&self, col_names: &Vec<String>) -> Vec<&Column> {
        col_names
            .iter()
            .map(|col| self.column_by_name(col))
            .collect()
    }

    pub fn column_by_name(&self, col_name: &str) -> &Column {
        self.columns
            .iter()
            .find(|col| col.name == col_name)
            .unwrap()
    }
}

#[derive(Debug)]
pub struct TableIndex {
    pub tbl_name: String,
    pub column: String,
    pub rootpage: u32,
}

impl TableIndex {
    pub fn new(entry: &SqliteSchemaEntry) -> TableIndex {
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
