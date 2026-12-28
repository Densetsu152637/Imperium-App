//! Text encodings of bytes.

/// `bytes` as lowercase hexadecimal, two digits each.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The bytes `text` spells in hexadecimal, two digits each, in either case. `None` for an odd
/// length or any character that is not a hexadecimal digit.
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    // Working on bytes: slicing the text could split a multi-byte character and panic.
    let digit = |byte: u8| char::from(byte).to_digit(16);
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    pairs
        .iter()
        .map(|&[high, low]| u8::try_from(digit(high)? * 16 + digit(low)?).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{hex, unhex};

    #[test]
    fn bytes_become_two_lowercase_digits_each() {
        assert_eq!(hex(&[]), "");
        assert_eq!(hex(&[0x00, 0x0a, 0xff, 0x7f]), "000aff7f");
    }

    #[test]
    fn hexadecimal_of_either_case_becomes_bytes_again() {
        let bytes: Vec<u8> = (0..=u8::MAX).collect();
        assert_eq!(unhex(&hex(&bytes)), Some(bytes.clone()));
        assert_eq!(unhex(&hex(&bytes).to_uppercase()), Some(bytes));
        assert_eq!(unhex("aBfF"), Some(vec![0xab, 0xff]));
        assert_eq!(unhex(""), Some(Vec::new()));
    }

    #[test]
    fn what_is_not_pairs_of_hexadecimal_digits_is_refused() {
        // Odd lengths, signs, spaces, neighbours of the digit ranges, and multi-byte
        // characters, one of which straddles a pair boundary.
        for text in [
            "a", "abc", "0g", "g0", "+f", "-1", " 0", "0 ", "0x", "/0", ":0", "@0", "`0", "é",
            "aé0", "€a", "０0",
        ] {
            assert_eq!(unhex(text), None, "{text:?}");
        }
    }
}
