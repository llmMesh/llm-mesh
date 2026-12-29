//! Which characters of a name can be shown: that of a machine, a network or a model.

/// Whether a character in a name could break the line it is shown on, or turn the direction of the
/// text around it.
pub fn is_unfit(c: char) -> bool {
    let breaks_line = matches!(c, '\u{2028}' | '\u{2029}');
    let turns_text = matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    );
    c.is_control() || breaks_line || turns_text
}

/// A name that somebody else has given, with each character that is unfit replaced.
pub fn made_fit(name: impl Iterator<Item = char>) -> String {
    name.map(|c| if is_unfit(c) { '\u{FFFD}' } else { c }).collect()
}

/// Whether there is nothing to be seen in a name.
pub fn is_blank(mut name: impl Iterator<Item = char>) -> bool {
    name.all(|c| is_unfit(c) || is_invisible(c) || c.is_whitespace())
}

/// A name that another machine has sent, as it can be shown: at most `limit` characters, and those
/// that break a line or turn the text around them replaced. `None` if there is nothing else in it.
pub fn fit(name: &str, limit: usize) -> Option<String> {
    let name = || name.trim().chars().take(limit);
    if is_blank(name()) {
        return None;
    }
    Some(made_fit(name()).trim_end().into())
}

/// Whether nothing is seen of a character by itself, so that a name with it looks like one without.
/// These are the ones that Unicode calls "default ignorable", the Braille pattern without dots, and
/// two that stand for nothing and that the system's font draws as blanks (U+1CBB and U+1CBC). They
/// stay in what is shown: some hold the parts of an emoji or of a letter together.
pub fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{AD}' | '\u{34F}' | '\u{61C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}'
            | '\u{180B}'..='\u{180F}' | '\u{1CBB}' | '\u{1CBC}' | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{2800}' | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFF8}' | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_breaks_a_line_or_turns_the_text_is_unfit_and_replaced() {
        for c in ['\n', '\0', '\u{7F}', '\u{85}', '\u{2028}', '\u{202E}', '\u{200F}', '\u{2066}'] {
            assert!(is_unfit(c), "{c:?}");
        }
        for c in ['a', ' ', 'é', '/', '\u{200D}', '👩'] {
            assert!(!is_unfit(c), "{c:?}");
        }
        let fit = made_fit("An\u{202E}na\n👩\u{200D}💻".chars());
        assert_eq!(fit, "An\u{FFFD}na\u{FFFD}👩\u{200D}💻");
    }

    #[test]
    fn a_name_in_which_nothing_can_be_seen_is_blank() {
        for name in ["", " \t", "\u{200B}", " \u{3164}\u{FEFF} \u{2060}\0", "\u{A0}\u{AD}"] {
            assert!(is_blank(name.chars()), "{name:?}");
        }
        for name in ["a", " \u{200B}. ", "👩\u{200D}💻"] {
            assert!(!is_blank(name.chars()), "{name:?}");
        }
    }
}
