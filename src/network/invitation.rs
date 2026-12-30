//! What one person sends another to let them into a network: the network's name, its code, and where
//! the machine of the one who sends it is, if that is known. As in `Friends: 0400-… +0410…`.

use std::fmt;

use mesh_net::{InviteCode, NetworkId, Way};

use crate::names::is_unfit;

/// The longest name of a network, in characters.
const NAME_LIMIT: usize = 40;
/// What programs and people put around a text that they pass on, at its start or its end.
const QUOTES: [char; 9] = ['"', '\'', '“', '”', '„', '‘', '’', '«', '»'];
/// What stands before the way, and what some keyboards and programs make of it. No code has one.
const PLUS: [char; 2] = ['+', '＋'];

/// A text that is not to be seen where nobody asked for it, such as one with a code in it, or one
/// that somebody typed and that could have. `Debug` writes `…`.
#[derive(Clone, PartialEq, Eq)]
pub struct Hidden(String);

impl Hidden {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl<T: Into<String>> From<T> for Hidden {
    fn from(text: T) -> Self {
        Self::new(text)
    }
}

impl fmt::Debug for Hidden {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("…")
    }
}

/// Takes a pasted invitation apart: the name in it, fit to be a network's, if there is one, and the
/// text where the code should be. That one is still to be read. There is no name if a code begins in
/// it, or if it holds as much of one as [`holds_code`] looks for. Less than that can stay in it. The
/// way behind the code is `None` if it cannot be read, which changes nothing about the rest.
pub fn split(text: &str) -> (Option<String>, &str, Option<Way>) {
    let text = text.trim();
    let before_way = |(head, tail): (_, &str)| {
        let (name, code) = split_before_way(head, tail);
        (name, code, tail.parse().ok())
    };
    let last = split_way(text).map(before_way).unwrap_or_else(|| {
        let (name, code) = split_plain(text);
        (name, code, None)
    });
    // One that is mistyped is to be told, whatever stands before it.
    if InviteCode::parse(last.1).is_ok() || holds_code(last.1) {
        return last;
    }
    // The last colon may be in what somebody has written behind the way.
    split_first_way(text).map(before_way).unwrap_or(last)
}

/// The same as [`split_way`] at the first plus that a code stands before, whatever is behind.
fn split_first_way(text: &str) -> Option<(&str, &str)> {
    let mut start = 0;
    for (at, plus) in text.match_indices(PLUS) {
        let code = text[start..at].rsplit(':').next().unwrap_or_default();
        if InviteCode::parse(code.trim_matches(is_around)).is_ok() {
            return Some((&text[..at], &text[at + plus.len()..]));
        }
        start = at + plus.len();
    }
    None
}

/// What may stand around a code and is no part of it.
fn is_around(c: char) -> bool {
    !c.is_alphanumeric()
}

/// What is before the way, and what begins with it: behind the plus, or behind a space that a
/// messenger has made of that.
fn split_way(text: &str) -> Option<(&str, &str)> {
    let start = text.rfind(':').map_or(0, |at| at + 1);
    let last = &text[start..];
    if let Some(at) = last.find(PLUS) {
        let (head, tail) = text.split_at(start + at);
        return Some((head, tail.trim_start_matches(PLUS)));
    }
    let (code, way) = last.trim_start().split_once(char::is_whitespace)?;
    let is_way = InviteCode::parse(code).is_ok() && way.parse::<Way>().is_ok();
    is_way.then(|| (&text[..text.len() - way.len()], way))
}

/// Takes `head` apart, which has a way or something like it behind it: `tail`. Whatever stands around
/// the code is no part of it, such as the mark of a quoted mail at the start of the way's line.
fn split_before_way<'a>(head: &'a str, tail: &str) -> (Option<String>, &'a str) {
    let (name, last) = head.rsplit_once(':').unwrap_or(("", head));
    let from_code = last.trim_start_matches(is_around);
    let code = from_code.trim_end_matches(is_around);
    let quotes = |around: &str| around.chars().filter(|c| QUOTES.contains(c)).count();
    let opened = quotes(&last[..last.len() - from_code.len()]);
    let closed = quotes(&from_code[code.len()..])
        + quotes(&tail[tail.trim_end_matches(is_around).len()..]);
    // One that is not closed before the code, but behind all, is around the whole.
    let name = name.strip_prefix(QUOTES).filter(|_| closed > opened).unwrap_or(name);
    let has_code = InviteCode::find_in(head).is_some_and(|at| at < name.len());
    let name = if has_code { String::new() } else { mended(name) };
    (Some(name).filter(|name| !name.is_empty()), code)
}

/// Takes a text apart that has nothing behind the code.
fn split_plain(text: &str) -> (Option<String>, &str) {
    let Some((mut name, code)) = text.rsplit_once(':') else {
        return (None, unquoted(text).unwrap_or(text).trim());
    };
    // Looked for in all of the text: the colon may be in the middle of a code.
    let has_code = InviteCode::find_in(text).is_some_and(|at| at < name.len());
    let mut code = code.trim();
    if let (Some(start), Some(end)) = (name.strip_prefix(QUOTES), code.strip_suffix(QUOTES)) {
        let end = end.trim();
        // They are around the whole, unless that takes the code one of its own.
        if !end.starts_with(QUOTES) || unquoted(end).is_some() {
            (name, code) = (start, end);
        }
    }
    let code = unquoted(code).unwrap_or(code);
    let name = if has_code { String::new() } else { mended(name) };
    (Some(name).filter(|name| !name.is_empty()), code.trim())
}

/// The network that a pasted invitation is to, if its code can be read.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub fn network_id(text: &str) -> Option<NetworkId> {
    let (_, code, _) = split(text);
    InviteCode::parse(code).ok().map(|code| code.network_id())
}

/// What is between two quotes, of whatever kind.
fn unquoted(text: &str) -> Option<&str> {
    text.strip_prefix(QUOTES)?.strip_suffix(QUOTES)
}

/// Whether there is a code in `text`, or so much of one that the rest is easily found: three groups
/// of it in a row, with their hyphens. A name travels in the invitation, so it must hold neither.
/// One of the three has to have both letters and digits, or it would be no name to be called
/// `Anne-Lise-Marc` or `Club-2026-Lyon`. About 1 in 80 such parts of a code has none that does.
pub(crate) fn holds_code(text: &str) -> bool {
    let is_part = |part: &[u8]| {
        let has_form = part.iter().enumerate().all(|(at, byte)| match at {
            4 | 9 => *byte == b'-',
            _ => byte.is_ascii_alphanumeric() && !byte.eq_ignore_ascii_case(&b'u'),
        });
        let is_mixed = |group: &[u8]| {
            group.iter().any(u8::is_ascii_digit) && group.iter().any(u8::is_ascii_alphabetic)
        };
        has_form && part.split(|byte| *byte == b'-').any(is_mixed)
    };
    InviteCode::find_in(text).is_some() || text.as_bytes().windows(14).any(is_part)
}

/// The invitation to a network, as [`split`] reads it. `way` is where this machine is.
pub fn text(name: &str, code: &InviteCode, way: Option<&Way>) -> Hidden {
    let way = way.map(|way| format!(" {}", way_text(way).reveal())).unwrap_or_default();
    Hidden(format!("{name}: {code}{way}"))
}

/// The part of the invitation that says where this machine is.
pub fn way_text(way: &Way) -> Hidden {
    Hidden(format!("+{way}"))
}

/// The name for a network that somebody typed, or what is wrong with it.
pub fn network_name(text: &str) -> Result<String, &'static str> {
    // First, for what to do about it is not to make the name shorter.
    if holds_code(text) {
        return Err("The name has an invite code in it");
    }
    let name = text.trim();
    if name.is_empty() {
        return Err("There is no name");
    }
    if name.chars().nth(NAME_LIMIT).is_some() {
        return Err("The name is longer than 40 characters");
    }
    if name.chars().any(is_unfit) {
        return Err("The name has a character in it that cannot be shown");
    }
    Ok(name.into())
}

/// `text` as [`network_name`] takes it, or nothing if none of it is left or a code is in it: a name
/// is shown, printed and sent to others.
pub fn mended(text: &str) -> String {
    let fit = text.chars().filter_map(|c| match c {
        // The words on both sides of a line's end stay two words.
        c if is_unfit(c) => c.is_whitespace().then_some(' '),
        c => Some(c),
    });
    let fit: String = fit.collect();
    if holds_code(&fit) {
        return String::new();
    }
    let start = fit.chars().skip_while(|c| c.is_whitespace()).take(NAME_LIMIT);
    start.collect::<String>().trim_end().into()
}

#[cfg(test)]
pub mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    const CODE: &str = "0400-20G3-0G2G-C1R8-1450-P30D-1R7M-WRRP";
    /// To a machine that there is not, at addresses set aside for examples: through a relay, and directly.
    pub const WAY: &str = "04102081040G2081040G2081040G2081040G2081040G2081040G208BSC0721RFM41G60R30C1G60R30C1G60R30C1G60R30C1G60R30C1G60R30C1G6010046VG0000000000000000007RF5JT6BCJ8";

    #[track_caller]
    fn assert_split(text: &str, name: Option<&str>, code: &str) {
        let (found_name, found_code, way) = split(text);
        assert_eq!((found_name.as_deref(), found_code), (name, code), "of {text:?}");
        assert!(way.is_none(), "of {text:?}");
    }

    #[track_caller]
    fn assert_split_with_way(text: &str, name: Option<&str>) {
        let (found_name, code, way) = split(text);
        assert_eq!((found_name.as_deref(), code), (name, CODE), "of {text:?}");
        assert!(way == WAY.parse().ok(), "of {text:?}");
    }

    #[test]
    fn an_invitation_with_a_way_is_read_as_it_was_written() {
        let (code, way) = (InviteCode::parse(CODE).unwrap(), WAY.parse().unwrap());
        for name in ["Friends", "Work: Paris", "Léa’s \"den\"", "Us + them", "1+1: 2"] {
            let invitation = text(name, &code, Some(&way));
            assert!(invitation.reveal() == format!("{name}: {CODE} +{WAY}"));
            assert_split_with_way(invitation.reveal(), Some(name));
            assert!(network_id(invitation.reveal()) == Some(code.network_id()));
        }
    }

    #[test]
    fn an_invitation_without_one_and_a_bare_code_still_work() {
        assert_split(&format!("Friends: {CODE}"), Some("Friends"), CODE);
        assert_split(&format!("Us + them: {CODE}"), Some("Us + them"), CODE);
        assert_split(CODE, None, CODE);
        assert_split_with_way(&format!("{CODE} +{WAY}"), None);
        assert_split_with_way(&format!("{CODE} +{WAY} :)"), None);
        assert_split_with_way(&format!("Us + them: 2: {CODE} +{WAY} :)"), Some("Us + them: 2"));
        // The last one counts if there are two.
        let two = format!("Friends: {} +{WAY}\nWork: {CODE}", InviteCode::generate());
        assert_split(&two, None, CODE);
    }

    /// The first is not joined in its place without a word.
    #[test]
    fn of_two_invitations_a_last_code_that_is_mistyped_is_the_one_that_is_wrong() {
        let mistyped = CODE.replace("P30D", "P30E");
        assert!(InviteCode::parse(&mistyped).is_err());
        let first = format!("Friends: {} +{WAY}", InviteCode::generate());
        assert_split(&format!("{first}\nWork: {mistyped}"), None, &mistyped);
        assert_split(&format!("{first}\nWork: {}", &CODE[..34]), None, &CODE[..34]);
        assert_eq!(split(&format!("{first}\nWork: {mistyped} +{WAY}")).1, mistyped);
    }

    /// Programs that pass a text on break it, and people write around it.
    #[test]
    fn a_way_is_read_as_it_comes_out_of_a_messenger() {
        let lines: Vec<_> = WAY.as_bytes().chunks(60).collect();
        let lines: Vec<_> = lines.iter().map(|line| std::str::from_utf8(line).unwrap()).collect();
        for text in [
            format!("\r\nFriends:\n{CODE}\n+{WAY}\n"),
            format!("Friends: {CODE}+{WAY}"),
            format!("Friends: {CODE} + {}", lines.join("\n")),
            format!("Friends: {CODE} +\u{200B}{}", lines.join("\u{200B}")),
            format!("Friends: {CODE}\n> +{}", lines.join("\n> ")),
            format!("Friends: {CODE} +{WAY}."),
            format!("Friends: {CODE} +{WAY}\n\nSee you there"),
            format!("Friends: {CODE} +{}", WAY.to_lowercase()),
            format!("Friends: {CODE} +{WAY}\nSee you at 18:30"),
            format!("Friends: {CODE} +{WAY}\n\nPS: 1 + 1: 2"),
            format!("Friends: {CODE} +{WAY} :)"),
            // What some make of a plus.
            format!("Friends: {CODE}  {WAY}"),
            format!("Friends: {CODE} \u{FF0B}{WAY}"),
        ] {
            assert_split_with_way(&text, Some("Friends"));
        }
        for (open, close) in [("\"", "\""), ("“", "”"), ("« ", " »"), ("„", "“."), ("'", ".'")] {
            for (before, after) in [("", ""), ("\n", "\n")] {
                let quoted = |text: String| format!("{before}{open}{text}{close}{after}");
                let whole = quoted(format!("Friends: {CODE} +{WAY}"));
                assert_split_with_way(&whole, Some("Friends"));
                assert_split_with_way(&quoted(format!("{CODE} +{WAY}")), None);
                let inner = quoted(format!("{CODE} +{WAY}"));
                assert_split_with_way(&format!("Friends: {inner}"), Some("Friends"));
                assert_split_with_way(&format!("\"Friends\": {inner}"), Some("\"Friends\""));
                assert_split_with_way(&format!("‘Friends: {inner}’"), Some("Friends"));
                let code = quoted(CODE.into());
                assert_split_with_way(&format!("Friends: {code} +{WAY}"), Some("Friends"));
            }
        }
    }

    #[test]
    fn a_way_that_is_cut_off_or_changed_is_left_out_and_the_code_still_counts() {
        for end in 0..WAY.len() {
            let start = &WAY[..end];
            assert_split(&format!("Friends: {CODE} +{start}"), Some("Friends"), CODE);
            assert_split(&format!("Friends: {CODE} +{start}…"), Some("Friends"), CODE);
        }
        for at in 0..WAY.len() {
            let mut changed = WAY.to_string();
            changed.replace_range(at..=at, if &WAY[at..=at] == "7" { "8" } else { "7" });
            assert_split(&format!("Friends: {CODE} +{changed}"), Some("Friends"), CODE);
        }
        for other in ["+", "++", "+33 6 12 34 56 78", "+é", "+_", "+\u{0}", CODE] {
            let text = format!("Friends: {CODE} +{other}");
            assert_split(&text, Some("Friends"), CODE);
            assert_split(&format!("“{text}”"), Some("Friends"), CODE);
        }
    }

    #[test]
    fn an_invitation_is_split_at_its_last_colon() {
        assert_split(&format!("Friends: {CODE}"), Some("Friends"), CODE);
        assert_split(&format!("Friends:{CODE}"), Some("Friends"), CODE);
        assert_split(&format!("Work: Paris: {CODE}"), Some("Work: Paris"), CODE);
        assert_split(&format!("\r\n  Friends :\n {CODE} \r\n"), Some("Friends"), CODE);
        assert_split("Friends:", Some("Friends"), "");
    }

    #[test]
    fn a_bare_code_has_no_name() {
        assert_split(CODE, None, CODE);
        assert_split(&format!("{CODE}\n"), None, CODE);
        assert_split(&format!(" : {CODE}"), None, CODE);
        assert_split(" \n", None, "");
        assert_split("", None, "");
    }

    #[test]
    fn an_invitation_leads_to_its_network() {
        let id = InviteCode::parse(CODE).unwrap().network_id();
        let quoted = format!("“Friends: {CODE}”");
        for text in [CODE.to_string(), format!("Friends: {CODE}\n"), quoted] {
            assert!(network_id(&text) == Some(id), "another network, or none");
        }
        for text in ["", "Friends:", &CODE[1..]] {
            assert!(network_id(text).is_none(), "of {} characters", text.len());
        }
    }

    #[test]
    fn quotes_around_the_whole_are_no_part_of_it() {
        for (open, close) in [
            ("\"", "\""),
            ("'", "'"),
            ("“", "”"),
            ("„", "“"),
            ("‘", "’"),
            ("« ", " »"),
            (" \"\n", " \" "),
        ] {
            assert_split(&format!("{open}Friends: {CODE}{close}"), Some("Friends"), CODE);
            assert_split(&format!("{open}{CODE}{close}"), None, CODE);
        }
        assert_split(&format!("\"Friends\": {CODE}"), Some("\"Friends\""), CODE);
        assert_split("\"Friends:\"", Some("Friends"), "");
        assert_split("\"", None, "\"");
        assert_split("\"\"", None, "");
    }

    #[test]
    fn quotes_around_the_code_alone_are_no_part_of_it() {
        for (open, close) in [("\"", "\""), ("'", "'"), ("“", "”"), ("„", "“"), ("« ", " »")] {
            let quoted = format!("{open}{CODE}{close}");
            assert_split(&format!("Friends: {quoted}"), Some("Friends"), CODE);
            assert_split(&format!("\"Friends\": {quoted}\n"), Some("\"Friends\""), CODE);
            assert_split(&format!("‘Friends: {quoted}’"), Some("Friends"), CODE);
            for (start, end) in [("« ", " »"), ("\" ", " \""), ("„", " “"), ("' ", "'")] {
                let whole = format!("{start}Friends: {quoted}{end}");
                assert_split(&whole, Some("Friends"), CODE);
                let whole = format!("{start}\"Friends\": {quoted}{end}");
                assert_split(&whole, Some("\"Friends\""), CODE);
            }
        }
    }

    #[test]
    fn a_name_that_was_pasted_is_made_to_fit() {
        let long = "é".repeat(50);
        assert_split(&format!("{long}: {CODE}"), Some(&long[..80]), CODE);
        let odd = "Hello,\r\nour\u{202E} net\u{7}work\u{2028}";
        assert_split(&format!("{odd}: {CODE}"), Some("Hello,  our network"), CODE);
        // Cut right behind a space, which would else be the end of the name.
        assert_eq!(mended(&format!(" {} b", "a".repeat(39))), "a".repeat(39));
        assert_eq!(mended("\u{202E} \u{0} \n"), "");
    }

    #[test]
    fn an_invitation_is_read_as_it_was_written() {
        let code = InviteCode::parse(CODE).unwrap();
        for name in ["Friends", "Work: Paris", "Léa’s \"den\""] {
            let invitation = text(name, &code, None);
            assert_eq!(invitation, Hidden::new(format!("{name}: {CODE}")));
            assert_split(invitation.reveal(), Some(name), CODE);
        }
    }

    #[test]
    fn a_name_has_1_to_40_characters_that_can_be_shown() {
        assert_eq!(network_name(" Friends\n"), Ok("Friends".into()));
        let longest = "é".repeat(40);
        assert_eq!(network_name(&longest), Ok(longest.clone()));
        assert!(network_name(&(longest + "a")).unwrap_err().contains("40"));
        assert!(network_name(" \n").unwrap_err().contains("no name"));
        for bad in ["a\nb", "a\u{0}b", "a\u{202E}b", "a\u{2028}b"] {
            assert!(network_name(bad).unwrap_err().contains("cannot be shown"), "{bad:?}");
        }
    }

    #[test]
    fn a_code_never_becomes_a_name() {
        let (a, b) = (InviteCode::generate().to_string(), CODE);
        let halves = a.split_at(19);
        assert_split(&format!("{a}\nWork: {b}"), None, b);
        assert_split(&format!("Friends: {a}\nWork: {b}"), None, b);
        assert_split(&format!("{a}: Friends"), None, "Friends");
        assert_split(&format!("{a}:"), None, "");
        // A code that the colon goes through leaves none of it in the name.
        assert_split(&format!("{}:{}", halves.0, halves.1), None, halves.1);
        assert_split(&format!("Friends: {b}"), Some("Friends"), b);

        let plain = a.replace('-', "");
        for text in [&a, &plain, &a.to_lowercase(), &a.replace('-', "."), &format!("My {plain}!")] {
            let refused = network_name(text).unwrap_err();
            assert_eq!(refused, "The name has an invite code in it");
            assert_eq!(mended(text), "");
        }
        // A long name is no code.
        let name = "The network of all friends of Bernadette";
        assert_eq!(network_name(name), Ok(name.into()));
    }

    #[test]
    fn three_groups_of_a_code_in_a_row_never_become_a_name() {
        let groups: Vec<_> = CODE.split('-').collect();
        let mistyped = CODE.replace("P30D", "P30E");
        for damaged in [
            &mistyped,
            &mistyped.to_lowercase(),
            &CODE.replace("20G3", "2OG3").replace("P30D", "P3-0D"),
            &CODE[..14],
            &CODE[25..],
            &groups[2..5].join("-"),
            &groups[..7].join("-"),
        ] {
            for text in [damaged.to_string(), format!("Our{damaged}!"), format!("é {damaged} b")] {
                let refused = network_name(&text).unwrap_err();
                assert_eq!(refused, "The name has an invite code in it", "of {text:?}");
                assert_eq!(mended(&text), "", "of {text:?}");
                assert_split(&format!("{text}: {CODE}"), None, CODE);
            }
        }
        // Taking out what cannot be shown must not put one together.
        assert_eq!(mended("0400-\u{202E}20G3-0G2G"), "");
        // Fewer groups, or other ones, are a name like any other. So are three of which none has
        // both letters and digits: words and years look like that, and few parts of a code do.
        for name in [
            "0400-20G3",
            "0400-20G3 0G2G",
            "Jean-Paul-Marc",
            "2026-12-25-Paris",
            "a-b-c-d",
            "Anne-Lise-Marc",
            "Club-2026-Lyon",
            "2024-2025-2026",
        ] {
            assert_eq!(network_name(name), Ok(name.into()));
            assert_split(&format!("{name}: {CODE}"), Some(name), CODE);
        }
    }

    /// Left out of the fast tests, for they take seconds each.
    mod slow {
        use super::*;

        #[test]
        fn whatever_is_pasted_is_dealt_with_at_once() {
            let many = 50_000;
            for text in
                ["\"", ":", " ", "\n", "’", "a", "\u{202E}", "é:", " \"", "0400-", "+", "+0", "04"]
            {
                // Each has its own time: a slow machine needs a few seconds for one that could be a
                // code, and a time that grows with the square of the length takes far longer.
                let start = Instant::now();
                let of = text;
                let text = text.repeat(many);
                let (name, code, _) = split(&text);
                assert!(name.is_none_or(|name| network_name(&name) == Ok(name)));
                assert!(code.len() <= text.len());
                let _ = network_name(&text);
                let around = format!("a{text}:{text}a");
                split(&around);
                split(&format!("a: {CODE} +{text}"));
                split(&format!("a: {CODE} {text}"));
                let _ = network_name(&around);
                let took = start.elapsed();
                assert!(took < Duration::from_secs(20), "{took:?} for {of:?}");
            }
        }
    }

    #[test]
    fn debug_output_hides_the_text() {
        let code = InviteCode::parse(CODE).unwrap();
        assert_eq!(format!("{:?}", text("Friends", &code, WAY.parse().ok().as_ref())), "…");
        assert_eq!(format!("{:#?}", Some(Hidden::new(CODE))), "Some(\n    …,\n)");
    }
}
