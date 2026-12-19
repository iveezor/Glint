//! EAN-13 and EAN-8 for upright screen selections. UPC-A is encoded as
//! EAN-13 with a leading zero. Require matching guards, parity and checksum.
const LEFT: [u8; 10] = [
    0b0001101, 0b0011001, 0b0010011, 0b0111101, 0b0100011, 0b0110001, 0b0101111, 0b0111011,
    0b0110111, 0b0001011,
];
const PARITY: [u8; 10] = [
    0b000000, 0b001011, 0b001101, 0b001110, 0b010011, 0b011001, 0b011100, 0b010101, 0b010110,
    0b011010,
];

fn digits(bits: &[u8]) -> Option<String> {
    let pairs = match bits.len() {
        95 => 6,
        67 => 4,
        _ => return None,
    };
    let mid = 3 + 7 * pairs;
    if !bits.starts_with(&[1, 0, 1])
        || !bits.ends_with(&[1, 0, 1])
        || bits[mid..mid + 5] != [0, 1, 0, 1, 0]
    {
        return None;
    }
    let mut result = Vec::with_capacity(13);
    let mut mask = 0;
    for (side, section) in [&bits[3..mid], &bits[mid + 5..bits.len() - 3]]
        .iter()
        .enumerate()
    {
        for digit in section.as_chunks::<7>().0 {
            let code = digit.iter().fold(0u8, |v, b| v * 2 + *b);
            let index = if side == 0 {
                mask <<= 1;
                LEFT.iter().position(|&v| v == code).or_else(|| {
                    mask |= 1;
                    LEFT.iter()
                        .position(|&v| ((v ^ 0x7f).reverse_bits() >> 1) == code)
                })
            } else {
                LEFT.iter().position(|&v| v ^ 0x7f == code)
            }?;
            result.push(index as u8);
        }
    }
    if pairs == 6 {
        result.insert(0, PARITY.iter().position(|&p| p == mask)? as u8);
    } else if mask != 0 {
        return None;
    }
    let sum: u32 = result
        .iter()
        .rev()
        .enumerate()
        .map(|(i, v)| u32::from(*v) * if i % 2 == 0 { 1 } else { 3 })
        .sum();
    sum.is_multiple_of(10)
        .then(|| result.into_iter().map(|v| char::from(b'0' + v)).collect())
}

pub(super) fn read(luma: &[u8], width: usize, height: usize) -> Option<String> {
    if width < 67 || height < 3 || width.checked_mul(height)? != luma.len() {
        return None;
    }
    let mut prev = None;
    for n in [4, 3, 5, 2, 6] {
        let start = (n * height / 8) * width;
        let row = &luma[start..start + width];
        let low = *row.iter().min()?;
        let high = *row.iter().max()?;
        if high - low < 50 {
            continue;
        }
        let threshold = low + (high - low) / 2;
        let Some(first) = row.iter().position(|&v| v <= threshold) else {
            continue;
        };
        let last = row.iter().rposition(|&v| v <= threshold)?;
        let span = last + 1 - first;
        for count in [95, 67] {
            if span < count {
                continue;
            }
            let bits: Vec<_> = (0..count)
                .map(|j| u8::from(row[first + ((2 * j + 1) * span) / (2 * count)] <= threshold))
                .collect();
            if let Some(value) = digits(&bits) {
                if prev.as_ref() == Some(&value) {
                    return Some(value);
                }
                prev = Some(value);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ean8_requires_matching_scanlines() {
        let bits = concat!(
            "101", "0001011", "0101111", "0111101", "0110111", "01010", "1001110", "1110010",
            "1000100", "1011100", "101"
        );
        let line: Vec<_> = bits
            .bytes()
            .map(|v| if v == b'1' { 0 } else { 255 })
            .collect();
        let mut image = vec![255; 67 * 8];
        image[67 * 4..67 * 5].copy_from_slice(&line);
        assert_eq!(read(&image, 67, 8), None);
        image[67 * 5..67 * 6].copy_from_slice(&line);
        assert_eq!(read(&image, 67, 8).as_deref(), Some("96385074"));
    }
    #[test]
    fn ean13_guards_parity_and_check_digit() {
        // GS1 example 4006381333931. Left parity L G L L G G.
        let pattern = concat!(
            "101", "0001101", "0100111", "0101111", "0111101", "0001001", "0110011", "01010",
            "1000010", "1000010", "1000010", "1110100", "1000010", "1100110", "101"
        );
        let mut line = vec![255; 25];
        for bit in pattern.bytes() {
            line.extend([if bit == b'1' { 0 } else { 255 }; 3]);
        }
        line.extend([255; 19]);
        assert_eq!(
            read(&line.repeat(12), line.len(), 12).as_deref(),
            Some("4006381333931")
        );
        let bad = pattern.replace("1100110101", "1110010101");
        let wrong: Vec<u8> = bad.bytes().map(|v| v - b'0').collect();
        assert_eq!(digits(&wrong), None);
    }
}
