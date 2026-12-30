//! Token and speed figures, read from a copy of an answer as it passes. Text of the answer
//! is held only until its event has been looked at, and never leaves this file.

use std::fmt;
use std::time::{Duration, Instant};

use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

use super::contract::Figures;

/// The longest streamed event that is read, in bytes.
const EVENT_LIMIT: usize = 1024 * 1024;

/// Reads a streamed answer (`text/event-stream`) piece by piece.
pub struct StreamReader {
    /// The raw lines of the event being received, `EVENT_LIMIT` at most.
    event: Vec<u8>,
    /// Where the line being received starts in `event`.
    line_start: usize,
    /// An event was over the limit: nothing more is read, and the figures are unknown.
    gave_up: bool,
    /// The event that ends the answer has been read.
    closed: bool,
    outputs: u32,
    first_output: Option<Instant>,
    last_output: Option<Instant>,
    timings: Option<Figures>,
    usage: Usage,
}

impl StreamReader {
    pub fn new() -> Self {
        Self {
            event: Vec::new(),
            line_start: 0,
            gave_up: false,
            closed: false,
            outputs: 0,
            first_output: None,
            last_output: None,
            timings: None,
            usage: Usage::default(),
        }
    }

    /// Takes the next piece. Returns the number of output events seen so far.
    pub fn feed(&mut self, piece: &[u8], at: Instant) -> u32 {
        if self.gave_up {
            return self.outputs;
        }
        for part in piece.split_inclusive(|&byte| byte == b'\n') {
            if self.event.len() + part.len() > EVENT_LIMIT {
                self.gave_up = true;
                self.event = Vec::new();
                break;
            }
            self.event.extend_from_slice(part);
            if !part.ends_with(b"\n") {
                break; // the rest of the line is in a later piece
            }
            if matches!(&self.event[self.line_start..], b"\n" | b"\r\n") {
                self.end_event(at);
                self.event.clear();
            }
            self.line_start = self.event.len();
        }
        self.outputs
    }

    /// Whether the event that ends the answer has been read, whole. All that the engine has to
    /// say has then been said, though it has yet to end its message.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Takes in the event that a blank line has just ended.
    fn end_event(&mut self, at: Instant) {
        // No list of the lines: of an event that is nothing but lines it would take several times
        // the memory. A line end more after the last one changes nothing.
        let mut data = Vec::with_capacity(self.event.len());
        for line in self.event.split_inclusive(|&byte| byte == b'\n') {
            data.extend_from_slice(line.strip_prefix(b"data:").unwrap_or_default());
        }
        if data.trim_ascii() == b"[DONE]" {
            self.closed = true;
            return;
        }
        let Some(event) = Answer::read(&data) else { return };

        self.closed |= event.is_last;
        if event.choices.0 || event.delta.has_output() {
            self.outputs = self.outputs.saturating_add(1);
            self.first_output.get_or_insert(at);
            self.last_output = Some(at);
        }
        self.timings = event.timings.or(self.timings);
        if event.usage.is_known() {
            self.usage = event.usage;
        }
    }

    /// What is known at the end: the engine's `timings` if the last events had them, else its
    /// `usage`, else the count with `exact: false`, else `None` if no output event was seen or
    /// the reader gave up.
    pub fn finish(self) -> Option<Figures> {
        if self.gave_up {
            return None;
        }
        let counted = (self.outputs > 0).then(|| Figures {
            tokens: self.outputs,
            exact: false,
            per_sec: self.speed(self.outputs),
            generation: None,
        });
        self.timings.or_else(|| self.usage.figures(|tokens| self.speed(tokens))).or(counted)
    }

    /// So many tokens a second, measured between the first and the last output.
    fn speed(&self, tokens: u32) -> Option<f32> {
        let time = self.last_output?.saturating_duration_since(self.first_output?);
        (!time.is_zero()).then(|| tokens as f32 / time.as_secs_f32())
    }
}

/// Figures of a non-streamed answer: `timings`, else the count in `usage`. `None` if `body` is not
/// such an answer.
pub fn figures_of_answer(body: &[u8]) -> Option<Figures> {
    let answer = Answer::read(body)?;
    answer.timings.or_else(|| answer.usage.figures(|_| None))
}

/// What is read of a whole answer, or of one event of a streamed one.
///
/// It may come from another person's machine. Built as a `Value`, one of 8 MiB can take a hundred
/// times that, so everything that is not used is skipped while it is read, and no list is kept.
#[derive(Default)]
struct Answer {
    /// It is the event that ends an answer of `/v1/messages` or `/v1/responses`.
    is_last: bool,
    choices: Choices,
    /// In an event of `/v1/messages`.
    delta: BlockDelta,
    /// The engine's own figures.
    timings: Option<Figures>,
    usage: Usage,
}

impl Answer {
    /// `None` if this is not JSON.
    fn read(json: &[u8]) -> Option<Self> {
        // The JSON reader does not look at the bytes of a text that it skips.
        let json = str::from_utf8(json).ok()?;
        serde_json::from_str(json).ok().map(|Read(answer)| answer)
    }
}

/// What is kept of a JSON value while it is read. Of a value of another kind than it should have
/// nothing is taken, and it stays at its default.
trait Part: Default {
    fn text(&mut self, _: &str) {}

    fn number(&mut self, _: Number) {}

    /// Reads the value of the field with this name. The last one counts if there are several.
    fn field<'de, A: MapAccess<'de>>(&mut self, _: Name, fields: &mut A) -> Result<(), A::Error> {
        skip(fields)
    }

    /// Reads one item of a list. Returns `false` if there is none left.
    fn item<'de, A: SeqAccess<'de>>(&mut self, items: &mut A) -> Result<bool, A::Error> {
        Ok(items.next_element::<IgnoredAny>()?.is_some())
    }
}

/// The names of the fields that are read, all in one: no name means two things.
#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum Name {
    Type,
    Choices,
    Delta,
    Content,
    ReasoningContent,
    ToolCalls,
    Text,
    Thinking,
    PartialJson,
    Timings,
    PredictedN,
    PredictedMs,
    PredictedPerSecond,
    Usage,
    CompletionTokens,
    OutputTokens,
    #[serde(other)]
    Other,
}

enum Number {
    Whole(u64),
    /// One with a fraction, or below zero.
    Other(f64),
}

fn skip<'de, A: MapAccess<'de>>(fields: &mut A) -> Result<(), A::Error> {
    fields.next_value::<IgnoredAny>().map(drop)
}

fn value<'de, P: Part, A: MapAccess<'de>>(fields: &mut A) -> Result<P, A::Error> {
    fields.next_value().map(|Read(part)| part)
}

/// Reads a `Part` from a value of any kind.
#[derive(Default)]
struct Read<P>(P);

impl<'de, P: Part> Deserialize<'de> for Read<P> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(Self::default())
    }
}

impl<'de, P: Part> Visitor<'de> for Read<P> {
    type Value = Self;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any value")
    }

    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_u64<E>(mut self, number: u64) -> Result<Self, E> {
        self.0.number(Number::Whole(number));
        Ok(self)
    }

    fn visit_i64<E>(mut self, number: i64) -> Result<Self, E> {
        self.0.number(Number::Other(number as f64));
        Ok(self)
    }

    fn visit_f64<E>(mut self, number: f64) -> Result<Self, E> {
        self.0.number(Number::Other(number));
        Ok(self)
    }

    fn visit_str<E>(mut self, text: &str) -> Result<Self, E> {
        self.0.text(text);
        Ok(self)
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut items: A) -> Result<Self, A::Error> {
        while self.0.item(&mut items)? {}
        Ok(self)
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut fields: A) -> Result<Self, A::Error> {
        while let Some(name) = fields.next_key()? {
            self.0.field(name, &mut fields)?;
        }
        Ok(self)
    }
}

impl Part for Answer {
    fn field<'de, A: MapAccess<'de>>(
        &mut self,
        name: Name,
        fields: &mut A,
    ) -> Result<(), A::Error> {
        match name {
            Name::Type => self.is_last = value::<LastType, A>(fields)?.0,
            Name::Choices => self.choices = value(fields)?,
            Name::Delta => self.delta = value(fields)?,
            Name::Timings => self.timings = value::<Timings, A>(fields)?.figures(),
            Name::Usage => self.usage = value(fields)?,
            _ => skip(fields)?,
        }
        Ok(())
    }
}

/// Whether a `type` is that of the event that ends an answer.
#[derive(Default)]
struct LastType(bool);

impl Part for LastType {
    fn text(&mut self, name: &str) {
        self.0 = matches!(name, "message_stop" | "response.completed");
    }
}

/// Whether any of the choices carries something the model produced.
#[derive(Default)]
struct Choices(bool);

impl Part for Choices {
    fn item<'de, A: SeqAccess<'de>>(&mut self, items: &mut A) -> Result<bool, A::Error> {
        let Some(Read(choice)) = items.next_element::<Read<Choice>>()? else { return Ok(false) };
        self.0 |= choice.text.0 || choice.delta.has_output();
        Ok(true)
    }
}

#[derive(Default)]
struct Choice {
    text: HasText,
    delta: Delta,
}

impl Part for Choice {
    fn field<'de, A: MapAccess<'de>>(
        &mut self,
        name: Name,
        fields: &mut A,
    ) -> Result<(), A::Error> {
        match name {
            Name::Text => self.text = value(fields)?,
            Name::Delta => self.delta = value(fields)?,
            _ => skip(fields)?,
        }
        Ok(())
    }
}

#[derive(Default)]
struct Delta {
    content: HasText,
    reasoning: HasText,
    tool_calls: HasItems,
}

impl Delta {
    fn has_output(&self) -> bool {
        self.content.0 || self.reasoning.0 || self.tool_calls.0
    }
}

impl Part for Delta {
    fn field<'de, A: MapAccess<'de>>(
        &mut self,
        name: Name,
        fields: &mut A,
    ) -> Result<(), A::Error> {
        match name {
            Name::Content => self.content = value(fields)?,
            Name::ReasoningContent => self.reasoning = value(fields)?,
            Name::ToolCalls => self.tool_calls = value(fields)?,
            _ => skip(fields)?,
        }
        Ok(())
    }
}

/// What an event of `/v1/messages` adds to a block of the answer.
#[derive(Default)]
struct BlockDelta {
    text: HasText,
    thinking: HasText,
    /// The input of a tool call.
    partial_json: HasText,
}

impl BlockDelta {
    fn has_output(&self) -> bool {
        self.text.0 || self.thinking.0 || self.partial_json.0
    }
}

impl Part for BlockDelta {
    fn field<'de, A: MapAccess<'de>>(
        &mut self,
        name: Name,
        fields: &mut A,
    ) -> Result<(), A::Error> {
        match name {
            Name::Text => self.text = value(fields)?,
            Name::Thinking => self.thinking = value(fields)?,
            Name::PartialJson => self.partial_json = value(fields)?,
            _ => skip(fields)?,
        }
        Ok(())
    }
}

/// Whether a value is a text, and not an empty one.
#[derive(Default)]
struct HasText(bool);

impl Part for HasText {
    fn text(&mut self, text: &str) {
        self.0 = !text.is_empty();
    }
}

/// Whether a value is a list, and not an empty one.
#[derive(Default)]
struct HasItems(bool);

impl Part for HasItems {
    fn item<'de, A: SeqAccess<'de>>(&mut self, items: &mut A) -> Result<bool, A::Error> {
        let is_there = items.next_element::<IgnoredAny>()?.is_some();
        self.0 |= is_there;
        Ok(is_there)
    }
}

#[derive(Default)]
struct Timings {
    tokens: Tokens,
    ms: Measure,
    per_sec: Measure,
}

impl Timings {
    fn figures(self) -> Option<Figures> {
        let per_sec = self.per_sec.0.map(|speed| speed as f32);
        Some(Figures {
            tokens: self.tokens.0?,
            exact: true,
            per_sec: per_sec.filter(|speed| speed.is_finite() && *speed >= 0.0),
            generation: self.ms.0.and_then(|ms| Duration::try_from_secs_f64(ms / 1000.0).ok()),
        })
    }
}

impl Part for Timings {
    fn field<'de, A: MapAccess<'de>>(
        &mut self,
        name: Name,
        fields: &mut A,
    ) -> Result<(), A::Error> {
        match name {
            Name::PredictedN => self.tokens = value(fields)?,
            Name::PredictedMs => self.ms = value(fields)?,
            Name::PredictedPerSecond => self.per_sec = value(fields)?,
            _ => skip(fields)?,
        }
        Ok(())
    }
}

/// The engine's count without the time it took.
#[derive(Clone, Copy, Default)]
struct Usage {
    completion: Tokens,
    /// The same on `/v1/messages`.
    output: Tokens,
}

impl Usage {
    fn is_known(&self) -> bool {
        self.completion.0.or(self.output.0).is_some()
    }

    /// `speed` gives that of so many tokens as it was measured here. It is asked only for an
    /// answer of `/v1/messages`, where an engine has no place for its own.
    fn figures(self, speed: impl FnOnce(u32) -> Option<f32>) -> Option<Figures> {
        let exact = |tokens, per_sec| Figures { tokens, exact: true, per_sec, generation: None };
        match (self.completion.0, self.output.0) {
            (Some(tokens), _) => Some(exact(tokens, None)),
            (None, Some(tokens)) => Some(exact(tokens, speed(tokens))),
            (None, None) => None,
        }
    }
}

impl Part for Usage {
    fn field<'de, A: MapAccess<'de>>(
        &mut self,
        name: Name,
        fields: &mut A,
    ) -> Result<(), A::Error> {
        match name {
            Name::CompletionTokens => self.completion = value(fields)?,
            Name::OutputTokens => self.output = value(fields)?,
            _ => skip(fields)?,
        }
        Ok(())
    }
}

/// A number of tokens.
#[derive(Clone, Copy, Default)]
struct Tokens(Option<u32>);

impl Part for Tokens {
    fn number(&mut self, number: Number) {
        if let Number::Whole(number) = number {
            self.0 = number.try_into().ok();
        }
    }
}

/// A time or a speed.
#[derive(Default)]
struct Measure(Option<f64>);

impl Part for Measure {
    fn number(&mut self, number: Number) {
        self.0 = Some(match number {
            Number::Whole(number) => number as f64,
            Number::Other(number) => number,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::tests::memory::peak_of;

    const ROLE: &str = r#"data: {"choices":[{"finish_reason":null,"index":0,"delta":{"role":"assistant","content":null}}],"created":1,"id":"chatcmpl-1","model":"Qwen3.5-2B-Q4_K_M","object":"chat.completion.chunk"}"#;
    const LAST: &str = r#"data: {"choices":[{"finish_reason":"stop","index":0,"delta":{}}],"created":1,"id":"chatcmpl-1","model":"Qwen3.5-2B-Q4_K_M","object":"chat.completion.chunk","timings":{"cache_n":0,"prompt_n":11,"prompt_ms":402.5,"prompt_per_second":27.33,"predicted_n":8,"predicted_ms":1547.0,"predicted_per_token_ms":193.375,"predicted_per_second":4.5249}}"#;
    const DONE: &str = "data: [DONE]";

    /// An event with one `delta`, and the blank line after it.
    fn delta(delta: &str) -> String {
        format!("data: {{\"choices\":[{{\"index\":0,\"delta\":{delta}}}]}}\n\n")
    }

    fn word() -> String {
        delta(r#"{"content":"word "}"#)
    }

    /// Seven output events, one fewer than the engine's own count, so that the two figures
    /// cannot be taken for each other.
    fn answer() -> String {
        format!("{ROLE}\n\n{}{LAST}\n\n{DONE}\n\n", word().repeat(7))
    }

    fn assert_exact(figures: Option<Figures>) {
        let figures = figures.expect("figures");
        assert_eq!(figures.tokens, 8);
        assert!(figures.exact);
        assert!((figures.per_sec.unwrap() - 4.52).abs() < 0.01, "{figures:?}");
        assert_eq!(figures.generation, Some(Duration::from_millis(1547)));
    }

    #[test]
    fn the_last_event_gives_exact_figures() {
        let mut reader = StreamReader::new();
        reader.feed(answer().as_bytes(), Instant::now());
        assert_exact(reader.finish());
    }

    #[test]
    fn events_are_counted_until_then() {
        let at = Instant::now();
        let mut reader = StreamReader::new();
        assert_eq!(reader.feed(format!("{ROLE}\n\n").as_bytes(), at), 0);
        for seen in 1..=7 {
            assert_eq!(reader.feed(word().as_bytes(), at), seen);
        }
        assert_eq!(reader.feed(format!("{LAST}\n\n").as_bytes(), at), 7);
    }

    #[test]
    fn reasoning_tool_calls_and_plain_text_count() {
        let at = Instant::now();
        let mut reader = StreamReader::new();
        let mut feed = |event: &str| reader.feed(event.as_bytes(), at);
        assert_eq!(feed(&delta(r#"{"reasoning_content":"word"}"#)), 1);
        assert_eq!(feed(&delta(r#"{"tool_calls":[{"index":0}]}"#)), 2);
        assert_eq!(feed("data: {\"choices\":[{\"index\":0,\"text\":\"word\"}]}\n\n"), 3);
        // Any of the choices will do, and an event counts once.
        assert_eq!(feed("data: {\"choices\":[{\"text\":\"\"},{\"text\":\"a\"},{\"text\":\"b\"}]}\n\n"), 4);
        // Empty ones are no output.
        assert_eq!(feed(&delta(r#"{"content":"","reasoning_content":"","tool_calls":[]}"#)), 4);
        assert_eq!(feed("data: {\"choices\":[{\"text\":\"\"}]}\n\n"), 4);
        assert_eq!(feed("data: {\"choices\":[]}\n\n"), 4);
    }

    #[test]
    fn an_event_split_across_three_pieces_counts_once() {
        let at = Instant::now();
        let event = word();
        let mut reader = StreamReader::new();
        assert_eq!(reader.feed(&event.as_bytes()[..3], at), 0);
        assert_eq!(reader.feed(&event.as_bytes()[3..30], at), 0);
        assert_eq!(reader.feed(&event.as_bytes()[30..], at), 1);

        // Wherever the pieces are cut, the figures are the same.
        let mut reader = StreamReader::new();
        for byte in answer().as_bytes() {
            reader.feed(&[*byte], at);
        }
        assert_eq!(reader.outputs, 7);
        assert_exact(reader.finish());
    }

    #[test]
    fn crlf_between_events_is_understood() {
        let answer = answer().replace('\n', "\r\n");
        let mut reader = StreamReader::new();
        assert_eq!(reader.feed(answer.as_bytes(), Instant::now()), 7);
        assert_exact(reader.finish());
    }

    #[test]
    fn without_timings_the_count_is_approximate_with_a_speed() {
        let start = Instant::now();
        let mut reader = StreamReader::new();
        for second in 0..3 {
            reader.feed(word().as_bytes(), start + Duration::from_secs(second));
        }
        // Not an output event: it does not stretch the time.
        reader.feed(format!("{DONE}\n\n").as_bytes(), start + Duration::from_secs(9));
        assert_eq!(
            reader.finish(),
            Some(Figures { tokens: 3, exact: false, per_sec: Some(1.5), generation: None })
        );
    }

    #[test]
    fn usage_in_a_stream_is_exact_without_a_speed() {
        let start = Instant::now();
        let mut reader = StreamReader::new();
        reader.feed(word().as_bytes(), start);
        reader.feed(word().as_bytes(), start + Duration::from_secs(1));
        let usage = "data: {\"choices\":[],\"usage\":{\"completion_tokens\":5}}\n\n";
        reader.feed(usage.as_bytes(), start + Duration::from_secs(1));
        assert_eq!(
            reader.finish(),
            Some(Figures { tokens: 5, exact: true, per_sec: None, generation: None })
        );
    }

    /// An event of `/v1/messages`, as an engine writes it.
    fn message_event(kind: &str, fields: &str) -> String {
        format!("event: {kind}\ndata: {{\"type\": \"{kind}\"{fields}}}\n\n")
    }

    fn block_delta(delta: &str) -> String {
        message_event("content_block_delta", &format!(r#", "index": 0, "delta": {delta}"#))
    }

    /// The end of such an answer, with this `usage`.
    fn message_end(usage: &str) -> String {
        let delta = r#""delta": {"stop_reason": "end_turn", "stop_sequence": null}"#;
        message_event("content_block_stop", r#", "index": 0"#)
            + &message_event("message_delta", &format!(r#", {delta}, "usage": {usage}"#))
            + &message_event("message_stop", "")
    }

    #[test]
    fn a_stream_of_messages_is_counted_by_the_engine_and_timed_here() {
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let mut reader = StreamReader::new();
        let message = r#", "message": {"usage": {"input_tokens": 11, "output_tokens": 0}}"#;
        let block = r#", "index": 0, "content_block": {"type": "thinking", "thinking": "a"}"#;
        let begun = message_event("message_start", message)
            + ": ping\n\n"
            + &message_event("content_block_start", block);
        assert_eq!(reader.feed(begun.as_bytes(), start), 0);
        for (seen, delta) in (1..).zip([
            r#"{"type": "thinking_delta", "thinking": "filler"}"#,
            r#"{"type": "text_delta", "text": "filler"}"#,
            r#"{"type": "input_json_delta", "partial_json": "{\"a\""}"#,
        ]) {
            // The time until the first one is not that of the output.
            let outputs = reader.feed(block_delta(delta).as_bytes(), after(5 + 2 * seen));
            assert_eq!(u64::from(outputs), seen);
        }
        // Nothing of these is output, so they do not stretch the time.
        for delta in [
            r#"{"type": "input_json_delta", "partial_json": ""}"#,
            r#"{"type": "text_delta", "text": ""}"#,
            r#"{"type": "thinking_delta", "thinking": null}"#,
            r#"{"type": "signature_delta", "signature": "filler"}"#,
        ] {
            assert_eq!(reader.feed(block_delta(delta).as_bytes(), after(30)), 3, "{delta}");
        }
        let usage = r#"{"input_tokens": 1, "cache_read_input_tokens": 9, "output_tokens": 56}"#;
        assert_eq!(reader.feed(message_end(usage).as_bytes(), after(40)), 3);
        assert!(reader.is_closed());
        let figures = Figures { tokens: 56, exact: true, per_sec: Some(14.0), generation: None };
        assert_eq!(reader.finish(), Some(figures));
    }

    #[test]
    fn a_stream_of_messages_without_a_count_or_with_timings() {
        let start = Instant::now();
        let read = |end: &str| {
            let mut reader = StreamReader::new();
            for second in 0..3 {
                let word = block_delta(r#"{"type": "text_delta", "text": "filler"}"#);
                reader.feed(word.as_bytes(), start + Duration::from_secs(second));
            }
            reader.feed(end.as_bytes(), start + Duration::from_secs(9));
            reader.finish()
        };
        let counted = Figures { tokens: 3, exact: false, per_sec: Some(1.5), generation: None };
        for tokens in ["-1", "1e300", "\"9\"", "[9]", "null"] {
            let end = message_end(&format!(r#"{{"output_tokens": {tokens}}}"#));
            assert_eq!(read(&end), Some(counted), "{tokens}");
        }
        assert_eq!(read(""), Some(counted), "one that is cut off");
        // The last count stays if a later event has none.
        let end = message_end(r#"{"output_tokens": 5}"#) + &message_end("{}");
        assert_eq!(read(&end).unwrap().tokens, 5);
        let timings = r#"{"predicted_n":8,"predicted_ms":1547.0,"predicted_per_second":4.5249}"#;
        let end = message_end(&format!(r#"{{"output_tokens": 56}}, "timings": {timings}"#));
        assert_exact(read(&end));
    }

    #[test]
    fn one_event_has_no_speed() {
        let counted = |tokens| Figures { tokens, exact: false, per_sec: None, generation: None };
        let at = Instant::now();
        let mut reader = StreamReader::new();
        reader.feed(word().as_bytes(), at);
        assert_eq!(reader.finish(), Some(counted(1)));

        // Nor have two that came at the same moment.
        let mut reader = StreamReader::new();
        reader.feed(word().repeat(2).as_bytes(), at);
        assert_eq!(reader.finish(), Some(counted(2)));

        // The engine's own count does not change that.
        let mut reader = StreamReader::new();
        reader.feed(block_delta(r#"{"text": "filler"}"#).as_bytes(), at);
        reader.feed(message_end(r#"{"output_tokens": 56}"#).as_bytes(), at);
        assert_eq!(reader.finish(), Some(Figures { exact: true, ..counted(56) }));
    }

    #[test]
    fn no_output_event_is_no_figures() {
        let mut reader = StreamReader::new();
        reader.feed(format!("{ROLE}\n\n{DONE}\n\n").as_bytes(), Instant::now());
        assert_eq!(reader.finish(), None);
    }

    #[test]
    fn a_line_that_is_not_json_is_skipped() {
        let at = Instant::now();
        let mut reader = StreamReader::new();
        assert_eq!(reader.feed(b"data: {not json\n\n", at), 0);
        assert_eq!(reader.feed(b"data: 7\n\n: a comment\n\nevent: ping\n\n\n\n", at), 0);
        // Lines that are not `data:` do not spoil the event they are in.
        let event = format!(": a comment\nid: 1\n{}", word());
        assert_eq!(reader.feed(event.as_bytes(), at), 1);
    }

    #[test]
    fn bytes_that_are_not_utf8_are_skipped() {
        let at = Instant::now();
        let mut reader = StreamReader::new();
        let mut event = b"data: {\"choices\":[{\"delta\":{\"content\":\"".to_vec();
        event.extend_from_slice(b"\xff\xfe\"}}]}\n\n");
        assert_eq!(reader.feed(&event, at), 0);
        assert_eq!(reader.feed(word().as_bytes(), at), 1);
    }

    #[test]
    fn an_event_over_the_limit_ends_the_reading() {
        let at = Instant::now();
        let mut reader = StreamReader::new();
        assert_eq!(reader.feed(word().repeat(2).as_bytes(), at), 2);
        // Many short lines: the limit is on the event, not on one line of it.
        let line = [b"data: ".as_slice(), &[b'x'; 1000], b"\n"].concat();
        for _ in 0..=EVENT_LIMIT / line.len() {
            assert_eq!(reader.feed(&line, at), 2);
        }
        assert_eq!(reader.event.capacity(), 0);
        assert_eq!(reader.feed(format!("\n\n{}", answer()).as_bytes(), at), 2);
        assert_eq!(reader.event.capacity(), 0);
        assert_eq!(reader.finish(), None);
    }

    #[test]
    fn a_long_event_under_the_limit_is_read() {
        let text = "x".repeat(EVENT_LIMIT - 200);
        let event = delta(&format!("{{\"content\":\"{text}\"}}"));
        let mut reader = StreamReader::new();
        assert_eq!(reader.feed(event.as_bytes(), Instant::now()), 1);
    }

    #[test]
    fn the_event_that_ends_an_answer_is_known_once_it_is_whole() {
        let at = Instant::now();
        for closing in [
            "data: [DONE]\n\n",
            "data:[DONE]\r\n\r\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{}}\n\n",
        ] {
            let mut reader = StreamReader::new();
            reader.feed(format!("{ROLE}\n\n{}{LAST}\n\n", word()).as_bytes(), at);
            assert!(!reader.is_closed());
            let (start, end) = closing.split_at(closing.len() - 1);
            reader.feed(start.as_bytes(), at);
            assert!(!reader.is_closed(), "{closing}");
            reader.feed(end.as_bytes(), at);
            assert!(reader.is_closed(), "{closing}");
            // Whatever comes after it.
            reader.feed(word().as_bytes(), at);
            assert!(reader.is_closed(), "{closing}");
        }

        let mut reader = StreamReader::new();
        for other in [
            delta(r#"{"content":"[DONE]"}"#).as_str(),
            "event: message_stop\n\n",
            ": [DONE]\n\n",
            "data: {\"type\":\"message_delta\"}\n\n",
            "data: {\"response\":{\"type\":\"response.completed\"}}\n\n",
            "data: [\"message_stop\"]\n\n",
        ] {
            reader.feed(other.as_bytes(), at);
            assert!(!reader.is_closed(), "{other}");
        }
    }

    #[test]
    fn done_is_not_an_event() {
        let at = Instant::now();
        let mut reader = StreamReader::new();
        assert_eq!(reader.feed(format!("{DONE}\n\n").as_bytes(), at), 0);
        assert_eq!(reader.feed(format!("{}{DONE}\n\n", word()).as_bytes(), at), 1);
        assert_eq!(reader.finish().unwrap().tokens, 1);
    }

    #[test]
    fn timings_of_a_whole_answer() {
        let body = r#"{"choices":[{"finish_reason":"stop","index":0,"message":{"role":"assistant","content":"word"}}],"object":"chat.completion","usage":{"completion_tokens":9,"prompt_tokens":11,"total_tokens":20},"timings":{"predicted_n":8,"predicted_ms":1547.0,"predicted_per_second":4.5249}}"#;
        assert_exact(figures_of_answer(body.as_bytes()));
    }

    #[test]
    fn usage_alone_gives_tokens_without_speed() {
        assert_eq!(
            figures_of_answer(br#"{"choices":[],"usage":{"completion_tokens":9}}"#),
            Some(Figures { tokens: 9, exact: true, per_sec: None, generation: None })
        );
    }

    #[test]
    fn a_whole_message_has_its_count_under_another_name() {
        let message = |more: &str| {
            let start = r#"{"type":"message","content":[{"type":"text","text":"filler"}]"#;
            figures_of_answer(format!("{start},{more}}}").as_bytes())
        };
        let count = |tokens| Figures { tokens, exact: true, per_sec: None, generation: None };
        let usage = r#""usage":{"input_tokens":11,"output_tokens":9}"#;
        assert_eq!(message(usage), Some(count(9)));
        let timings = r#""timings":{"predicted_n":8}"#;
        assert_eq!(message(&format!("{usage},{timings}")), Some(count(8)));
        for both in [
            r#""usage":{"completion_tokens":7,"output_tokens":9}"#,
            r#""usage":{"output_tokens":9,"completion_tokens":7}"#,
        ] {
            assert_eq!(message(both), Some(count(7)), "{both}");
        }
    }

    #[test]
    fn an_error_body_has_no_figures() {
        let body = br#"{"error":{"code":400,"message":"no","type":"invalid_request_error"}}"#;
        assert_eq!(figures_of_answer(body), None);
    }

    #[test]
    fn not_json_has_no_figures() {
        assert_eq!(figures_of_answer(b"<html>"), None);
        assert_eq!(figures_of_answer(b""), None);
        assert_eq!(figures_of_answer(b"\xff"), None);
    }

    #[test]
    fn figures_that_make_no_sense_are_left_out() {
        let figures = |timings: &str| {
            figures_of_answer(format!("{{\"timings\":{timings}}}").as_bytes())
        };
        let bare = Some(Figures { tokens: 8, exact: true, per_sec: None, generation: None });
        assert_eq!(figures(r#"{"predicted_n":8}"#), bare);
        assert_eq!(
            figures(r#"{"predicted_n":8,"predicted_ms":-1,"predicted_per_second":null}"#),
            bare
        );
        assert_eq!(
            figures(r#"{"predicted_n":8,"predicted_ms":1e300,"predicted_per_second":1e300}"#),
            bare
        );
        assert_eq!(figures(r#"{"predicted_n":-1}"#), None);
    }

    // What an answer may hold beside what is read: it can come from another person's machine.

    /// The figures of an answer with this in it, if it counts at all.
    fn whole(answer: &str) -> Option<u32> {
        figures_of_answer(answer.as_bytes()).map(|figures| figures.tokens)
    }

    /// Whether an event with this in it is output, the figures it gives, and whether it ends the
    /// answer.
    fn event(data: &str) -> (bool, Option<u32>, bool) {
        let mut reader = StreamReader::new();
        let is_output = reader.feed(format!("data: {data}\n\n").as_bytes(), Instant::now()) == 1;
        let is_closed = reader.is_closed();
        let exact = reader.finish().filter(|figures| figures.exact);
        (is_output, exact.map(|figures| figures.tokens), is_closed)
    }

    #[test]
    fn a_field_of_another_kind_counts_as_none() {
        for other in ["null", "true", "7", "-7", "7.5", "\"a\"", "[]", "[7]", "{}", "{\"a\":[7]}"] {
            // Each is lost alone, wherever it stands.
            let timings = format!(r#"{{"timings":{other},"usage":{{"completion_tokens":9}}}}"#);
            assert_eq!(whole(&timings), Some(9), "{timings}");
            let usage = format!(r#"{{"usage":{other},"timings":{{"predicted_n":8}}}}"#);
            assert_eq!(whole(&usage), Some(8), "{usage}");
            let speed = format!(
                r#"{{"timings":{{"predicted_ms":{other},"predicted_per_second":{other},"predicted_n":8}}}}"#
            );
            assert_eq!(whole(&speed), Some(8), "{speed}");
            let choices = format!(
                r#"{{"choices":{other},"type":"message_stop","usage":{{"completion_tokens":9}}}}"#
            );
            assert_eq!(event(&choices), (false, Some(9), true), "{choices}");
            let choice = format!(r#"{{"choices":[{other},{{"text":"a"}},{other}],"type":{other}}}"#);
            assert_eq!(event(&choice), (true, None, false), "{choice}");
            let delta = format!(r#"{{"choices":[{{"delta":{other},"text":"a"}}]}}"#);
            assert_eq!(event(&delta), (true, None, false), "{delta}");
            let delta = format!(r#"{{"delta":{other},"choices":[{{"text":"a"}}]}}"#);
            assert_eq!(event(&delta), (true, None, false), "{delta}");
            let delta = format!(r#"{{"choices":{other},"delta":{{"text":"a"}}}}"#);
            assert_eq!(event(&delta), (true, None, false), "{delta}");
            // The answer as a whole
            assert_eq!(whole(other), None, "{other}");
            assert_eq!(event(other), (false, None, false), "{other}");
        }
        for other in ["null", "true", "7", "[7]", "{\"a\":\"b\"}"] {
            let fields = format!(
                r#"{{"choices":[{{"delta":{{"content":{other},"reasoning_content":{other}}},"text":{other}}}]}}"#
            );
            assert_eq!(event(&fields), (false, None, false), "{fields}");
            let fields = format!(
                r#"{{"delta":{{"text":{other},"thinking":{other},"partial_json":{other}}}}}"#
            );
            assert_eq!(event(&fields), (false, None, false), "{fields}");
        }
        for other in ["null", "true", "7", "\"a\"", "{\"a\":7}"] {
            let calls = format!(r#"{{"choices":[{{"delta":{{"tool_calls":{other}}}}}]}}"#);
            assert_eq!(event(&calls), (false, None, false), "{calls}");
        }
        for tokens in
            ["null", "\"9\"", "9.0", "-1", "-9", "1e300", "4294967296", "[9]", "{\"a\":9}"]
        {
            for name in ["completion_tokens", "output_tokens"] {
                let answer = format!(r#"{{"usage":{{"{name}":{tokens}}}}}"#);
                assert_eq!(whole(&answer), None, "{answer}");
            }
        }
        // Whole numbers will do for times.
        let figures = figures_of_answer(
            br#"{"timings":{"predicted_n":8,"predicted_ms":1500,"predicted_per_second":5}}"#,
        );
        let generation = Some(Duration::from_millis(1500));
        assert_eq!(
            figures,
            Some(Figures { tokens: 8, exact: true, per_sec: Some(5.0), generation })
        );
    }

    #[test]
    fn of_a_field_that_is_there_twice_the_last_counts() {
        let tokens = |tokens: &str| format!(r#""usage":{{"completion_tokens":{tokens}}}"#);
        assert_eq!(whole(&format!("{{{},{}}}", tokens("8"), tokens("9"))), Some(9));
        assert_eq!(whole(&format!("{{{},\"usage\":null}}", tokens("8"))), None);
        assert_eq!(whole(&format!("{{{}}}", tokens("8,\"completion_tokens\":\"9\""))), None);
        // Nothing of the first is left in the second.
        let timings = r#"{"timings":{"predicted_n":7,"predicted_ms":1},"timings":{"predicted_n":8}}"#;
        assert_eq!(figures_of_answer(timings.as_bytes()).unwrap().generation, None);
        for (data, is_output) in [
            (r#"{"choices":[{"text":"a"}],"choices":[]}"#, false),
            (r#"{"choices":[],"choices":[{"text":"a"}]}"#, true),
            (r#"{"choices":[{"text":"a","text":""}]}"#, false),
            (r#"{"choices":[{"delta":{"content":"a"},"delta":{}}]}"#, false),
            (r#"{"choices":[{"delta":{"content":"a","content":null}}]}"#, false),
            (r#"{"choices":[{"delta":{"tool_calls":[7],"tool_calls":[]}}]}"#, false),
            (r#"{"delta":{"text":"a"},"delta":{}}"#, false),
            (r#"{"delta":{"thinking":"a","thinking":""}}"#, false),
        ] {
            assert_eq!(event(data), (is_output, None, false), "{data}");
        }
        assert!(!event(r#"{"type":"message_stop","type":"filler"}"#).2);
    }

    #[test]
    fn escapes_are_read_in_names_and_in_text() {
        let data = "{\"\\u0074ype\":\"message\\u005fstop\",\"ch\\u006fices\":[{\"text\":\"\\n\\\"\"}]}";
        assert_eq!(event(data), (true, None, true));
        assert_eq!(whole(r#"{"us\u0061ge":{"completion\u005ftokens":9}}"#), Some(9));
    }

    #[test]
    fn an_answer_that_breaks_off_or_goes_on_has_no_figures() {
        let whole_one = r#"{"usage":{"completion_tokens":9},"choices":[{"text":"a"}]}"#;
        assert_eq!(whole(whole_one), Some(9));
        for end in 1..whole_one.len() {
            assert_eq!(whole(&whole_one[..end]), None);
            assert_eq!(event(&whole_one[..end]), (false, None, false));
        }
        assert_eq!(whole(&format!("{whole_one} 7")), None);
        // Bytes that are no text spoil it wherever they are.
        let strange = [&b"{\"a\":\"\xff\","[..], &whole_one.as_bytes()[1..]].concat();
        assert_eq!(figures_of_answer(&strange), None);
    }

    /// Answers of `length` bytes that take many times that if they are built, each with `9`
    /// tokens in its `usage`.
    fn hostile(length: usize) -> impl Iterator<Item = (String, String)> {
        const USAGE: &str = r#","usage":{"completion_tokens":9}}"#;
        let places = [
            r#"{"choices":["#,
            r#"{"choices":[{"text":["#,
            r#"{"choices":[{"delta":{"tool_calls":["#,
            r#"{"filler":["#,
            r#"{"delta":["#,
            r#"{"delta":{"partial_json":["#,
            r#"{"usage":{"output_tokens":["#,
            r#"{"timings":["#,
            r#"{"timings":{"predicted_n":["#,
            r#"{"timings":{"filler":["#,
            r#"{"type":["#,
        ];
        let shapes = [r#"{"":0},"#, "[0],", r#"{"text":""},"#];
        places.into_iter().flat_map(move |place| {
            shapes.into_iter().map(move |shape| {
                // Whatever the place has opened, but for the outermost, is closed again.
                let closing: String = place[1..]
                    .chars()
                    .rev()
                    .filter_map(|c| match c {
                        '[' => Some(']'),
                        '{' => Some('}'),
                        _ => None,
                    })
                    .collect();
                let room = length - place.len() - 1 - closing.len() - USAGE.len();
                let answer =
                    [place, &shape.repeat(room / shape.len()), "0", &closing, USAGE].concat();
                (format!("{place}{shape}"), answer)
            })
        })
    }

    /// Left out of the fast tests, for they take seconds each.
    mod slow {
        use super::*;

        #[test]
        fn a_hostile_answer_takes_no_memory() {
            let mut most = 0;
            for (name, answer) in hostile(8 * 1024 * 1024) {
                let (figures, peak) = peak_of(|| figures_of_answer(answer.as_bytes()));
                assert_eq!(figures.map(|figures| figures.tokens), Some(9), "{name}");
                most = most.max(peak);
            }
            assert!(most < 64 * 1024, "{most} bytes");
        }

        #[test]
        fn a_hostile_event_takes_little_more_than_its_own_length() {
            let mut most = 0;
            for (name, data) in hostile(EVENT_LIMIT - 100) {
                let event = format!("data: {data}\n\n");
                let (figures, peak) = peak_of(|| {
                    let mut reader = StreamReader::new();
                    for _ in 0..2 {
                        for piece in event.as_bytes().chunks(16 * 1024) {
                            reader.feed(piece, Instant::now());
                        }
                    }
                    reader.finish()
                });
                assert_eq!(figures.map(|figures| figures.tokens), Some(9), "{name}");
                most = most.max(peak);
            }
            // An event of nothing but lines.
            let lines = "data:\n".repeat(EVENT_LIMIT / 6 - 1) + "\n";
            let mut reader = StreamReader::new();
            let ((), peak) = peak_of(|| {
                reader.feed(lines.as_bytes(), Instant::now());
            });
            assert!(!reader.gave_up);
            assert!(most.max(peak) <= 3 * EVENT_LIMIT, "{most}, {peak} bytes");
        }
    }

    /// The most that one can still cost: names and texts with escapes are copied, one at a time,
    /// and of lists in lists it is noted how deep they are.
    #[test]
    fn names_texts_and_depth_take_no_more_than_a_few_times_the_answer() {
        let length = 1024 * 1024;
        let escapes = "\\n".repeat(length / 2);
        for answer in [
            format!(r#"{{"{escapes}":0}}"#),
            format!(r#"{{"type":"{escapes}"}}"#),
            format!(r#"{{"choices":[{{"text":"{escapes}"}}]}}"#),
            "[".repeat(length),
            format!(r#"{{"filler":{}"#, "[".repeat(length)),
            format!(r#"{{"timings":{}"#, r#"{"a":"#.repeat(length / 5)),
        ] {
            let (figures, peak) = peak_of(|| figures_of_answer(answer.as_bytes()));
            assert_eq!(figures, None);
            assert!(peak <= 3 * length, "{peak} bytes for {}", &answer[..20]);
        }
    }
}
