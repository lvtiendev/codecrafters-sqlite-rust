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
}
