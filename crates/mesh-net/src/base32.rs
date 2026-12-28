//! Crockford's base32, as people copy it: letters and digits that are not taken for one another.

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// The five bits a typed character stands for.
pub(crate) fn value(typed: char) -> Option<u8> {
    let read = match typed.to_ascii_uppercase() {
        'O' => '0',
        'I' | 'L' => '1',
        other => other,
    };
    (0..)
        .zip(ALPHABET)
        .find(|(_, known)| char::from(**known) == read)
        .map(|(value, _)| value)
}

/// `bytes` as text. If the last character has bits left, they are 0.
pub(crate) fn written(bytes: &[u8]) -> String {
    let bit = |at: usize| bytes.get(at / 8).map_or(0, |byte| byte >> (7 - at % 8) & 1);
    let character = |index: usize| {
        let value = (index * 5..index * 5 + 5).fold(0, |value, at| value << 1 | bit(at));
        char::from(ALPHABET[usize::from(value)])
    };
    (0..characters(bytes.len())).map(character).collect()
}

/// The bytes that are complete in what these characters stand for.
pub(crate) fn read(values: &[u8]) -> Vec<u8> {
    let bit = |at: usize| values[at / 5] >> (4 - at % 5) & 1;
    let byte = |index: usize| (index * 8..index * 8 + 8).fold(0, |byte, at| byte << 1 | bit(at));
    (0..values.len() * 5 / 8).map(byte).collect()
}

/// How many characters so many bytes take.
pub(crate) const fn characters(bytes: usize) -> usize {
    (bytes * 8).div_ceil(5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_is_read() {
        for (bytes, text) in [
            (&b""[..], ""),
            (&[0xff], "ZW"),
            (&[0, 0], "0000"),
            (b"foobar", "CSQPYRK1E8"),
        ] {
            assert_eq!(written(bytes), text);
            assert_eq!(text.len(), characters(bytes.len()));
            let values: Vec<_> = text.chars().filter_map(value).collect();
            assert_eq!(read(&values), bytes);
        }
        assert_eq!(value('u'), None);
        assert_eq!("oOiIlL".chars().filter_map(value).sum::<u8>(), 4);
    }
}
