use crate::common::{num_bytes_from_serial_code, read_next_be_varint};

#[derive(Debug)]
pub struct RecordFormatHeader {
    pub header_size: u16,
    pub serial_types: Vec<u16>,
}

#[derive(Debug)]
pub struct RecordFormat {
    pub header: RecordFormatHeader,
    pub raw_columns: Vec<Vec<u8>>,
}

impl RecordFormat {
    pub fn read(data: &[u8]) -> RecordFormat {
        let (header_size, read, _) = read_next_be_varint(data);
        let mut current_offset = read;

        let mut serial_types: Vec<u16> = Vec::with_capacity(8);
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
