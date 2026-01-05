/// Read the next big-endian varint from `data`.
/// Return the value, and number of bytes read and remaining slice.
pub fn read_next_be_varint(data: &[u8]) -> (i64, usize, &[u8]) {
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

pub fn num_bytes_from_serial_code(code: u16) -> u16 {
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

pub fn value_to_string(serial_type: u16, value: &[u8]) -> String {
    if serial_type >= 13 && serial_type % 2 == 1 {
        return std::str::from_utf8(value).unwrap().to_string();
    }

    match serial_type {
        0x00 => String::from("NULL"),
        0x01 | 0x02 | 0x03 | 0x04 | 0x05 | 0x06 => {
            // TODO: Support negative numbers
            value_to_row_id(serial_type, value).to_string()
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

pub fn value_to_row_id(serial_type: u16, value: &[u8]) -> u64 {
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
