//! What an engine gets as the body of a request. That of a friend or of a web page is made anew
//! from the parts that are known: engines read files by path, fetch addresses, run tools of their
//! own and load other models if a field says so, and each of them reads JSON a little differently.
//! That of the user's own programs only gets the model's name.
//!
//! The body is read where it lies, and what is written is looked at, not what came: so nothing
//! hides behind another way to write the same text.

pub(super) mod json;
#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::mem;

use axum::body::Bytes;

use super::generate::cleaned;
use json::{items, members, write_text};

/// Why a body goes to no engine.
#[derive(Debug, PartialEq)]
pub enum BadBody {
    /// It is no JSON object, or is nested too deeply.
    NotJson,
    /// It has this field, or content of this kind: at most 80 characters, fit to be shown.
    NotAllowed(String),
}

type Result<T> = std::result::Result<T, BadBody>;

/// How deep lists and objects may lie in each other: serde_json goes as far when it builds a value.
const DEEPEST: usize = 127;
/// What OpenAI's types ask for in each text of an earlier answer. What was there is left out.
const ANNOTATIONS: &[u8] = br#","annotations":[]"#;
/// How much longer a body may get by these, beside a part of its own length: enough for thousands.
const ROOM_FOR_ANNOTATIONS: usize = 64 * 1024;
/// The longest parameters of a `data:` address that are left out, in characters.
const LONGEST_PARAMETERS: usize = 256;
/// The longest kind of media, such as `image/png`.
const LONGEST_KIND: usize = 64;

/// What a known field may hold.
#[derive(Clone, Copy)]
enum Rule {
    /// The name of the model, whatever was there.
    Model,
    /// `false`, whatever was there.
    No,
    /// Nothing: without it the answer would be another one.
    Nothing,
    /// The `type` of what it is in. As `null` it is left out.
    Kind,
    /// `null`, `true`, `false`, a number or a text.
    Plain,
    /// `true` or `false`.
    Switch,
    /// A text or a list of texts.
    Texts,
    /// An object or a list of plain values.
    PlainValues,
    /// A text, or a list of texts, numbers and lists of numbers.
    Prompt,
    /// Anything in which no name is there twice: what a tool was called with. It is a part of the
    /// conversation, which an engine only writes into the prompt, so what a `$ref` in it says does
    /// not matter.
    Free,
    /// The same without what leads out of it. An engine works with a schema: it makes a grammar of
    /// it or checks calls by it, and some fetch what it refers to. It may not be a text, for that
    /// would not be looked at.
    Schema,
    Object(Known),
    Objects(Known),
    /// The items of `input`.
    Items,
    /// A text or a list of parts.
    Content,
    Tools,
    Choice,
    /// An address, or an object with one.
    Picture,
    Address,
    Base64,
    /// Such as `image/png` or `wav`.
    MediaType,
    /// Where a picture's content is, and where a document's is.
    PictureSource,
    DocumentSource,
}

impl Rule {
    /// Whether what it is in makes no sense without it.
    fn is_needed(self) -> bool {
        use Rule::*;
        matches!(self, Picture | Address | Base64 | PictureSource | DocumentSource)
    }
}

/// The names that are known in an object. Every other is left out.
type Known = &'static [&'static [(&'static str, Rule)]];

const OF_ALL: &[(&str, Rule)] = &[
    ("model", Rule::Model),
    ("stream", Rule::Plain),
    ("stream_options", Rule::Object(&[&[("include_usage", Rule::Plain)]])),
    ("temperature", Rule::Plain),
    ("top_p", Rule::Plain),
    ("top_k", Rule::Plain),
    ("min_p", Rule::Plain),
    ("typical_p", Rule::Plain),
    ("seed", Rule::Plain),
    ("stop", Rule::Texts),
    ("frequency_penalty", Rule::Plain),
    ("presence_penalty", Rule::Plain),
    ("repeat_penalty", Rule::Plain),
    ("repetition_penalty", Rule::Plain),
    ("logit_bias", Rule::PlainValues),
    ("max_tokens", Rule::Plain),
];

const OF_CHAT: &[(&str, Rule)] = &[
    ("store", Rule::No),
    ("messages", Rule::Objects(MESSAGE)),
    ("max_completion_tokens", Rule::Plain),
    ("response_format", Rule::Object(FORMAT)),
    ("tools", Rule::Tools),
    ("tool_choice", Rule::Choice),
    ("parallel_tool_calls", Rule::Plain),
    ("reasoning_effort", Rule::Plain),
    ("reasoning", Rule::Object(REASONING)),
    ("verbosity", Rule::Plain),
    ("logprobs", Rule::Plain),
    ("top_logprobs", Rule::Plain),
    ("chat_template_kwargs", Rule::Object(TEMPLATE)),
];

const OF_COMPLETIONS: &[(&str, Rule)] = &[
    ("prompt", Rule::Prompt),
    ("suffix", Rule::Plain),
    ("logprobs", Rule::Plain),
    ("echo", Rule::Switch),
];

const OF_RESPONSES: &[(&str, Rule)] = &[
    ("store", Rule::No),
    ("input", Rule::Items),
    ("instructions", Rule::Content),
    ("max_output_tokens", Rule::Plain),
    ("text", Rule::Object(&[&[("format", Rule::Object(FORMAT)), ("verbosity", Rule::Plain)]])),
    ("tools", Rule::Tools),
    ("tool_choice", Rule::Choice),
    ("parallel_tool_calls", Rule::Plain),
    ("reasoning", Rule::Object(REASONING)),
    ("include", Rule::Texts),
    ("truncation", Rule::Plain),
    ("top_logprobs", Rule::Plain),
    ("previous_response_id", Rule::Nothing),
    ("conversation", Rule::Nothing),
    ("prompt", Rule::Nothing),
];

const OF_MESSAGES: &[(&str, Rule)] = &[
    ("messages", Rule::Objects(MESSAGE)),
    ("system", Rule::Content),
    ("stop_sequences", Rule::Texts),
    ("tools", Rule::Tools),
    ("tool_choice", Rule::Choice),
    ("thinking", Rule::Object(THINKING)),
    ("output_config", Rule::Object(OUTPUT)),
];

/// A picture among the texts is refused, for it can be an address.
const OF_EMBEDDINGS: &[(&str, Rule)] = &[
    ("model", Rule::Model),
    ("input", Rule::Prompt),
    ("encoding_format", Rule::Plain),
    ("dimensions", Rule::Plain),
];

const REASONING: Known = &[&[
    ("effort", Rule::Plain),
    ("summary", Rule::Plain),
    ("max_tokens", Rule::Plain),
    ("enabled", Rule::Plain),
]];
const THINKING: Known =
    &[&[("type", Rule::Kind), ("budget_tokens", Rule::Plain), ("display", Rule::Plain)]];
const OUTPUT: Known = &[&[("effort", Rule::Plain), ("format", Rule::Object(FORMAT))]];
const TEMPLATE: Known = &[&[("enable_thinking", Rule::Plain), ("reasoning_effort", Rule::Plain)]];

const OF_A_SCHEMA: &[(&str, Rule)] = &[
    ("name", Rule::Plain),
    ("description", Rule::Plain),
    ("schema", Rule::Schema),
    ("strict", Rule::Plain),
];
const FORMAT: Known =
    &[&[("type", Rule::Kind), ("json_schema", Rule::Object(&[OF_A_SCHEMA]))], OF_A_SCHEMA];

const OF_A_MESSAGE: &[(&str, Rule)] = &[
    ("role", Rule::Plain),
    ("content", Rule::Content),
    ("name", Rule::Plain),
    ("tool_calls", Rule::Objects(CALL)),
    ("tool_call_id", Rule::Plain),
    ("reasoning_content", Rule::Plain),
    ("reasoning", Rule::Plain),
    ("refusal", Rule::Plain),
];
const MESSAGE: Known = &[OF_A_MESSAGE];
const CALL: Known = &[&[
    ("id", Rule::Plain),
    ("type", Rule::Kind),
    ("function", Rule::Object(&[&[("name", Rule::Plain), ("arguments", Rule::Free)]])),
    ("custom", Rule::Object(&[&[("name", Rule::Plain), ("input", Rule::Free)]])),
]];
const OF_AN_ITEM: &[(&str, Rule)] = &[
    ("type", Rule::Kind),
    ("id", Rule::Plain),
    ("call_id", Rule::Plain),
    ("status", Rule::Plain),
    ("arguments", Rule::Free),
    ("input", Rule::Free),
    ("output", Rule::Content),
    ("namespace", Rule::Plain),
    ("execution", Rule::Plain),
    ("summary", Rule::Content),
    ("encrypted_content", Rule::Plain),
    ("tools", Rule::Tools),
];
const ITEM: Known = &[OF_A_MESSAGE, OF_AN_ITEM];
/// What Codex's agents say to each other. In other kinds of items `action` is what a tool of the
/// engine did, and `prompt` may be one that is stored.
const ITEM_OF_AGENTS: Known = &[
    OF_A_MESSAGE,
    OF_AN_ITEM,
    &[
        ("author", Rule::Plain),
        ("recipient", Rule::Plain),
        ("action", Rule::Plain),
        ("prompt", Rule::Plain),
        ("text", Rule::Plain),
    ],
];

const OF_A_FUNCTION: &[(&str, Rule)] = &[
    ("type", Rule::Kind),
    ("name", Rule::Plain),
    ("description", Rule::Plain),
    ("parameters", Rule::Schema),
    ("input_schema", Rule::Schema),
    ("strict", Rule::Plain),
    ("format", Rule::Schema),
    ("function", Rule::Object(CALLED)),
    ("defer_loading", Rule::Switch),
];
const FUNCTION: Known = &[OF_A_FUNCTION];
const CUSTOM_OF_CHAT: Known = &[
    OF_A_FUNCTION,
    &[(
        "custom",
        Rule::Object(&[&[
            ("name", Rule::Plain),
            ("description", Rule::Plain),
            ("format", Rule::Schema),
        ]]),
    )],
];
const CALLED: Known = &[&[
    ("name", Rule::Plain),
    ("description", Rule::Plain),
    ("parameters", Rule::Schema),
    ("strict", Rule::Plain),
]];
const NAMESPACE: Known = &[&[
    ("type", Rule::Kind),
    ("name", Rule::Plain),
    ("description", Rule::Plain),
    ("tools", Rule::Tools),
    ("defer_loading", Rule::Switch),
]];
const TOOL_SEARCH: Known = &[&[
    ("type", Rule::Kind),
    ("execution", Rule::Plain),
    ("name", Rule::Plain),
    ("description", Rule::Plain),
    ("parameters", Rule::Schema),
    ("defer_loading", Rule::Switch),
]];
const CHOICE: Known = &[&[
    ("type", Rule::Kind),
    ("name", Rule::Plain),
    ("function", Rule::Object(&[&[("name", Rule::Plain)]])),
    ("custom", Rule::Object(&[&[("name", Rule::Plain)]])),
    ("disable_parallel_tool_use", Rule::Plain),
]];

const PICTURE: Known = &[&[("url", Rule::Address), ("detail", Rule::Plain)]];
const IN_BASE64: Known =
    &[&[("type", Rule::Kind), ("media_type", Rule::MediaType), ("data", Rule::Base64)]];
const IN_TEXT: Known =
    &[&[("type", Rule::Kind), ("media_type", Rule::MediaType), ("data", Rule::Plain)]];

/// What a part of some content may hold, by its kind.
fn known_part(kind: &str) -> Option<Known> {
    const ANY: &[(&str, Rule)] = &[("type", Rule::Kind), ("id", Rule::Plain)];
    Some(match kind {
        "text" | "input_text" | "output_text" | "summary_text" | "reasoning_text" => {
            &[ANY, &[("text", Rule::Plain)]]
        }
        "refusal" => &[ANY, &[("refusal", Rule::Plain)]],
        "thinking" => &[ANY, &[("thinking", Rule::Plain), ("signature", Rule::Plain)]],
        "redacted_thinking" => &[ANY, &[("data", Rule::Plain)]],
        "encrypted_content" => &[ANY, &[("encrypted_content", Rule::Plain)]],
        "tool_use" => &[ANY, &[("name", Rule::Plain), ("input", Rule::Free)]],
        "tool_result" => &[
            ANY,
            &[
                ("tool_use_id", Rule::Plain),
                ("is_error", Rule::Plain),
                ("content", Rule::Content),
            ],
        ],
        "search_result" => &[ANY, &[("title", Rule::Plain), ("content", Rule::Content)]],
        "tool_reference" => &[ANY, &[("tool_name", Rule::Plain)]],
        "image_url" => &[ANY, &[("image_url", Rule::Picture)]],
        // A picture that is stored elsewhere has a `file_id`.
        "input_image" => &[
            ANY,
            &[
                ("file_id", Rule::Nothing),
                ("image_url", Rule::Picture),
                ("detail", Rule::Plain),
            ],
        ],
        "input_audio" => {
            const AUDIO: Known = &[&[("data", Rule::Base64), ("format", Rule::MediaType)]];
            &[ANY, &[("input_audio", Rule::Object(AUDIO))]]
        }
        "image" => &[ANY, &[("source", Rule::PictureSource)]],
        "document" => &[
            ANY,
            &[
                ("source", Rule::DocumentSource),
                ("title", Rule::Plain),
                ("context", Rule::Plain),
            ],
        ],
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Path {
    Chat,
    Completions,
    Responses,
    Messages,
    Embeddings,
}

/// The body of a friend's or a page's request as an engine may have it. `path`: one of
/// `PATHS_OF_PAGES`; it says by which rules. `model`: what the engine calls it.
pub fn remade(path: &str, body: &[u8], model: &str) -> Result<Vec<u8>> {
    let (path, known): (_, Known) = match path {
        "/v1/chat/completions" => (Path::Chat, &[OF_ALL, OF_CHAT]),
        "/v1/completions" => (Path::Completions, &[OF_ALL, OF_COMPLETIONS]),
        "/v1/responses" => (Path::Responses, &[OF_ALL, OF_RESPONSES]),
        // What is counted is a message that is not sent yet.
        "/v1/messages" | "/v1/messages/count_tokens" => {
            (Path::Messages, &[OF_ALL, OF_MESSAGES])
        }
        "/v1/embeddings" => (Path::Embeddings, &[OF_EMBEDDINGS]),
        _ => return Err(not_allowed(path)),
    };
    // First of all, for a deep one would take memory while it is checked.
    let is_too_deep = json::depth(body) > DEEPEST;
    if is_too_deep || str::from_utf8(body).is_err() || !json::is_object(body) {
        return Err(BadBody::NotJson);
    }
    let mut fields = read(known, body)?;
    let has = |fields: &[Field], name| fields.iter().any(|field| field.name == name);
    if !has(&fields, "model") {
        fields.insert(0, Field { name: "model", rule: Rule::Model, value: b"null" });
    }
    if path == Path::Responses && !has(&fields, "store") {
        fields.push(Field { name: "store", rule: Rule::No, value: b"null" });
    }
    // It goes to the end, for it depends on the tools.
    let choice = fields.iter().position(|field| field.name == "tool_choice");
    let choice = choice.map(|at| fields.remove(at));

    let model = serde_json::to_vec(model).expect("a text can be written");
    let room = match path {
        Path::Responses => body.len() / 32 + ROOM_FOR_ANNOTATIONS,
        _ => 0,
    };
    // Nothing gets longer by being written again but what `room` is for. The rest is for the name
    // `model` and for `store`, which are added once.
    let mut out = Vec::with_capacity(body.len() + model.len() + room + 64);
    out.push(b'{');
    let chosen = match &choice {
        Some(choice) => chosen(choice.value)?,
        None => None,
    };
    let mut remade = Remade {
        path,
        model,
        out,
        chosen,
        is_kept: false,
        is_left_out: false,
        tools: 0,
        room,
        is_in_namespace: false,
        nesting: 0,
    };
    let mut is_without_tools = false;
    for field in &fields {
        let (written, tools) = (remade.out.len(), remade.tools);
        remade.field(field)?;
        if field.name == "tools" && remade.tools == tools {
            remade.out.truncate(written);
            is_without_tools = true;
        }
    }
    // An item may have brought some.
    if let Some(choice) = choice.filter(|_| !is_without_tools || remade.tools > 0) {
        remade.field(&choice)?;
    }
    remade.out.push(b'}');
    Ok(remade.out)
}

/// The body of a request of the user's own programs: only the model's name is written in,
/// everything else stays byte for byte, also what is no text. Whatever is called `model`, in any
/// capitals, gives way to it: programs written in Go, such as Ollama, take them all for the same.
pub fn with_model(body: &Bytes, model: &str) -> Result<Bytes> {
    if !json::is_object(body) {
        return Err(BadBody::NotJson);
    }
    let model = serde_json::to_vec(model).expect("a text can be written");
    let name = br#""model""#;
    let names_it = |member: &json::Member| {
        json::word(member.name).is_some_and(|name| name.eq_ignore_ascii_case("model"))
    };
    let last = members(body).filter(names_it).last();
    if let Some(last) = &last
        && last.name == name
        && last.value == model
        && members(body).filter(names_it).count() == 1
    {
        return Ok(body.clone());
    }
    let mut out = Vec::with_capacity(body.len() + model.len() + r#""model":,"#.len());
    let Some(last) = last else {
        let inside = body.iter().position(|byte| *byte == b'{').map_or(0, |at| at + 1);
        out.extend_from_slice(&body[..inside]);
        out.extend_from_slice(name);
        out.push(b':');
        out.extend_from_slice(&model);
        if members(body).next().is_some() {
            out.push(b',');
        }
        out.extend_from_slice(&body[inside..]);
        return Ok(out.into());
    };
    let mut copied = 0;
    let mut is_dropping = false;
    for member in members(body) {
        // One that is dropped goes with the comma after it: another one follows.
        if is_dropping {
            copied = member.start;
        }
        is_dropping = names_it(&member) && member.start < last.start;
        if is_dropping {
            out.extend_from_slice(&body[copied..member.start]);
        }
    }
    out.extend_from_slice(&body[copied..last.start]);
    out.extend_from_slice(name);
    out.extend_from_slice(&body[last.start + last.name.len()..last.value_start]);
    out.extend_from_slice(&model);
    out.extend_from_slice(&body[last.value_start + last.value.len()..]);
    Ok(out.into())
}

/// `name` is a field, or a kind of content.
fn not_allowed(name: &str) -> BadBody {
    BadBody::NotAllowed(cleaned(name))
}

/// The same for a name with its quotes.
fn not_allowed_as_is(name: &[u8]) -> BadBody {
    not_allowed(&String::from_utf8_lossy(&name[1..name.len() - 1]))
}

/// A known field as it came.
struct Field<'a> {
    name: &'static str,
    rule: Rule,
    value: &'a [u8],
}

/// The known fields of an object, in their order. One that is there twice is refused: engines
/// differ in which one counts.
fn read<'a>(known: Known, object: &'a [u8]) -> Result<Vec<Field<'a>>> {
    let mut fields = Vec::<Field>::new();
    for member in members(object) {
        let mut names = known.iter().copied().flatten();
        let Some(&(name, rule)) = names.find(|(name, _)| json::is_name(member.name, name)) else {
            continue;
        };
        if fields.iter().any(|field| field.name == name) {
            return Err(not_allowed(name));
        }
        fields.push(Field { name, rule, value: member.value });
    }
    Ok(fields)
}

/// One field of an object, if it is there. `None` also if this is no object.
fn field<'a>(object: &'a [u8], name: &'static str) -> Result<Option<&'a [u8]>> {
    let mut found = None;
    if object[0] != b'{' {
        return Ok(found);
    }
    for member in members(object).filter(|member| json::is_name(member.name, name)) {
        if found.replace(member.value).is_some() {
            return Err(not_allowed(name));
        }
    }
    Ok(found)
}

/// The same for one that holds a word: a name or a kind. `None` also if it is `null`.
fn word<'a>(object: &'a [u8], name: &'static str) -> Result<Option<Cow<'a, str>>> {
    match field(object, name)? {
        None | Some(b"null") => Ok(None),
        Some(value) => json::word(value).map(Some).ok_or_else(|| not_allowed(name)),
    }
}

/// Whether an object has this `type`. Not so if it has another one or none, or is no object.
fn is_of_kind(object: &[u8], kind: &str) -> Result<bool> {
    let given = field(object, "type")?.and_then(json::word);
    Ok(given.is_some_and(|given| given == kind))
}

/// The name of a tool, or of the one that is chosen: its own, or that in the first of these fields
/// that has one.
fn tool_name<'a>(tool: &'a [u8], within: &[&'static str]) -> Result<Option<Cow<'a, str>>> {
    let mut name = word(tool, "name")?;
    for outer in within {
        if name.is_none()
            && let Some(inner) = field(tool, outer)?
        {
            name = word(inner, "name")?;
        }
    }
    Ok(name)
}

/// The name of the tool that must be used, if one is named.
fn chosen(choice: &[u8]) -> Result<Option<Cow<'_, str>>> {
    match choice[0] {
        b'"' => json::word(choice).map(Some).ok_or_else(|| not_allowed("tool_choice")),
        _ => tool_name(choice, &["function", "custom"]),
    }
}

/// A body that is being written.
struct Remade<'a> {
    path: Path,
    /// As JSON.
    model: Vec<u8>,
    out: Vec<u8>,
    /// The tool that must be used, and whether one of this name was kept or left out.
    chosen: Option<Cow<'a, str>>,
    is_kept: bool,
    is_left_out: bool,
    /// How many tools were kept.
    tools: usize,
    /// How many bytes may still be added for `ANNOTATIONS`.
    room: usize,
    /// Whether it is in a namespace now: that may not hold another one.
    is_in_namespace: bool,
    /// How deep it is in content that holds other content. See `part`.
    nesting: u8,
}

impl Remade<'_> {
    /// Goes on in an object or a list, and says how much was written before.
    fn go_on(&mut self) -> usize {
        let written = self.out.len();
        // No value ends like this, so this is the start.
        if !self.out.ends_with(b"{") && !self.out.ends_with(b"[") {
            self.out.push(b',');
        }
        written
    }

    fn field(&mut self, field: &Field) -> Result<()> {
        let written = self.go_on();
        self.out.push(b'"');
        self.out.extend_from_slice(field.name.as_bytes());
        self.out.extend_from_slice(b"\":");
        if !self.value(field)? {
            self.out.truncate(written);
        }
        Ok(())
    }

    /// Writes what a field holds. `false` if the field is to be left out.
    fn value(&mut self, field: &Field) -> Result<bool> {
        let Field { name, rule, value } = *field;
        let refused = || Err(not_allowed(name));
        let first = value[0];
        match rule {
            Rule::Model => self.out.extend_from_slice(&self.model),
            Rule::No => self.out.extend_from_slice(b"false"),
            Rule::Nothing | Rule::Kind if value == b"null" => return Ok(false),
            Rule::Nothing => return refused(),
            Rule::Address | Rule::Base64 | Rule::MediaType => {
                if first != b'"' {
                    return refused();
                }
                let start = self.out.len();
                let text = write_text(&mut self.out, value).ok_or(BadBody::NotJson)?;
                let is_fine = match rule {
                    Rule::MediaType => is_media_type(text),
                    Rule::Base64 => put_base64_right(&mut self.out, start + 1),
                    _ => put_address_right(&mut self.out, start + 1),
                };
                if !is_fine {
                    return refused();
                }
            }
            Rule::Picture if first == b'"' => {
                return self.value(&Field { rule: Rule::Address, ..*field });
            }
            Rule::Picture => self.object(name, PICTURE, value)?,
            Rule::PictureSource | Rule::DocumentSource => {
                let known = match (word(value, "type")?.as_deref(), rule) {
                    (Some("base64"), _) => IN_BASE64,
                    (Some("text"), Rule::DocumentSource) => IN_TEXT,
                    _ => return refused(),
                };
                self.object(name, known, value)?;
            }
            _ if value == b"null" => self.out.extend_from_slice(value),
            Rule::Kind if first == b'"' => self.plain(name, value)?,
            Rule::Kind => return refused(),
            Rule::Plain => self.plain(name, value)?,
            Rule::Switch if matches!(value, b"true" | b"false") => self.plain(name, value)?,
            Rule::Switch => return refused(),
            Rule::Free => self.free(value)?,
            Rule::Schema if matches!(first, b'{' | b't' | b'f') => self.schema(value)?,
            Rule::Schema => return refused(),
            Rule::PlainValues => {
                if json::depth(value) != 1 {
                    return refused();
                }
                self.free(value)?;
            }
            Rule::Texts | Rule::Prompt | Rule::Items | Rule::Content if first == b'"' => {
                self.plain(name, value)?;
            }
            Rule::Object(known) => self.object(name, known, value)?,
            Rule::Choice => return self.choice(value),
            // The rest are lists.
            _ if first != b'[' => return refused(),
            Rule::Texts => {
                self.list(value, |remade, item| match item[0] {
                    b'"' => remade.plain(name, item).map(|()| true),
                    _ => refused(),
                })?;
            }
            Rule::Prompt => {
                self.list(value, |remade, item| match item[0] {
                    b'"' | b'-' | b'0'..=b'9' => remade.plain(name, item).map(|()| true),
                    b'[' => remade.numbers(name, item).map(|()| true),
                    _ => refused(),
                })?;
            }
            Rule::Objects(known) => {
                self.list(value, |remade, item| {
                    remade.object(name, known, item).map(|()| true)
                })?;
            }
            Rule::Items => self.list(value, Self::item)?,
            Rule::Content => self.parts(value, Self::part)?,
            Rule::Tools => self.list(value, Self::tool)?,
        }
        Ok(true)
    }

    /// `null`, `true`, `false`, a number or a text.
    fn plain(&mut self, name: &str, value: &[u8]) -> Result<()> {
        match value[0] {
            b'{' | b'[' => return Err(not_allowed(name)),
            b'"' => {
                write_text(&mut self.out, value).ok_or(BadBody::NotJson)?;
            }
            _ => self.out.extend_from_slice(value),
        }
        Ok(())
    }

    fn numbers(&mut self, name: &str, list: &[u8]) -> Result<()> {
        self.list(list, |remade, item| match item[0] {
            b'-' | b'0'..=b'9' => remade.plain(name, item).map(|()| true),
            _ => Err(not_allowed(name)),
        })
    }

    fn free(&mut self, value: &[u8]) -> Result<()> {
        let start = self.out.len();
        json::write_again(&mut self.out, value).ok_or(BadBody::NotJson)?;
        json::name_twice(&self.out[start..]).map_or(Ok(()), |name| Err(not_allowed_as_is(name)))
    }

    fn schema(&mut self, value: &[u8]) -> Result<()> {
        let start = self.out.len();
        json::write_schema(&mut self.out, value).ok_or(BadBody::NotJson)?;
        let written = &self.out[start..];
        json::reference_elsewhere(written)
            .or_else(|| json::name_twice(written))
            .map_or(Ok(()), |name| Err(not_allowed_as_is(name)))
    }

    /// `name`: the field that it is in.
    fn object(&mut self, name: &str, known: Known, value: &[u8]) -> Result<()> {
        if value[0] != b'{' {
            return Err(not_allowed(name));
        }
        let fields = read(known, value)?;
        self.out.push(b'{');
        for field in &fields {
            self.field(field)?;
        }
        self.out.push(b'}');
        let mut needed = known.iter().copied().flatten().filter(|(_, rule)| rule.is_needed());
        if let Some((name, _)) = needed.find(|(name, _)| !fields.iter().any(|f| f.name == *name)) {
            return Err(not_allowed(name));
        }
        Ok(())
    }

    /// `write` says whether it kept the item.
    fn list(
        &mut self,
        list: &[u8],
        mut write: impl FnMut(&mut Self, &[u8]) -> Result<bool>,
    ) -> Result<()> {
        self.out.push(b'[');
        for item in items(list) {
            let written = self.go_on();
            if !write(self, item)? {
                self.out.truncate(written);
            }
        }
        self.out.push(b']');
        Ok(())
    }

    /// The parts of some content. If none of them was kept, it is an empty text.
    fn parts(
        &mut self,
        list: &[u8],
        write: impl FnMut(&mut Self, &[u8]) -> Result<bool>,
    ) -> Result<()> {
        let written = self.out.len();
        self.list(list, write)?;
        if self.out.ends_with(b"[]") && items(list).next().is_some() {
            self.out.truncate(written);
            self.out.extend_from_slice(b"\"\"");
        }
        Ok(())
    }

    fn part(&mut self, part: &[u8]) -> Result<bool> {
        let Some(kind) = word(part, "type")? else { return Err(not_allowed("content")) };
        if kind == "tool_addition" && self.path == Path::Messages {
            return self.tool_addition(part);
        }
        if kind == "tool_removal" && self.path == Path::Messages {
            return self.tool_removal(part);
        }
        // Only says that another model took over in the middle of an answer.
        if kind == "fallback" {
            return Ok(false);
        }
        // Each of these may hold what comes after it here, and nothing else that holds content.
        let nesting = match &*kind {
            "tool_result" => 1,
            "search_result" => 2,
            _ => 3,
        };
        if nesting < 3 && nesting <= self.nesting {
            return Err(not_allowed(&kind));
        }
        let known = known_part(&kind).ok_or_else(|| not_allowed(&kind))?;
        let written = self.out.len();
        let outside = mem::replace(&mut self.nesting, nesting);
        self.object("content", known, part)?;
        self.nesting = outside;
        if kind == "output_text" && self.path == Path::Responses {
            // Of very many tiny texts not all get them, so that the memory for a body is bounded.
            // It counts by how much each gets longer than it came.
            let length = self.out.len() - written + ANNOTATIONS.len();
            if let Some(room) = self.room.checked_sub(length.saturating_sub(part.len())) {
                self.room = room;
                self.out.pop();
                self.out.extend_from_slice(ANNOTATIONS);
                self.out.push(b'}');
            }
        }
        Ok(true)
    }

    /// The same way it tells that a tool is there no more.
    fn tool_removal(&mut self, part: &[u8]) -> Result<bool> {
        let Some(tool) = field(part, "tool")? else { return Ok(false) };
        if !is_of_kind(tool, "tool_reference")? {
            return Ok(false);
        }
        let Some(name) = field(tool, "name")?.filter(|name| name[0] == b'"') else {
            return Ok(false);
        };
        self.out.extend_from_slice(
            br#"{"type":"tool_removal","tool":{"type":"tool_reference","name":"#,
        );
        self.plain("name", name)?;
        self.out.extend_from_slice(b"}}");
        Ok(true)
    }

    /// Claude Code tells of a tool in the middle of a conversation like this. One that no client
    /// runs, or in another shape, is left out.
    fn tool_addition(&mut self, part: &[u8]) -> Result<bool> {
        let Some(tool) = field(part, "tool")? else { return Ok(false) };
        let is_definition = is_of_kind(tool, "tool_definition")?;
        let definition = field(tool, "definition")?.filter(|definition| definition[0] == b'{');
        let Some(definition) = definition.filter(|_| is_definition) else { return Ok(false) };
        self.out.extend_from_slice(
            br#"{"type":"tool_addition","tool":{"type":"tool_definition","definition":"#,
        );
        let is_kept = self.tool(definition)?;
        self.out.extend_from_slice(b"}}");
        Ok(is_kept)
    }

    /// An item of `input`. One without a kind is a message if it has a role. Else it could be a
    /// reference to a stored item by its `id`.
    fn item(&mut self, item: &[u8]) -> Result<bool> {
        let known = match word(item, "type")?.as_deref() {
            None if field(item, "role")?.is_some() => ITEM,
            Some(
                "message"
                | "reasoning"
                | "function_call"
                | "function_call_output"
                | "custom_tool_call"
                | "custom_tool_call_output"
                | "tool_search_call"
                | "tool_search_output"
                | "additional_tools",
            ) => ITEM,
            Some(
                "agent_message"
                | "multi_agent_call"
                | "multi_agent_call_output"
                | "compaction_trigger",
            ) => ITEM_OF_AGENTS,
            // A search that OpenAI made. What it found is in the answer after it.
            Some("web_search_call") => return Ok(false),
            _ => return Err(not_allowed("input")),
        };
        self.object("input", known, item).map(|()| true)
    }

    /// Keeps a tool if the client runs it itself.
    fn tool(&mut self, tool: &[u8]) -> Result<bool> {
        if tool[0] != b'{' {
            return Err(not_allowed("tools"));
        }
        let kind = word(tool, "type")?;
        let is_custom_of_chat = self.path == Path::Chat && kind.as_deref() == Some("custom");
        let within: &[_] = if is_custom_of_chat { &["function", "custom"] } else { &["function"] };
        let name = tool_name(tool, within)?;
        let may_group = self.path == Path::Responses && !self.is_in_namespace;
        let known = match kind.as_deref() {
            Some("custom") if is_custom_of_chat => name.is_some().then_some(CUSTOM_OF_CHAT),
            Some("function" | "custom") => name.is_some().then_some(FUNCTION),
            None if self.path == Path::Messages => name.is_some().then_some(FUNCTION),
            Some("namespace") if may_group => Some(NAMESPACE),
            Some("tool_search") if may_group => {
                let is_client_s = word(tool, "execution")?.is_some_and(|by| by == "client");
                is_client_s.then_some(TOOL_SEARCH)
            }
            _ => None,
        };
        let is_namespace = kind.as_deref() == Some("namespace");
        let is_chosen = self.chosen.is_some() && self.chosen.as_deref() == name.or(kind).as_deref();
        let Some(known) = known else {
            self.is_left_out |= is_chosen;
            return Ok(false);
        };
        let tools = self.tools;
        let was_in_namespace = mem::replace(&mut self.is_in_namespace, is_namespace);
        self.object("tools", known, tool)?;
        self.is_in_namespace = was_in_namespace;
        if is_namespace {
            return Ok(self.tools > tools);
        }
        self.tools += 1;
        self.is_kept |= is_chosen;
        Ok(true)
    }

    /// Which tool must be used, or whether one must. It is left out if it means one that was.
    fn choice(&mut self, choice: &[u8]) -> Result<bool> {
        let is_there = self.is_kept || !self.is_left_out;
        if choice[0] != b'{' {
            return self.plain("tool_choice", choice).map(|()| is_there);
        }
        let is_known = match word(choice, "type")?.as_deref() {
            Some("function" | "custom" | "tool") => self.chosen.is_some(),
            Some("auto" | "any" | "none" | "required") => true,
            _ => false,
        };
        if !is_known || !is_there {
            return Ok(false);
        }
        self.object("tool_choice", CHOICE, choice).map(|()| true)
    }
}

/// Makes `data:<kind>;base64,<content>` of the address that was written last, from `start` to the
/// quote at the end. What stands between the kind and the content is left out. `false` if it is no
/// such address: then it does not hold what it stands for.
fn put_address_right(out: &mut Vec<u8>, start: usize) -> bool {
    const MARK: &[u8] = b";base64,";
    let Some(rest) = out[start..].strip_prefix(b"data:") else { return false };
    // As much of it as can be the start of one: a character takes six bytes at most.
    let head = &rest[..rest.len().min(LONGEST_KIND + 1 + LONGEST_PARAMETERS * 6 + MARK.len())];
    let Some(end) = head.windows(MARK.len()).position(|bytes| bytes == MARK) else { return false };
    let kind = head[..end].split(|byte| *byte == b';').next().unwrap_or_default();
    let parameters = head[kind.len()..end].strip_prefix(b";").unwrap_or_default();
    if !is_media_type(kind) || json::characters(parameters) > LONGEST_PARAMETERS {
        return false;
    }
    let after_kind = start + b"data:".len() + kind.len();
    out.drain(after_kind..after_kind + (end - kind.len()));
    put_base64_right(out, after_kind + MARK.len())
}

/// Takes the ends of lines out of the base64 that was written last, from `start` to the quote at
/// the end. `false` if it is none.
fn put_base64_right(out: &mut Vec<u8>, start: usize) -> bool {
    if out[start..].contains(&b'\\') {
        let (mut from, mut to) = (start, start);
        while from < out.len() {
            if out[from..].starts_with(br"\n") || out[from..].starts_with(br"\r") {
                from += 2;
            } else {
                out[to] = out[from];
                (from, to) = (from + 1, to + 1);
            }
        }
        out.truncate(to);
    }
    is_base64(&out[start..out.len() - 1])
}

/// Whether it is one word or two with a `/` between them, which can be no path and no option.
fn is_media_type(text: &[u8]) -> bool {
    let is_word = |word: &[u8]| {
        word.first().is_some_and(u8::is_ascii_alphanumeric)
            && word.iter().all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(byte))
            && !word.windows(2).any(|pair| pair == b"..")
    };
    let mut words = text.split(|byte| *byte == b'/');
    text.len() <= LONGEST_KIND && words.by_ref().take(2).all(is_word) && words.next().is_none()
}

/// Whether it is base64 and nothing else, in the one alphabet or the other, with or without the `=`
/// at its end.
fn is_base64(text: &[u8]) -> bool {
    let text = text.strip_suffix(b"=").unwrap_or(text);
    let text = text.strip_suffix(b"=").unwrap_or(text);
    let is_of = |others: [u8; 2]| {
        text.iter().all(|byte| byte.is_ascii_alphanumeric() || others.contains(byte))
    };
    !text.is_empty() && text.len() % 4 != 1 && (is_of(*b"+/") || is_of(*b"-_"))
}
