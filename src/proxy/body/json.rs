//! JSON read where it lies, piece by piece, without memory for what is read. `is_object` says first
//! whether a body is valid: all the rest here takes that for granted, and panics on nothing else.

use std::borrow::Cow;
use std::hash::{BuildHasher, RandomState};
use std::iter;

use serde::de::IgnoredAny;

/// The most names whose hashes are held at once: 2 MiB.
const NAMES_AT_ONCE: usize = 256 * 1024;
/// The longest text with escapes that `word` takes, in bytes.
const LONGEST_ESCAPED: usize = 4096;

/// The pieces of some JSON: a text with its quotes, one of `{}[],:`, or a number, `true`, `false`
/// or `null`. The first byte says which. The space between them is passed over.
struct Pieces<'a> {
    json: &'a [u8],
    /// Where the next piece is looked for.
    at: usize,
}

impl<'a> Pieces<'a> {
    fn of(json: &'a [u8]) -> Self {
        Self { json, at: 0 }
    }

    /// What follows, from the next piece on.
    fn rest(&mut self) -> &'a [u8] {
        let rest = &self.json[self.at..];
        let space = rest.iter().take_while(|byte| b" \t\r\n".contains(byte)).count();
        self.at += space;
        &rest[space..]
    }

    /// The next value, whole, and where it starts.
    fn value(&mut self) -> Option<(usize, &'a [u8])> {
        self.rest();
        let start = self.at;
        let mut depth = 0_usize;
        loop {
            match self.next()?[0] {
                b'{' | b'[' => depth += 1,
                b'}' | b']' => depth = depth.saturating_sub(1),
                _ => {}
            }
            if depth == 0 {
                return Some((start, &self.json[start..self.at]));
            }
        }
    }
}

impl<'a> Iterator for Pieces<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        let rest = self.rest();
        let length = match rest.first()? {
            b'"' => length_of_text(rest),
            b'{' | b'}' | b'[' | b']' | b',' | b':' => 1,
            _ => {
                let ends = |byte: &u8| b" \t\r\n{}[],:\"".contains(byte);
                rest.iter().position(ends).unwrap_or(rest.len())
            }
        };
        self.at += length;
        Some(&rest[..length])
    }
}

/// How long the text is that this begins with, with its quotes.
fn length_of_text(json: &[u8]) -> usize {
    let mut at = 1;
    while let Some(byte) = json.get(at) {
        match byte {
            b'"' => return at + 1,
            b'\\' => at += 2,
            _ => at += 1,
        }
    }
    json.len()
}

/// Whether this is a JSON object and nothing else. What the texts in it hold is not looked at: they
/// may be no UTF-8, and may name halves of characters.
pub fn is_object(json: &[u8]) -> bool {
    Pieces::of(json).next() == Some(b"{") && serde_json::from_slice::<IgnoredAny>(json).is_ok()
}

/// How deep the lists and objects in it lie in each other. It may be no JSON at all.
pub fn depth(json: &[u8]) -> usize {
    let (mut depth, mut most) = (0_usize, 0);
    for piece in Pieces::of(json) {
        match piece[0] {
            b'{' | b'[' => depth += 1,
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        most = most.max(depth);
    }
    most
}

/// The items of a list.
pub fn items(list: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut pieces = Pieces::of(list);
    pieces.next(); // the bracket
    iter::from_fn(move || {
        match pieces.rest().first()? {
            b']' => return None,
            b',' => drop(pieces.next()),
            _ => {}
        }
        pieces.value().map(|(_, item)| item)
    })
}

pub struct Member<'a> {
    /// Where its name starts in the object.
    pub start: usize,
    /// As it is written, with its quotes.
    pub name: &'a [u8],
    pub value_start: usize,
    pub value: &'a [u8],
}

/// The members of an object.
pub fn members(object: &[u8]) -> impl Iterator<Item = Member<'_>> {
    let mut pieces = Pieces::of(object);
    pieces.next(); // the brace
    iter::from_fn(move || {
        match pieces.rest().first()? {
            b'}' => return None,
            b',' => drop(pieces.next()),
            _ => {}
        }
        let (start, name) = pieces.value()?;
        pieces.next(); // the colon
        let (value_start, value) = pieces.value()?;
        Some(Member { start, name, value_start, value })
    })
}

/// Whether the name of a member, as it is written, says `name`.
pub fn is_name(text: &[u8], name: &str) -> bool {
    // No character takes more than six bytes, as `\u0061` does.
    let is_short = text.len() <= name.len() * 6 + 2;
    &text[1..text.len() - 1] == name.as_bytes()
        || is_short && word(text).is_some_and(|word| word == name)
}

/// What a text says that is a name of something. `None` if `text` is no text, holds half a
/// character, or is a long one with escapes: that would have to be copied.
pub fn word(text: &[u8]) -> Option<Cow<'_, str>> {
    if text[0] != b'"' {
        return None;
    }
    let inside = &text[1..text.len() - 1];
    if !inside.contains(&b'\\') {
        return str::from_utf8(inside).ok().map(Cow::Borrowed);
    }
    if text.len() > LONGEST_ESCAPED {
        return None;
    }
    serde_json::from_slice(text).ok().map(Cow::Owned)
}

/// Writes a text as serde_json would, which knows only one way to write each. Nothing long is
/// copied on the way. Gives what was written, without its quotes; `None` if the text names half a
/// character.
pub fn write_text<'a>(out: &'a mut Vec<u8>, text: &[u8]) -> Option<&'a [u8]> {
    let start = out.len();
    let mut rest = text;
    while let Some(at) = rest.iter().position(|byte| *byte == b'\\') {
        let (plain, escape) = rest.split_at(at);
        out.extend_from_slice(plain);
        let length = match escape[1] {
            b'/' => {
                out.push(b'/');
                2
            }
            b'u' => {
                // A character beyond the first 65,536 is written as two halves.
                let is_half = matches!(escape[2], b'd' | b'D')
                    && matches!(escape[3], b'8' | b'9' | b'a' | b'b' | b'A' | b'B');
                let length = if is_half { 12 } else { 6 };
                write_character(out, escape.get(..length)?)?;
                length
            }
            _ => {
                out.extend_from_slice(&escape[..2]);
                2
            }
        };
        rest = &escape[length..];
    }
    out.extend_from_slice(rest);
    Some(&out[start + 1..out.len() - 1])
}

/// Writes the character that `escape` stands for.
fn write_character(out: &mut Vec<u8>, escape: &[u8]) -> Option<()> {
    let mut quoted = [b'"'; 14];
    quoted[1..=escape.len()].copy_from_slice(escape);
    let character: char = serde_json::from_slice(&quoted[..escape.len() + 2]).ok()?;
    let start = out.len();
    serde_json::to_writer(&mut *out, &character).ok()?;
    out.pop();
    out.remove(start);
    Some(())
}

/// Writes any value again: no space between its pieces, each text in its one way, numbers as they
/// were. `None` if a text in it names half a character.
pub fn write_again(out: &mut Vec<u8>, value: &[u8]) -> Option<()> {
    for piece in Pieces::of(value) {
        match piece[0] {
            b'"' => drop(write_text(out, piece)?),
            _ => out.extend_from_slice(piece),
        }
    }
    Some(())
}

/// The same for a schema, without the address that it gives itself as `$id` or `id`: some look for
/// `#/a` there. A text without `:` and `/` is no address, and what is no text is a parameter of
/// this name.
pub fn write_schema(out: &mut Vec<u8>, schema: &[u8]) -> Option<()> {
    let mut pieces = Pieces::of(schema);
    while let Some(piece) = pieces.next() {
        if piece[0] != b'"' {
            out.extend_from_slice(piece);
            continue;
        }
        let start = out.len();
        write_text(out, piece)?;
        let is_member = pieces.rest().starts_with(b":");
        if !is_member || !["$id", "id"].iter().any(|name| is_name(piece, name)) {
            continue;
        }
        pieces.next();
        out.push(b':');
        if !pieces.rest().starts_with(b"\"") {
            continue;
        }
        let text = write_text(out, pieces.next()?)?;
        if text.iter().any(|byte| matches!(byte, b':' | b'/')) {
            out.truncate(start);
            // One of the commas around it goes too.
            if pieces.rest().starts_with(b",") {
                pieces.next();
            } else if out.ends_with(b",") {
                out.pop();
            }
        }
    }
    Some(())
}

/// How many characters it is that are written like this in a text.
pub fn characters(written: &[u8]) -> usize {
    let mut count = 0;
    let mut rest = written;
    while let Some(first) = rest.first() {
        let length = match (first, rest.get(1)) {
            (b'\\', Some(b'u')) => 6,
            (b'\\', _) => 2,
            _ => 1,
        };
        // The later bytes of a character are not counted.
        count += usize::from(!matches!(first, 0x80..=0xBF));
        rest = rest.get(length..).unwrap_or_default();
    }
    count
}

/// The first name, with its quotes, by which a schema refers to something that is not in it. One
/// whose value is no text is the name of a parameter. `json` is as `write_schema` leaves it.
pub fn reference_elsewhere(json: &[u8]) -> Option<&[u8]> {
    const REFERENCES: [&[u8]; 3] = [b"\"$ref\"", b"\"$dynamicRef\"", b"\"$recursiveRef\""];
    let mut pieces = Pieces::of(json);
    while let Some(piece) = pieces.next() {
        let is_reference = REFERENCES.iter().any(|name| piece.eq_ignore_ascii_case(name))
            && pieces.rest().starts_with(b":\"");
        if is_reference && !pieces.rest().starts_with(b":\"#") {
            return Some(piece);
        }
    }
    None
}

/// Every name in it, with its quotes, and the number of the object that it is in.
fn names(json: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    let mut pieces = Pieces::of(json);
    let mut objects = 0;
    let mut open = Vec::new();
    iter::from_fn(move || {
        loop {
            let piece = pieces.next()?;
            match piece[0] {
                b'{' => {
                    objects += 1;
                    open.push(objects);
                }
                b'}' => drop(open.pop()),
                b'"' if pieces.rest().starts_with(b":") => return Some((*open.last()?, piece)),
                _ => {}
            }
        }
    })
}

/// A name that is there twice in one object, with its quotes. `json` is as `write_again` leaves it.
/// Of very many names only a part is looked at in each round, so that their hashes take little
/// memory. Which names share a hash is another matter each time, so nobody can choose them.
pub fn name_twice(json: &[u8]) -> Option<&[u8]> {
    let count = names(json).count();
    let rounds = count / NAMES_AT_ONCE + 1;
    let state = RandomState::new();
    let hash = |name: &(usize, &[u8])| state.hash_one(name);
    // The rounds are not quite equal.
    let mut seen = Vec::<u64>::with_capacity(count.min(count / rounds + NAMES_AT_ONCE / 32));
    for round in 0..rounds {
        seen.clear();
        let its_own = |hash: &u64| hash % rounds as u64 == round as u64;
        seen.extend(names(json).map(|name| hash(&name)).filter(its_own));
        seen.sort_unstable();
        if let Some(twice) = seen.windows(2).find(|pair| pair[0] == pair[1]) {
            return names(json).find(|name| hash(name) == twice[0]).map(|(_, name)| name);
        }
    }
    None
}
