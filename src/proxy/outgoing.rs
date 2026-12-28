//! What goes back to a friend in place of an engine's own words. Engines may name a model by the
//! path of its file, and put paths, addresses and the end of their log into what they say of an
//! error: none of that is for another machine. Everything else goes on byte for byte.

use std::borrow::Cow;
use std::error::Error;
use std::fmt;

use axum::http::StatusCode;

use super::body::json::{is_object, members, word};
use super::generate::Refusal;

/// The longest event of a stream that goes on, in bytes, with the blank line that ends it.
pub const LONGEST_EVENT: usize = 8 * 1024 * 1024;
/// The memory for an event that is kept for the next one, in bytes.
const KEPT_ROOM: usize = 64 * 1024;
/// The longest word that goes on where an engine could put a path or an address, in bytes.
const LONGEST_WORD: usize = 128;
/// What may be in such a word beside letters and digits.
const IN_WORDS: &[u8] = b"_.-";
const NO_ANSWER: &str = "The engine could not answer";
const TOO_LONG_FOR_MODEL: &str = "The conversation is too long for this model";
/// The code of that error, which programs know.
const TOO_LONG_CODE: &str = "context_length_exceeded";
const INVALID: &str = "invalid_request_error";
/// The fields of an answer that tell of this computer, or of how the engine was set up.
const LEFT_OUT: [&str; 4] = ["generation_settings", "model_path", "model_alias", "__verbose"];
/// What engines say of a conversation that is too long, and the names they have for that error.
const TOO_LONG: [&str; 7] = [
    "exceeds the available context size",
    "exceeds the context window",
    "context size has been exceeded",
    "prompt is too long",
    "context length",
    TOO_LONG_CODE,
    "exceed_context_size_error",
];

/// An event is longer than `LONGEST_EVENT`: the answer cannot go on.
#[derive(Debug, PartialEq)]
pub struct TooLong;

impl fmt::Display for TooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an event of the answer is too long")
    }
}

impl Error for TooLong {}

/// A streamed answer (`text/event-stream`) on its way to a friend.
pub struct Outgoing {
    /// The shared name of the model, as JSON.
    name: Vec<u8>,
    /// The event being received.
    held: Vec<u8>,
    /// Where the line being received starts in `held`.
    line_start: usize,
    /// An event was too long. This is what came before it in the same piece.
    broken: Option<Vec<u8>>,
}

impl Outgoing {
    pub fn of_stream(name: &str) -> Self {
        Self { name: as_json(name), held: Vec::new(), line_start: 0, broken: None }
    }

    /// What can go on now: whole events only. After an error nothing more is taken.
    pub fn feed(&mut self, piece: &[u8]) -> Result<Vec<u8>, TooLong> {
        if self.broken.is_some() {
            return Err(TooLong);
        }
        let mut out = Vec::new();
        for part in lines(piece) {
            if self.held.len() + part.len() > LONGEST_EVENT {
                self.held = Vec::new();
                self.broken = Some(out);
                return Err(TooLong);
            }
            self.held.extend_from_slice(part);
            if !part.ends_with(b"\n") {
                break; // the rest of the line is in a later piece
            }
            if matches!(&self.held[self.line_start..], b"\n" | b"\r\n") {
                write_event(&mut out, &self.held, &self.name);
                self.held.clear();
                self.held.shrink_to(KEPT_ROOM);
            }
            self.line_start = self.held.len();
        }
        Ok(out)
    }

    /// What is left at the end: the whole events that came in one piece with one that was too long.
    /// An event that was not finished is dropped.
    pub fn finish(self) -> Vec<u8> {
        self.broken.unwrap_or_default()
    }
}

/// A whole answer. `None`: it holds an error, or is no JSON object.
pub fn renamed(answer: &[u8], name: &str) -> Option<Vec<u8>> {
    if !is_object(answer) {
        return None;
    }
    (!Fields::of(answer).is_error()).then(|| cleaned(answer, &as_json(name)))
}

/// What a friend is told in place of an engine's error. `status` is that of the engine's answer,
/// which can be `200`.
pub fn told(status: StatusCode, engines_text: &[u8]) -> Refusal {
    let is_error = status.is_client_error() || status.is_server_error();
    let status = if is_error { status } else { StatusCode::BAD_GATEWAY };
    // These two say when to come back, not what is wrong with the request.
    let is_busy =
        matches!(status, StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE);
    let is_too_long = || {
        let fields = is_object(engines_text).then(|| Fields::of(engines_text));
        says_too_long(fields.unwrap_or_default().words_of_error(engines_text))
    };
    if !is_busy && is_too_long() {
        // Programs shorten the conversation after such a status. After another they ask again.
        let status = if status.is_client_error() { status } else { StatusCode::BAD_REQUEST };
        Refusal::new(status, TOO_LONG_FOR_MODEL, INVALID, TOO_LONG_CODE)
    } else if status.is_client_error() && !is_busy {
        Refusal::new(status, "The engine refused the request", INVALID, "engine_refused")
    } else {
        Refusal::new(status, NO_ANSWER, "server_error", "engine_failed")
    }
}

/// Whether an engine's words for that are in the text, in any capitals.
fn says_too_long(text: &[u8]) -> bool {
    TOO_LONG.iter().any(|words| {
        text.windows(words.len()).any(|part| part.eq_ignore_ascii_case(words.as_bytes()))
    })
}

fn as_json(text: &str) -> Vec<u8> {
    serde_json::to_vec(text).expect("a text can be written")
}

/// The lines of this, each with its end.
fn lines(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    text.split_inclusive(|&byte| byte == b'\n')
}

fn end_of(line: &[u8]) -> &[u8] {
    if line.ends_with(b"\r\n") { b"\r\n" } else { b"\n" }
}

/// The text of all `data:` lines, with the ends of these lines, which JSON does not mind.
fn data_of(event: &[u8]) -> Option<Cow<'_, [u8]>> {
    let mut parts = lines(event).filter_map(|line| line.strip_prefix(b"data:"));
    let first = parts.next()?;
    let Some(second) = parts.next() else { return Some(first.into()) };
    let mut data = Vec::with_capacity(event.len());
    data.extend_from_slice(first);
    data.extend_from_slice(second);
    parts.for_each(|part| data.extend_from_slice(part));
    Some(data.into())
}

/// The value of a line with this name.
fn value_of<'a>(line: &'a [u8], name: &str) -> Option<&'a [u8]> {
    let value = line.strip_prefix(name.as_bytes())?;
    let value = &value[..value.len() - end_of(value).len()];
    Some(value.strip_prefix(b" ").unwrap_or(value))
}

/// Whether this is a line beside the data that a client knows, and that holds nothing else.
fn is_known(line: &[u8]) -> bool {
    let word = value_of(line, "event:").or_else(|| value_of(line, "id:"));
    word.is_some_and(|word| is_word(word, IN_WORDS))
        || value_of(line, "retry:").is_some_and(is_number)
}

/// Writes what goes on of an event, which ends with a blank line: nothing of one that is not known.
fn write_event(out: &mut Vec<u8>, event: &[u8], name: &[u8]) {
    let end = end_of(event);
    let data = data_of(event);
    let object = data.as_deref().filter(|data| is_object(data));
    let fields = object.map(Fields::of).unwrap_or_default();
    // The last one counts.
    let kind = lines(event).filter_map(|line| value_of(line, "event:")).last().unwrap_or_default();
    // A client may trim it, too.
    let kind = kind.trim_ascii();
    if matches!(kind, b"error" | b"response.failed") || fields.is_error() {
        if is_word(kind, IN_WORDS) {
            out.extend_from_slice(b"event: ");
            out.extend_from_slice(kind);
            out.extend_from_slice(end);
        }
        out.extend_from_slice(b"data: ");
        out.extend_from_slice(&fields.error_told(data.as_deref().unwrap_or_default()));
        out.extend_from_slice(end);
        out.extend_from_slice(end);
        return;
    }
    let is_done = data.as_deref().is_some_and(|data| data.trim_ascii() == b"[DONE]");
    if data.is_some() && object.is_none() && !is_done {
        return;
    }

    // Growing bit by bit, it would take up to three times that.
    out.reserve(event.len() + name.len());
    let start = out.len();
    let mut is_written = false;
    for line in lines(event) {
        if line.starts_with(b"data:") {
            // All of it goes where its first line was.
            if !is_written {
                write_data(out, data.as_deref().unwrap_or_default(), object, name);
                is_written = true;
            }
        } else if line.starts_with(b":") {
            // A sign of life, whatever its text is.
            out.push(b':');
            out.extend_from_slice(end_of(line));
        } else if is_known(line) {
            out.extend_from_slice(line);
        }
    }
    if out.len() > start || event == end {
        out.extend_from_slice(end);
    }
}

/// Writes the lines of the data. `object` is the same, if it is one.
fn write_data(out: &mut Vec<u8>, data: &[u8], object: Option<&[u8]>, name: &[u8]) {
    let cleaned = object.map(|object| cleaned(object, name));
    for line in lines(cleaned.as_deref().unwrap_or(data)) {
        out.extend_from_slice(b"data:");
        out.extend_from_slice(line);
    }
}

/// An answer or the data of an event as a friend gets it.
fn cleaned(object: &[u8], name: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(object.len() + name.len());
    write_cleaned(&mut out, object, name, true);
    out
}

/// Whether a field is not for a friend.
fn is_left_out(field: &str, value: &[u8]) -> bool {
    // An engine could put the name of the model's file there.
    let is_odd = || value != b"null" && text(Some(value), IN_WORDS).is_none();
    LEFT_OUT.contains(&field) || field == "system_fingerprint" && is_odd()
}

/// Writes an object as it is, with what is around it, but with `name` for its model and without
/// what `is_left_out`. In one that is `outermost` a response or message is treated like this too.
fn write_cleaned(out: &mut Vec<u8>, object: &[u8], name: &[u8], outermost: bool) {
    let brace = object.iter().position(|&byte| byte == b'{').expect("an object") + 1;
    out.extend_from_slice(&object[..brace]);
    // Up to where `object` is written, and from where to where it is left out since then.
    let (mut written, mut gap) = (brace, None);
    for member in members(object) {
        let field = word(member.name).unwrap_or_default();
        let (value, end) = (member.value, member.value_start + member.value.len());
        if is_left_out(&field, value) {
            gap = Some((gap.map_or(member.start, |(start, _)| start), end));
            continue;
        }
        // The comma that was before the gap serves this field.
        let before = gap.take().map_or(member.start, |(start, _)| start);
        out.extend_from_slice(&object[written..before]);
        out.extend_from_slice(&object[member.start..member.value_start]);
        match &*field {
            "model" if value[0] == b'"' => out.extend_from_slice(name),
            "response" | "message" if outermost && value[0] == b'{' => {
                write_cleaned(out, value, name, false);
            }
            _ => out.extend_from_slice(value),
        }
        written = end;
    }
    out.extend_from_slice(&object[gap.map_or(written, |(_, end)| end)..]);
}

/// What says whether an object is an error, and what of one goes on. A field that is `null` is as
/// one that is not there.
#[derive(Default)]
struct Fields<'a> {
    kind: Option<&'a [u8]>,
    object: Option<&'a [u8]>,
    code: Option<&'a [u8]>,
    error: Option<&'a [u8]>,
    id: Option<&'a [u8]>,
    status: Option<&'a [u8]>,
    sequence_number: Option<&'a [u8]>,
    response: Option<&'a [u8]>,
}

impl<'a> Fields<'a> {
    fn of(object: &'a [u8]) -> Self {
        let mut fields = Self::default();
        for member in members(object) {
            let field = match word(member.name).as_deref() {
                Some("type") => &mut fields.kind,
                Some("object") => &mut fields.object,
                Some("code") => &mut fields.code,
                Some("error") => &mut fields.error,
                Some("id") => &mut fields.id,
                Some("status") => &mut fields.status,
                Some("sequence_number") => &mut fields.sequence_number,
                Some("response") => &mut fields.response,
                _ => continue,
            };
            if member.value != b"null" {
                *field = Some(member.value);
            }
        }
        fields
    }

    /// Those of a value that may be no object.
    fn of_value(value: &'a [u8]) -> Option<Self> {
        value.starts_with(b"{").then(|| Self::of(value))
    }

    fn response(&self) -> Option<Self> {
        self.response.and_then(Self::of_value)
    }

    fn is_error(&self) -> bool {
        self.error.is_some()
            || says(self.kind, "error")
            || says(self.kind, "response.failed")
            || says(self.object, "error")
            || says(self.status, "failed")
            || self.response().is_some_and(|response| {
                response.error.is_some() || says(response.status, "failed")
            })
    }

    /// What an engine says of the error, of `all` that it says. An answer that failed has the
    /// friend's own words beside it, which say nothing of the error.
    fn words_of_error(&self, all: &'a [u8]) -> &'a [u8] {
        let of_response = || self.response().and_then(|response| response.error);
        match self.error.or_else(of_response) {
            Some(error) => error,
            None if self.response.is_some() || says(self.status, "failed") => b"",
            None => all,
        }
    }

    /// The error that these are of, made anew, as JSON. `data`: all that the engine says.
    fn error_told(&self, data: &'a [u8]) -> Vec<u8> {
        let response = self.response();
        let of_response = response.as_ref().and_then(|response| response.error);
        let error = match self.error.or(of_response) {
            Some(error) => Self::of_value(error).unwrap_or_default(),
            // It may have its code beside its `type`.
            None => Self { code: self.code, ..Self::default() },
        };
        let (kind, code, message) = if says_too_long(self.words_of_error(data)) {
            (Some(as_json(INVALID)), Some(as_json(TOO_LONG_CODE)), TOO_LONG_FOR_MODEL)
        } else {
            let code = text(error.code, b"_").or(error.code.filter(|code| is_number(code)));
            (text(error.kind, b"_").map(Vec::from), code.map(Vec::from), NO_ANSWER)
        };
        let error = written([
            ("type", Some(&kind.unwrap_or_else(|| as_json("server_error")))),
            ("code", code.as_deref()),
            ("message", Some(&as_json(message))),
        ]);
        // It goes where the client looks for it.
        let is_in_response = self.error.is_none() && response.is_some();
        let response = response.map(|response| {
            written([
                ("id", text(response.id, IN_WORDS)),
                ("status", text(response.status, b"_")),
                ("error", is_in_response.then_some(&error)),
            ])
        });
        written([
            ("type", text(self.kind, IN_WORDS)),
            ("sequence_number", self.sequence_number.filter(|number| is_number(number))),
            ("response", response.as_deref()),
            ("error", (!is_in_response).then_some(&error)),
        ])
    }
}

/// An object with those of these fields that are there. The values are JSON.
fn written<const N: usize>(fields: [(&str, Option<&[u8]>); N]) -> Vec<u8> {
    let mut out = vec![b'{'];
    for (name, value) in fields {
        let Some(value) = value else { continue };
        if out.len() > 1 {
            out.push(b',');
        }
        out.extend_from_slice(format!("\"{name}\":").as_bytes());
        out.extend_from_slice(value);
    }
    out.push(b'}');
    out
}

fn says(value: Option<&[u8]>, name: &str) -> bool {
    value.and_then(word).is_some_and(|word| word == name)
}

/// The value if it is a text that `is_word`.
fn text<'a>(value: Option<&'a [u8]>, others: &[u8]) -> Option<&'a [u8]> {
    value.filter(|value| {
        let inside = value.strip_prefix(b"\"").and_then(|rest| rest.strip_suffix(b"\""));
        inside.is_some_and(|inside| is_word(inside, others))
    })
}

/// Whether this is a short text of letters, digits and `others`: no path is one.
fn is_word(text: &[u8], others: &[u8]) -> bool {
    let is_plain = |byte: &u8| byte.is_ascii_alphanumeric() || others.contains(byte);
    (1..=LONGEST_WORD).contains(&text.len()) && text.iter().all(is_plain)
}

/// Whether this is a whole number.
fn is_number(text: &[u8]) -> bool {
    (1..=20).contains(&text.len()) && text.iter().all(u8::is_ascii_digit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::tests::memory::peak_of;

    const NAME: &str = "Qwen3.5-2B";
    /// What `llama-server` calls a model.
    const PATH: &str = r"C:\\Users\\anna\\models\\Qwen3.5-2B.gguf";
    /// Parts of what an engine says that must not go on, in capitals of their own.
    const SECRETS: [&str; 6] = ["anna", "C:", "192.168", "gguf", "/home", "llama_"];
    const LOG: &str =
        r"llama_decode failed: C:\\Users\\anna\\x.gguf at 192.168.1.7:8080, /home/anna";

    /// What goes on of a stream that comes in one piece.
    fn passed(stream: &str) -> String {
        let mut outgoing = Outgoing::of_stream(NAME);
        let passed = outgoing.feed(stream.as_bytes()).unwrap();
        assert_eq!(outgoing.finish(), b"");
        String::from_utf8(passed).unwrap()
    }

    /// What goes on of one event with this data.
    fn data(json: &str) -> String {
        let event = passed(&format!("data: {json}\n\n"));
        let data = event.strip_prefix("data: ").and_then(|rest| rest.strip_suffix("\n\n"));
        data.unwrap_or_else(|| panic!("{event:?}")).into()
    }

    fn whole(answer: &str) -> Option<String> {
        renamed(answer.as_bytes(), NAME).map(|answer| String::from_utf8(answer).unwrap())
    }

    /// The same in a whole answer and in an event.
    fn assert_becomes(json: &str, expected: &str) {
        assert_eq!(whole(json).as_deref(), Some(expected), "{json}");
        assert_eq!(data(json), expected, "{json}");
    }

    fn assert_no_secret(text: &str) {
        for secret in SECRETS {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
    }

    /// The status, the message and the code that a friend is told.
    fn read(refusal: Refusal) -> (u16, String, String) {
        let answer = refusal.answer();
        let status = answer.status().as_u16();
        let body = axum::body::to_bytes(answer.into_body(), usize::MAX);
        let body = futures::executor::block_on(body).unwrap();
        assert_no_secret(str::from_utf8(&body).unwrap());
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let field = |name: &str| body["error"][name].as_str().unwrap().to_string();
        (status, field("message"), field("code"))
    }

    fn told_of(status: u16, text: &str) -> (u16, String, String) {
        read(told(StatusCode::from_u16(status).unwrap(), text.as_bytes()))
    }

    #[test]
    fn the_name_is_replaced_at_the_top_and_in_response_and_message() {
        for (json, expected) in [
            (r#"{"id":"1","model":"@","choices":[]}"#, r#"{"id":"1","model":"~","choices":[]}"#),
            // The space around everything stays.
            (r#"{ "model" : "@" , "a" : [ 1 ] }"#, r#"{ "model" : "~" , "a" : [ 1 ] }"#),
            (
                r#"{"type":"response.created","response":{"id":"r","error":null,"model":"@"}}"#,
                r#"{"type":"response.created","response":{"id":"r","error":null,"model":"~"}}"#,
            ),
            (
                r#"{"type":"message_start","message":{"model":"@","content":[]}}"#,
                r#"{"type":"message_start","message":{"model":"~","content":[]}}"#,
            ),
            (r#"{"model":"@","response":{"model":"@"},"message":{"model":"@"}}"#,
                r#"{"model":"~","response":{"model":"~"},"message":{"model":"~"}}"#),
            // Other ways to write it
            (r#"{"\u006dodel":"@","model":"@"}"#, r#"{"\u006dodel":"~","model":"~"}"#),
            (r#"{"model":""}"#, r#"{"model":"~"}"#),
        ] {
            assert_becomes(&json.replace('@', PATH), &expected.replace('~', NAME));
        }
        for same in [
            r#"{}"#,
            r#"{"model":null,"response":null,"message":"\"model\":\"a\""}"#,
            r#"{"model":7,"response":[{"model":"a"}],"message":["model","a"]}"#,
            r#"{"choices":[{"delta":{"content":"\"model\":\"a\", {\"model\":\"a\"}"}}]}"#,
            r#"{"choices":[{"model":"a","message":{"model":"a","tool_calls":[{"function":{"arguments":"{\"model\":\"a\"}"}}]}}]}"#,
            r#"{"delta":{"model":"a"},"response":{"output":[{"model":"a"}],"message":{"model":"a"}}}"#,
            "{\"content\":\"\\ud83d\\ude00 \\ud800 é 😀 \\/ \\\\\"}",
        ] {
            assert_becomes(same, same);
        }
        // A name with characters that JSON writes in another way.
        let name = "a \"b\" \\ é";
        let answer = renamed(br#"{"model":"x"}"#, name).unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&answer).unwrap();
        assert_eq!(answer, serde_json::json!({"model": name}));
    }

    #[test]
    fn what_tells_of_this_computer_is_left_out() {
        let settings = r#""generation_settings":{"model":"@","a":[1,{"b":"}"}]}"#;
        for (json, expected) in [
            (r#"{$,"id":1}"#, r#"{"id":1}"#),
            (r#"{"id":1,$}"#, r#"{"id":1}"#),
            (r#"{"id":1,$,"a":2}"#, r#"{"id":1,"a":2}"#),
            (r#"{ "id": 1, $, "a": 2 }"#, r#"{ "id": 1, "a": 2 }"#),
            (r#"{ $ }"#, r#"{ }"#),
            (r#"{$,"model_path":"@","id":1,"model_alias":"@","__verbose":{"a":"@"}}"#,
                r#"{"id":1}"#),
            (r#"{"a":1,"model_path":"@",$,"b":2,"__verbose":"@"}"#, r#"{"a":1,"b":2}"#),
            (
                r#"{"response":{$,"id":1},"message":{"id":1,"model_path":"@","__verbose":"@"}}"#,
                r#"{"response":{"id":1},"message":{"id":1}}"#,
            ),
            (r#"{"a":1,"system_fingerprint":"@"}"#, r#"{"a":1}"#),
            (r#"{"system_fingerprint":["@"],"a":1}"#, r#"{"a":1}"#),
            (r#"{"response":{"system_fingerprint":"a b"}}"#, r#"{"response":{}}"#),
        ] {
            assert_becomes(&json.replace('$', settings).replace('@', PATH), expected);
        }
        let kept = r#"{"system_fingerprint":"b13368","usage":{"completion_tokens":8},"timings":{"predicted_n":8},"choices":[{"model_path":"a"}]}"#;
        assert_becomes(kept, kept);
        for kept in ["null", "\"b13368-a_B.c\""] {
            let kept = format!(r#"{{"system_fingerprint":{kept},"response":{{"a":1}}}}"#);
            assert_becomes(&kept, &kept);
        }
    }

    /// A stream with all that may be in one, and what goes on of it.
    fn long_stream() -> (String, String) {
        let model = |name: &str| {
            let choices = r#"[{"delta":{"content":"é😀"}}]"#;
            let word = format!(r#"{{"model":"{name}","choices":{choices}}}"#);
            let start = format!(r#"{{"type":"message_start","message":{{"model":"{name}"}}}}"#);
            (word, start)
        };
        let ((word, start), (word_out, start_out)) = (model(PATH), model(NAME));
        let stream = [
            "\n".into(),
            format!("data: {word}\n\n"),
            format!(": {LOG}\n\n"),
            format!("event: message_start\nid: 7\ndata:{start}\n\n"),
            format!(": a\nretry: 3000\nmood: {LOG}\ndata: {word}\n\n"),
            format!("data: {{\ndata:  \"model\"\ndata:: \"{PATH}\",\ndata: \"a\": 1 }}\nid: 8\n\n"),
            format!("data: {LOG}\n\n"),
            format!("event: error\ndata: {{\"error\":{{\"message\":\"{LOG}\"}}}}\n\n"),
            "data: [DONE]\n\n".into(),
        ];
        let told = r#"{"error":{"type":"server_error","message":"The engine could not answer"}}"#;
        let expected = [
            "\n".into(),
            format!("data: {word_out}\n\n"),
            ":\n\n".into(),
            format!("event: message_start\nid: 7\ndata:{start_out}\n\n"),
            format!(":\nretry: 3000\ndata: {word_out}\n\n"),
            format!("data: {{\ndata:  \"model\"\ndata:: \"{NAME}\",\ndata: \"a\": 1 }}\nid: 8\n\n"),
            format!("event: error\ndata: {told}\n\n"),
            "data: [DONE]\n\n".into(),
        ];
        (stream.concat(), expected.concat())
    }

    #[test]
    fn a_stream_cut_at_every_byte_comes_out_the_same() {
        let (stream, expected) = long_stream();
        for (stream, expected) in [
            (stream.clone(), expected.clone()),
            (stream.replace('\n', "\r\n"), expected.replace('\n', "\r\n")),
        ] {
            assert_eq!(passed(&stream), expected);
            for cut in 0..=stream.len() {
                let mut outgoing = Outgoing::of_stream(NAME);
                let (first, second) = stream.as_bytes().split_at(cut);
                let mut passed = outgoing.feed(first).unwrap();
                assert!(passed.is_empty() || passed.ends_with(b"\n"), "whole events only");
                passed.extend(outgoing.feed(second).unwrap());
                assert_eq!(str::from_utf8(&passed), Ok(&*expected), "cut at {cut}");
            }
            let mut outgoing = Outgoing::of_stream(NAME);
            let bytes = stream.as_bytes().chunks(1);
            let passed: Vec<u8> = bytes.flat_map(|byte| outgoing.feed(byte).unwrap()).collect();
            assert_eq!(str::from_utf8(&passed), Ok(&*expected));
        }
    }

    #[test]
    fn an_event_goes_on_once_it_is_whole_and_never_before() {
        let mut outgoing = Outgoing::of_stream(NAME);
        assert_eq!(outgoing.feed(b"data: {\"a\":1}\n"), Ok(vec![]));
        assert_eq!(outgoing.feed(b"\n"), Ok(b"data: {\"a\":1}\n\n".to_vec()));
        assert_eq!(outgoing.feed(b": a\n\ndata: [DONE]\n"), Ok(b":\n\n".to_vec()));
        assert_eq!(outgoing.finish(), b"", "one that was not finished is dropped");
    }

    #[test]
    fn an_event_that_nobody_knows_is_dropped() {
        for event in [
            LOG.to_string(),
            format!("data: {LOG}"),
            format!("data: \"{LOG}\""),
            format!("data: [\"{LOG}\"]"),
            format!("data: {{\"a\":\"{LOG}\""),
            format!("data: {{\"a\":1}} {LOG}"),
            format!("data: {{\"a\":1}}\ndata: {LOG}"),
            format!("data: [DONE]\ndata: {LOG}"),
            format!("event: a\nid: 1\n: b\ndata: {LOG}"),
            format!("Data: {{\"a\":\"{LOG}\"}}"),
            // Some take a lone `\r` for the end of a line.
            format!("event: a\rdata: {LOG}"),
            format!("data: {{\"a\":1}}\rdata: {LOG}"),
            "data:".into(),
        ] {
            assert_eq!(passed(&format!("{event}\n\n")), "", "{event}");
            assert_eq!(passed(&format!("{event}\r\n\r\n")), "", "{event}");
        }
        for event in ["event: ping\n\n", "retry: 10\nid: 1\n\n", "\n", "\r\n", ":\n\n"] {
            assert_eq!(passed(event), event);
        }
    }

    #[test]
    fn a_line_beside_the_data_goes_on_only_if_it_is_a_plain_word() {
        let data = "data: {\"a\":1}\n\n";
        let longest = "a".repeat(LONGEST_WORD);
        for line in ["event: response.output_text.delta", "event:a", "id: a_B-1.2", "retry: 30"]
            .map(String::from)
            .into_iter()
            .chain([format!("id: {longest}")])
        {
            let event = format!("{line}\n{data}");
            assert_eq!(passed(&event), event);
        }
        for line in [
            &format!("event: {LOG}"),
            &format!("id: {LOG}"),
            &format!("id: {longest}a"),
            "id: 192.168.1.7:8080",
            "event: a b",
            "event: a\rb",
            "event:",
            "retry: anna",
            "retry: 1.5",
            "retry:",
        ] {
            assert_eq!(passed(&format!("{line}\n{data}")), data, "{line}");
        }
    }

    #[test]
    fn an_error_event_keeps_its_kind_and_loses_its_text() {
        const MESSAGE: &str = r#""message":"The engine could not answer""#;
        let cases = [
            // `llama-server`, PolyStrata
            (
                r#"data: {"error":{"code":500,"message":"@","type":"server_error","path":"@"}}"#,
                r#"data: {"error":{"type":"server_error","code":500,#}}"#,
            ),
            (
                r#"data: {"error":{"message":"@","type":"rate_limit_error","code":"queue_1"},"a":"@"}"#,
                r#"data: {"error":{"type":"rate_limit_error","code":"queue_1",#}}"#,
            ),
            // LM Studio
            (r#"data: {"error":"@"}"#, r#"data: {"error":{"type":"server_error",#}}"#),
            (
                "event: error\ndata: {\"error\":{\"message\":\"@\"}}",
                "event: error\ndata: {\"error\":{\"type\":\"server_error\",#}}",
            ),
            // `/v1/messages`
            (
                "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"api_error\",\"message\":\"@\"}}",
                "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"api_error\",#}}",
            ),
            // `/v1/responses`
            (
                r#"data: {"type":"error","sequence_number":3,"code":"a_b","message":"@","param":"@"}"#,
                r#"data: {"type":"error","sequence_number":3,"error":{"type":"server_error","code":"a_b",#}}"#,
            ),
            (
                "event: response.failed\ndata: {\"type\":\"response.failed\",\"sequence_number\":9,\"response\":{\"id\":\"resp_1-a\",\"status\":\"failed\",\"model\":\"@\",\"instructions\":\"@\",\"error\":{\"code\":\"server_error\",\"message\":\"@\"}}}",
                "event: response.failed\ndata: {\"type\":\"response.failed\",\"sequence_number\":9,\"response\":{\"id\":\"resp_1-a\",\"status\":\"failed\",\"error\":{\"type\":\"server_error\",\"code\":\"server_error\",#}}}",
            ),
            (
                r#"data: {"type":"response.failed","response":{"id":"@","status":["@"],"error":null}}"#,
                r#"data: {"type":"response.failed","response":{"error":{"type":"server_error",#}}}"#,
            ),
            (
                r#"data: {"type":"response.incomplete","response":{"error":"@"}}"#,
                r#"data: {"type":"response.incomplete","response":{"error":{"type":"server_error",#}}}"#,
            ),
            (
                r#"data: {"error":"@","response":{"id":"a","error":"@"}}"#,
                r#"data: {"response":{"id":"a"},"error":{"type":"server_error",#}}"#,
            ),
            // Known by its name alone
            (
                "id: 1\n: @\nevent: error\ndata: @",
                "event: error\ndata: {\"error\":{\"type\":\"server_error\",#}}",
            ),
            ("event: error", "event: error\ndata: {\"error\":{\"type\":\"server_error\",#}}"),
            (
                "event:  error \t\ndata: {\"a\":\"@\"}",
                "event: error\ndata: {\"error\":{\"type\":\"server_error\",#}}",
            ),
            (
                "event: response.failed\ndata: @",
                "event: response.failed\ndata: {\"error\":{\"type\":\"server_error\",#}}",
            ),
            (
                r#"data: {"response":{"id":"a","status":"failed","output":"@"}}"#,
                r#"data: {"response":{"id":"a","status":"failed","error":{"type":"server_error",#}}}"#,
            ),
            // vLLM of old
            (
                r#"data: {"object":"error","message":"@","type":"BadRequestError","code":400}"#,
                r#"data: {"type":"BadRequestError","error":{"type":"server_error","code":400,#}}"#,
            ),
            // Neither a kind nor a code nor a number is a place for a text.
            (
                r#"data: {"type":"@","sequence_number":"@","error":{"type":"@","code":"@"}}"#,
                r#"data: {"error":{"type":"server_error",#}}"#,
            ),
            (
                r#"data: {"sequence_number":-1.5,"error":{"type":7,"code":"192.168.1.7"}}"#,
                r#"data: {"error":{"type":"server_error",#}}"#,
            ),
            (
                r#"data: {"error":{"type":"","code":"\u0061nna"}}"#,
                r#"data: {"error":{"type":"server_error",#}}"#,
            ),
        ];
        for (event, expected) in cases {
            for end in ["\n", "\r\n"] {
                let lines = |event: &str| format!("{event}\n\n").replace('\n', end);
                let event = lines(&event.replace('@', LOG));
                let expected = lines(&expected.replace('#', MESSAGE));
                assert_eq!(passed(&event), expected, "{event}");
                assert_no_secret(&expected);
            }
        }
        let long = format!(r#"{{"error":{{"code":"{}"}}}}"#, "a".repeat(LONGEST_WORD + 1));
        assert!(!data(&long).contains("aaa"));

        // The stream goes on if the engine does.
        let word = r#"data: {"choices":[],"error":null}"#;
        let rest = format!("{word}\n\ndata: [DONE]\n\n");
        let stream = passed(&format!("data: {{\"error\":\"{LOG}\"}}\n\n{rest}"));
        assert!(stream.ends_with(&format!("}}\n\n{rest}")), "{stream}");
    }

    #[test]
    fn an_error_in_a_200_is_no_answer() {
        for answer in [
            r#"{"error":"Unexpected endpoint or method. (POST /v1/x)"}"#,
            r#"{"choices":[],"error":{"message":"a"}}"#,
            r#"{"error":{}}"#,
            r#"{"type":"error","message":"a"}"#,
            r#"{"object":"response","status":"failed","output":[]}"#,
            r#"{"object":"response","status":"completed","error":{"code":"a"}}"#,
            r#"{"response":{"status":"failed"}}"#,
            r#"{"object":"error","message":"a","code":400}"#,
            r#"{"response":{"error":{"code":"a"}}}"#,
            r#"[{"model":"a"}]"#,
            r#""a""#,
            r#"{"model":"a""#,
            r#"{"model":"a"} a"#,
            "<html>",
            "",
        ] {
            assert_eq!(whole(answer), None, "{answer}");
        }
        for answer in [
            r#"{"error":null,"status":"completed"}"#,
            r#"{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}"#,
            r#"{"type":"message","content":[{"type":"text","text":"{\"error\":1}"}]}"#,
            r#"{"choices":[{"message":{"content":"error"}}]}"#,
        ] {
            assert_eq!(whole(answer).as_deref(), Some(answer));
        }
    }

    /// What engines say of a conversation that is too long.
    const TOO_LONG_TEXTS: [&str; 10] = [
        // `llama-server`
        r#"{"error":{"code":400,"message":"request (9000 tokens) exceeds the available context size (4096 tokens), try increasing it","type":"exceed_context_size_error","n_ctx":4096}}"#,
        r#"{"error":{"code":500,"message":"Context size has been exceeded.","type":"server_error"}}"#,
        // PolyStrata
        r#"{"error":{"type":"invalid_request_error","message":"request exceeds the context window: prompt (9000 tokens) leaves no room to answer in the context (4096); requests are never truncated"}}"#,
        r#"{"type":"error","error":{"type":"invalid_request_error","message":"input length and `max_tokens` exceed context limit: 9000 + 10 > 4096; request exceeds the context window: prompt (9000 tokens)"}}"#,
        r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 9 tokens > 4 maximum; C:\\anna"}}"#,
        // vLLM
        r#"{"object":"error","message":"This model's maximum context length is 4096 tokens."}"#,
        // Others
        r#"{"error":"THE PROMPT IS TOO LONG FOR anna"}"#,
        r#"{"error":{"message":"a","code":"context_length_exceeded"}}"#,
        r#"{"error":{"message":"a","type":"exceed_context_size_error"}}"#,
        r#"{"status":"failed","instructions":"a","error":{"message":"prompt is too long"}}"#,
    ];
    const TOO_LONG_MESSAGE: &str = "The conversation is too long for this model";

    #[test]
    fn a_conversation_that_is_too_long_is_told_apart() {
        let told = |status: u16| {
            (status, TOO_LONG_MESSAGE.to_string(), "context_length_exceeded".to_string())
        };
        for text in TOO_LONG_TEXTS {
            assert_eq!(told_of(400, text), told(400), "{text}");
            assert_eq!(told_of(413, text), told(413), "{text}");
            // Programs shorten a conversation after a 400. After a 5xx they would ask again.
            for status in [500, 502, 200] {
                assert_eq!(told_of(status, text), told(400), "{status}: {text}");
            }
            for status in [429, 503] {
                assert_eq!(told_of(status, text).1, NO_ANSWER, "{text}");
            }
        }
        assert_eq!(told_of(500, "Context size has been exceeded."), told(400), "no JSON");
        assert_ne!(told_of(400, r#"{"error":"the text is too long"}"#), told(400));
        assert_ne!(told_of(413, ""), told(413));
        // The instructions are the friend's own words.
        for text in [
            r#"{"status":"failed","instructions":"context length","error":{"message":"a"}}"#,
            r#"{"status":"failed","instructions":"context length","error":null}"#,
        ] {
            assert_eq!(told_of(200, text).1, NO_ANSWER, "{text}");
        }
    }

    #[test]
    fn a_conversation_that_is_too_long_is_told_apart_in_a_stream_too() {
        const ERROR: &str = r#"{"type":"invalid_request_error","code":"context_length_exceeded","message":"The conversation is too long for this model"}"#;
        for text in TOO_LONG_TEXTS {
            let told = data(text);
            assert!(told.contains(&format!(r#""error":{ERROR}"#)), "{told}");
            assert_no_secret(&told);
        }
        assert_eq!(
            passed("event: error\ndata: prompt is too long\n\n"),
            format!("event: error\ndata: {{\"error\":{ERROR}}}\n\n")
        );
        let failed = |error: &str| {
            data(&format!(
                r#"{{"type":"response.failed","response":{{"instructions":"context length","error":{error}}}}}"#
            ))
        };
        assert_eq!(
            failed(r#"{"code":"context_length_exceeded","message":"a"}"#),
            format!(r#"{{"type":"response.failed","response":{{"error":{ERROR}}}}}"#)
        );
        // The instructions are the friend's own words.
        for other in ["null", r#"{"message":"a"}"#] {
            assert!(failed(other).contains(NO_ANSWER), "{other}");
        }
    }

    #[test]
    fn no_other_text_of_an_engine_is_in_what_is_told() {
        let refused = "The engine refused the request";
        for (status, expected, message) in [
            (400, 400, refused),
            (401, 401, refused),
            (404, 404, refused),
            (413, 413, refused),
            (429, 429, NO_ANSWER),
            (500, 500, NO_ANSWER),
            (503, 503, NO_ANSWER),
            (200, 502, NO_ANSWER),
            (302, 502, NO_ANSWER),
            (999, 502, NO_ANSWER),
        ] {
            let error = format!(r#"{{"error":{{"message":"{LOG}","type":"{LOG}"}},"a":"{LOG}"}}"#);
            for text in [&error, LOG, ""] {
                // `read` looks for the secrets.
                let (status, told, _) = told_of(status, text);
                assert_eq!((status, &*told), (expected, message));
            }
        }
    }

    #[test]
    fn an_event_over_8_mib_ends_the_answer() {
        let event = |length: usize| {
            let (start, end) = ("data: {\"a\":\"", "\"}\n\n");
            start.to_string() + &"a".repeat(length - start.len() - end.len()) + end
        };
        let longest = event(LONGEST_EVENT);
        assert!(passed(&longest) == longest);

        let longer = event(LONGEST_EVENT + 1);
        let mut outgoing = Outgoing::of_stream(NAME);
        assert_eq!(outgoing.feed(format!("data: {{}}\n\n{longer}").as_bytes()), Err(TooLong));
        assert_eq!(outgoing.feed(b"data: {}\n\n"), Err(TooLong), "nothing comes after it");
        assert_eq!(outgoing.finish(), b"data: {}\n\n", "what came before it");

        // One that never ends, in pieces.
        let mut outgoing = Outgoing::of_stream(NAME);
        let piece = [b'a'; 64 * 1024];
        let taken = (0..1000).take_while(|_| outgoing.feed(&piece).is_ok()).count();
        assert_eq!(taken, LONGEST_EVENT / piece.len());
        assert_eq!(outgoing.finish(), b"");
    }

    /// If the event were looked at from its start again with each piece, this would take hours.
    #[test]
    fn a_long_event_in_small_pieces_is_read_once() {
        let event = format!("data: {{\"a\":\"{}\"}}\n\n", "a".repeat(LONGEST_EVENT / 4));
        let mut outgoing = Outgoing::of_stream(NAME);
        let mut passed = Vec::new();
        event.as_bytes().chunks(1).for_each(|byte| passed.extend(outgoing.feed(byte).unwrap()));
        assert!(passed == event.as_bytes());
    }

    #[test]
    fn an_event_takes_no_more_than_a_few_times_its_length() {
        let length = LONGEST_EVENT / 2;
        for event in [
            format!("data: {{\"a\":\"{}\"}}\n\n", "a".repeat(length)),
            format!("data: {{\"a\":[{}0]}}\n\n", "{},".repeat(length / 3)),
            format!("data: {{\n{}data: }}\n\n", "data:\n".repeat(length / 6)),
            ":\n".repeat(length / 2) + "\n",
        ] {
            let mut outgoing = Outgoing::of_stream("a");
            let (passed, peak) = peak_of(|| outgoing.feed(event.as_bytes()).unwrap());
            assert!(!passed.is_empty());
            assert!(peak <= 5 * event.len(), "{peak} bytes for {}", &event[..20]);
            assert!(outgoing.held.capacity() <= KEPT_ROOM);
        }
    }
}
