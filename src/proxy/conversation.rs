//! Which conversation a request belongs to, told from how it begins: that stays the same while the
//! conversation grows. The body is read where it lies. Only a text with escapes in it is copied,
//! one at a time.

use std::borrow::Cow;
use std::fmt;
use std::iter;

use mesh_net::PeerId;
use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use super::model_name::wide_key;

/// How much of a `prompt` counts, in characters. In a shorter one nothing tells the beginning from
/// what is added later.
const PROMPT_START: usize = 1024;

/// Says which conversation a request belongs to. Its `Debug` prints `…`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    /// `path`: one of `wire::GENERATION_PATHS`. `model`: the name of the model that is to answer.
    /// `None` if anything in the body is not as expected: the request is then served like any
    /// other, and not remembered.
    pub fn of(path: &str, body: &[u8], model: &str) -> Option<Self> {
        let body: Body = object(str::from_utf8(body).ok()?.trim_ascii_start())?;
        let mut beginning = Beginning(Sha256::new());
        beginning.add(Piece::Model, &wide_key(model));
        match path {
            "/v1/chat/completions" => beginning.add_messages(body.messages?)?,
            "/v1/messages" => {
                if let Some(system) = body.system {
                    beginning.add_content(system)?;
                }
                beginning.add_messages(body.messages?)?;
            }
            "/v1/responses" => {
                if let Some(instructions) = body.instructions {
                    beginning.add_content(instructions)?;
                }
                beginning.add_input(body.input?)?;
            }
            "/v1/completions" => {
                let prompt = text(body.prompt?.get())?;
                let mut ends =
                    prompt.char_indices().map(|(at, _)| at).chain(iter::once(prompt.len()));
                let end = ends.nth(PROMPT_START)?;
                beginning.add(Piece::Text, &prompt[..end]);
            }
            _ => return None,
        }
        Some(Self(beginning.0.finalize().into()))
    }

    /// The place of a member among equals; the highest comes first.
    pub fn rank(&self, peer: &PeerId) -> [u8; 32] {
        Sha256::new().chain_update(self.0).chain_update(peer.to_bytes()).finalize().into()
    }
}

#[cfg(test)]
impl Fingerprint {
    /// For a test that looks for them where they must not be.
    pub fn bytes(&self) -> [u8; 32] {
        self.0
    }
}

/// It is made of what somebody wrote, so it is not for a log.
impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("…")
    }
}

/// What a piece of the beginning is.
#[derive(Clone, Copy)]
enum Piece {
    Model,
    /// A message begins with it.
    Role,
    /// So does something that is no message, among the messages.
    Item,
    Text,
    /// Something else than a text begins: a picture, say. Its fields follow.
    Other,
    Field,
    Value,
}

/// The beginning of a conversation, hashed piece by piece.
struct Beginning(Sha256);

impl Beginning {
    /// What it is and its length go in front, so that no two beginnings run together.
    fn add(&mut self, piece: Piece, content: &str) {
        self.0.update([piece as u8]);
        self.0.update((content.len() as u64).to_le_bytes());
        self.0.update(content);
    }

    /// Up to and including the first message of the user's; `None` if there is none.
    fn add_messages(&mut self, messages: &RawValue) -> Option<()> {
        self.add_until_user(messages, |_, _| None)
    }

    fn add_input(&mut self, input: &RawValue) -> Option<()> {
        if let Some(text) = text(input.get()) {
            // As the item that it is when the program sends it again.
            self.add(Piece::Role, "user");
            self.add(Piece::Text, &text);
            return Some(());
        }
        self.add_until_user(input, |beginning, item| {
            beginning.add(Piece::Item, "");
            beginning.add_other(item)
        })
    }

    /// `add_nameless` adds an item that has no role.
    fn add_until_user(
        &mut self,
        items: &RawValue,
        add_nameless: impl Fn(&mut Self, &str) -> Option<()>,
    ) -> Option<()> {
        let mut is_user = false;
        // The end of the list is of no interest: it stops at the user's message.
        let _ = each_item(items.get(), |item| {
            let message: Message = object(item)?;
            let Some(Text(role)) = message.role else { return add_nameless(self, item) };
            self.add(Piece::Role, &role);
            match message.content {
                Some(content) => self.add_content(content)?,
                // The assistant's has none, or `null`, if it only calls tools.
                None if role != "user" => {}
                None => return None,
            }
            is_user = role == "user";
            (!is_user).then_some(())
        });
        is_user.then_some(())
    }

    /// A text, or a list of parts.
    fn add_content(&mut self, content: &RawValue) -> Option<()> {
        if let Some(text) = text(content.get()) {
            self.add(Piece::Text, &text);
            return Some(());
        }
        each_item(content.get(), |item| {
            let part: Part = object(item)?;
            match part.kind.as_ref().map(|Text(kind)| &**kind) {
                Some("text" | "input_text" | "output_text") => {
                    self.add(Piece::Text, &text(part.text?.get())?);
                    Some(())
                }
                _ => self.add_other(item),
            }
        })
    }

    /// Any other object, by its JSON. Some clients move the mark `cache_control` from message to
    /// message, so it does not count.
    fn add_other(&mut self, item: &str) -> Option<()> {
        self.add(Piece::Other, "");
        each_field(item, |name, value| {
            if name != "cache_control" {
                self.add(Piece::Field, name);
                self.add(Piece::Value, value);
            }
        })
    }
}

/// The fields of a request that can say how its conversation begins.
#[derive(serde::Deserialize)]
struct Body<'a> {
    #[serde(borrow)]
    messages: Option<&'a RawValue>,
    #[serde(borrow)]
    system: Option<&'a RawValue>,
    #[serde(borrow)]
    instructions: Option<&'a RawValue>,
    #[serde(borrow)]
    input: Option<&'a RawValue>,
    #[serde(borrow)]
    prompt: Option<&'a RawValue>,
}

#[derive(serde::Deserialize)]
struct Message<'a> {
    #[serde(borrow)]
    role: Option<Text<'a>>,
    #[serde(borrow)]
    content: Option<&'a RawValue>,
}

/// A part of a message's content.
#[derive(serde::Deserialize)]
struct Part<'a> {
    #[serde(borrow, rename = "type")]
    kind: Option<Text<'a>>,
    #[serde(borrow)]
    text: Option<&'a RawValue>,
}

/// A text without its escapes: a part of the body if it has none.
#[derive(serde::Deserialize)]
struct Text<'a>(#[serde(borrow)] Cow<'a, str>);

/// The text that `json` is, if it is one.
fn text(json: &str) -> Option<Cow<'_, str>> {
    serde_json::from_str(json).ok().map(|Text(text)| text)
}

/// The object that `json` is, if it is one: serde takes a list for one too. Anything else is not
/// even tried, for the error could hold a copy of it.
fn object<'a, T: Deserialize<'a>>(json: &'a str) -> Option<T> {
    json.starts_with('{').then(|| serde_json::from_str(json).ok()).flatten()
}

/// Gives `take` the items of a list until it returns `None`. `Some` if it took all of them.
fn each_item<'a>(json: &'a str, take: impl FnMut(&'a str) -> Option<()>) -> Option<()> {
    struct Items<F>(F);

    impl<'de, F: FnMut(&'de str) -> Option<()>> Visitor<'de> for Items<F> {
        type Value = ();

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a list")
        }

        fn visit_seq<A: SeqAccess<'de>>(mut self, mut items: A) -> Result<(), A::Error> {
            while let Some(item) = items.next_element::<&RawValue>()? {
                (self.0)(item.get()).ok_or_else(|| A::Error::custom("not taken"))?;
            }
            Ok(())
        }
    }

    if !json.starts_with('[') {
        return None;
    }
    serde_json::Deserializer::from_str(json).deserialize_seq(Items(take)).ok()
}

/// Gives `take` the name and the JSON of each field of an object.
fn each_field(json: &str, take: impl FnMut(&str, &str)) -> Option<()> {
    struct Fields<F>(F);

    impl<'de, F: FnMut(&str, &str)> Visitor<'de> for Fields<F> {
        type Value = ();

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an object")
        }

        fn visit_map<A: MapAccess<'de>>(mut self, mut fields: A) -> Result<(), A::Error> {
            while let Some((Text(name), value)) = fields.next_entry::<_, &RawValue>()? {
                (self.0)(&name, value.get());
            }
            Ok(())
        }
    }

    serde_json::Deserializer::from_str(json).deserialize_map(Fields(take)).ok()
}

#[cfg(test)]
mod tests {
    use mesh_net::wire::GENERATION_PATHS;
    use serde_json::{Value, json};

    use super::*;
    use crate::proxy::tests::memory::peak_of;

    const CHAT: &str = "/v1/chat/completions";
    const COMPLETIONS: &str = "/v1/completions";
    const RESPONSES: &str = "/v1/responses";
    const MESSAGES: &str = "/v1/messages";
    const MIB: usize = 1024 * 1024;

    fn raw(path: &str, body: &str) -> Option<Fingerprint> {
        Fingerprint::of(path, body.as_bytes(), "Qwen 2B")
    }

    #[track_caller]
    fn print(path: &str, body: &Value) -> Fingerprint {
        raw(path, &body.to_string()).unwrap_or_else(|| panic!("{path} {body}"))
    }

    /// A chat whose first user message has this content.
    fn chat(content: Value) -> Fingerprint {
        print(CHAT, &json!({"messages": [{"role": "user", "content": content}]}))
    }

    #[track_caller]
    fn all_equal(fingerprints: &[Fingerprint]) {
        for (at, fingerprint) in fingerprints.iter().enumerate() {
            assert!(*fingerprint == fingerprints[0], "number {at} is another");
        }
    }

    #[track_caller]
    fn all_different(fingerprints: &[Fingerprint]) {
        for (at, one) in fingerprints.iter().enumerate() {
            for (other_at, other) in fingerprints.iter().enumerate().skip(at + 1) {
                assert!(one != other, "{at} and {other_at} are the same");
            }
        }
    }

    #[test]
    fn a_conversation_keeps_its_fingerprint_as_it_grows() {
        for path in GENERATION_PATHS {
            let mut said = vec![json!({"role": "user", "content": "Hello"})];
            let mut prompt = "é".repeat(1024);
            let turns: Vec<_> = (0..10)
                .map(|turn| {
                    let body = match path {
                        CHAT => {
                            let system = json!({"role": "system", "content": "Be brief"});
                            let messages = [&[system], &said[..]].concat();
                            json!({"messages": messages})
                        }
                        MESSAGES => json!({"system": "Be brief", "messages": said}),
                        RESPONSES => json!({"instructions": "Be brief", "input": said}),
                        COMPLETIONS => json!({"prompt": prompt}),
                        _ => panic!("a path without a test: {path}"),
                    };
                    said.push(json!({"role": "assistant", "content": format!("Answer {turn}")}));
                    said.push(json!({"role": "user", "content": format!("Question {turn}")}));
                    prompt += "è and so on";
                    print(path, &body)
                })
                .collect();
            all_equal(&turns);
        }
    }

    #[test]
    fn the_shape_of_a_message_does_not_matter() {
        let mark = json!({"type": "ephemeral"});
        all_equal(&[
            chat(json!("Hello")),
            chat(json!([{"type": "text", "text": "Hello"}])),
            chat(json!([{"type": "text", "text": "Hello", "cache_control": mark}])),
            print(
                CHAT,
                &json!({"messages": [{"role": "user", "content": "Hello", "cache_control": mark}]}),
            ),
        ]);

        // A picture, with the mark at its start, at its end and without.
        let picture = |before: &str, after: &str| {
            let part = format!(r#"{{{before}"type":"image","source":{{"data":"AAAA"}}{after}}}"#);
            let body = format!(r#"{{"messages":[{{"role":"user","content":[{part}]}}]}}"#);
            raw(MESSAGES, &body).unwrap()
        };
        all_equal(&[
            picture("", ""),
            picture("", r#","cache_control":{"type":"ephemeral"}"#),
            picture(r#""cache_control":null,"#, ""),
        ]);

        let with_system = |system: Value| {
            print(
                MESSAGES,
                &json!({"system": system, "messages": [{"role": "user", "content": "Hello"}]}),
            )
        };
        all_equal(&[
            with_system(json!("Be brief")),
            with_system(json!([{"type": "text", "text": "Be brief"}])),
            with_system(json!([{"type": "text", "text": "Be brief", "cache_control": mark}])),
        ]);

        // What a program sends as a text at first is an item of a list later on.
        let input = |input: Value| print(RESPONSES, &json!({"input": input}));
        all_equal(&[
            input(json!("Hello")),
            input(json!([{"role": "user", "content": "Hello"}])),
            input(json!([{"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": "Hello"}]}])),
        ]);

        // Another order, space, and characters written as escapes, in names of fields as well.
        let written = [
            r#"{"messages":[{"role":"user","content":"é/\n"}]}"#,
            r#"{"messages":[{"content":"é/\n","role":"user"}]}"#,
            r#"{"messages":[{"role":"user","content":"\u00e9\/\u000a"}]}"#,
            r#"{"messages":[{"r\u006fle":"us\u0065r",
                "content":[{"t\u0079pe":"t\u0065xt","text":"\u00E9/\n"}]}]}"#,
            " { \"messages\" : [ { \"role\" : \"user\" ,\r\n\t\"content\" : \"é/\\n\" } ] } \n",
        ];
        all_equal(&written.map(|body| raw(CHAT, body).unwrap()));
    }

    #[test]
    fn what_tells_conversations_apart() {
        let two = |system: &str, user: &str| {
            json!({"messages": [
                {"role": "system", "content": system}, {"role": "user", "content": user}]})
        };
        let picture =
            |url: &str| chat(json!([{"type": "image_url", "image_url": {"url": url}}]));
        let body = two("Be brief", "Hello");
        let text = body.to_string();
        all_different(&[
            print(CHAT, &body),
            print(CHAT, &two("Be brief", "Hullo")),
            print(CHAT, &two("Be long", "Hello")),
            // The same characters, cut elsewhere.
            print(CHAT, &two("Be briefHe", "llo")),
            print(CHAT, &two("", "Be briefHello")),
            Fingerprint::of(CHAT, text.as_bytes(), "Qwen 4B").unwrap(),
            chat(json!("Hello")),
            chat(json!("")),
            chat(json!([])),
            chat(json!([{"type": "text", "text": "Hel"}, {"type": "text", "text": "lo"}])),
            picture("data:AAAA"),
            picture("data:AAAB"),
            chat(json!([{"type": "input_audio", "image_url": {"url": "data:AAAA"}}])),
        ]);
        // Whatever is written into a text, it does not pass for two.
        for code in 0..32_u8 {
            let one = format!("Hel{}lo", code as char);
            let two = json!([{"type": "text", "text": "Hel"}, {"type": "text", "text": "lo"}]);
            all_different(&[chat(json!(one)), chat(two)]);
        }
        // Another role before the user's.
        let developer = text.replace("system", "developer");
        all_different(&[print(CHAT, &body), raw(CHAT, &developer).unwrap()]);

        let messages = json!([{"role": "user", "content": "Hello"}]);
        all_different(&[
            print(MESSAGES, &json!({"messages": messages})),
            print(MESSAGES, &json!({"system": "Be brief", "messages": messages})),
            print(MESSAGES, &json!({"system": "Be long", "messages": messages})),
        ]);
        all_different(&[
            print(RESPONSES, &json!({"input": "Hello"})),
            print(RESPONSES, &json!({"input": "Hullo"})),
            print(RESPONSES, &json!({"instructions": "Be brief", "input": "Hello"})),
            print(RESPONSES, &json!({"instructions": "Be long", "input": "Hello"})),
        ]);
        let prompt = |last: &str| print(COMPLETIONS, &json!({"prompt": "é".repeat(1023) + last}));
        all_different(&[prompt("a"), prompt("b")]);

        // Only the model's name, at the wide level so another spelling keeps the conversation.
        let mut more = body.clone();
        more["tools"] = json!([{"type": "function", "function": {"name": "look"}}]);
        more["temperature"] = json!(0.5);
        more["stream"] = json!(true);
        more["model"] = json!("another");
        all_equal(&[
            print(CHAT, &body),
            print(CHAT, &more),
            Fingerprint::of(CHAT, text.as_bytes(), " qwen 2B ").unwrap(),
            Fingerprint::of(CHAT, text.as_bytes(), "Qwen 2b").unwrap(),
            Fingerprint::of(CHAT, text.as_bytes(), "qwen-2b-Q4_K_M").unwrap(),
        ]);
    }

    #[test]
    fn an_item_without_a_role_counts_by_its_json() {
        let input = |first: Value| {
            print(RESPONSES, &json!({"input": [first, {"role": "user", "content": "Hello"}]}))
        };
        let one = json!({"type": "reasoning", "summary": ["one"]});
        let marked = json!({"type": "reasoning", "summary": ["one"], "zz": 1, "cache_control": 1});
        let same = json!({"type": "reasoning", "summary": ["one"], "zz": 1});
        all_different(&[
            input(one),
            input(json!({"type": "reasoning", "summary": ["two"]})),
            print(RESPONSES, &json!({"input": "Hello"})),
        ]);
        all_equal(&[input(same), input(marked)]);
        // It is not a part of the message before it.
        let system = |content: Value| json!({"role": "system", "content": content});
        let user = json!({"role": "user", "content": "Hello"});
        let item = json!({"type": "reasoning"});
        all_different(&[
            print(RESPONSES, &json!({"input": [system(json!([])), item, user]})),
            print(RESPONSES, &json!({"input": [system(json!([item])), user]})),
        ]);
        // It is no message of the user's, so by itself it begins nothing.
        assert_eq!(raw(RESPONSES, r#"{"input":[{"type":"reasoning","summary":[]}]}"#), None);
    }

    /// A message of the assistant's that only calls tools has none.
    #[test]
    fn a_message_without_content_counts_by_its_role() {
        let user = r#"{"role":"user","content":"Hello"}"#;
        for (path, list) in [(CHAT, "messages"), (MESSAGES, "messages"), (RESPONSES, "input")] {
            let after = |before: &str| {
                let body = format!(r#"{{"{list}":[{before}{user}]}}"#);
                raw(path, &body).unwrap_or_else(|| panic!("{path} {body}"))
            };
            all_equal(&[
                after(r#"{"role":"assistant","content":null},"#),
                after(r#"{"role":"assistant"},"#),
                after(r#"{"role":"assistant","content":null,"tool_calls":[{"id":"a"}]},"#),
            ]);
            all_different(&[
                after(""),
                after(r#"{"role":"assistant","content":null},"#),
                after(r#"{"role":"tool","content":null},"#),
                after(r#"{"role":"assistant","content":"null"},"#),
            ]);
            // After the user's it is not looked at. The user's own is the one that has to say
            // something, and a later one does not stand in for it.
            let later = format!(r#"{{"{list}":[{user},{{"role":"assistant","content":null}}]}}"#);
            all_equal(&[after(""), raw(path, &later).unwrap()]);
            for empty in [r#"{"role":"user","content":null}"#, r#"{"role":"user"}"#] {
                let body = format!(r#"{{"{list}":[{empty},{user}]}}"#);
                assert!(raw(path, &body).is_none(), "{path} {body}");
            }
        }
    }

    #[test]
    fn what_has_no_fingerprint() {
        let none = |path: &str, body: &str| {
            assert!(raw(path, body).is_none(), "{path} {}", &body[..body.len().min(200)]);
        };
        for path in [CHAT, MESSAGES] {
            for messages in [
                r#""Hello""#,
                "1",
                "null",
                "{}",
                "[]",
                r#"[{"role":"assistant","content":"Hello"}]"#,
                r#"["Hello"]"#,
                r#"[["user","Hello"]]"#,
                "[null]",
                r#"[{"content":"Hello"}]"#,
                r#"[{"role":1,"content":"Hello"}]"#,
                r#"[{"role":["user"],"content":"Hello"}]"#,
                r#"[{"role":"user"}]"#,
                r#"[{"role":"user","content":1}]"#,
                r#"[{"role":"user","content":null}]"#,
                r#"[{"role":"user","content":{"type":"text","text":"Hello"}}]"#,
                r#"[{"role":"user","content":["Hello"]}]"#,
                r#"[{"role":"user","content":[["text","Hello"]]}]"#,
                r#"[{"role":"user","content":[{"type":"text"}]}]"#,
                r#"[{"role":"user","content":[{"type":"text","text":1}]}]"#,
                r#"[{"role":"user","content":[{"type":1,"text":"Hello"}]}]"#,
                // Half of a character, and a field that is there twice.
                r#"[{"role":"user","content":"\ud83d"}]"#,
                r#"[{"role":"user","role":"user","content":"Hello"}]"#,
                // Something unexpected before the user's.
                r#"[1,{"role":"user","content":"Hello"}]"#,
                r#"[{"role":"system","content":1},{"role":"user","content":"Hello"}]"#,
            ] {
                none(path, &format!(r#"{{"messages":{messages}}}"#));
            }
        }
        let messages = r#""messages":[{"role":"user","content":"Hello"}]"#;
        none(CHAT, &format!("{{{messages},{messages}}}"));
        none(MESSAGES, &format!(r#"{{"system":1,{messages}}}"#));
        none(RESPONSES, r#"{"instructions":1,"input":"Hello"}"#);
        for input in ["1", "null", "{}", "[]", "[1]", r#"["Hello"]"#, r#"[{"role":"user"}]"#] {
            none(RESPONSES, &format!(r#"{{"input":{input}}}"#));
        }

        let prompt = |prompt: Value| none(COMPLETIONS, &json!({"prompt": prompt}).to_string());
        prompt(json!("é".repeat(1023)));
        prompt(json!(["a".repeat(2000)]));
        prompt(json!(vec![1; 2000]));
        prompt(json!(1));

        for path in GENERATION_PATHS {
            for body in ["", " ", "{}", "[]", "1", "null", r#""Hello""#, "{", "\u{feff}{}"] {
                none(path, body);
            }
        }
        // A list of the values is no object, though serde takes it for one.
        none(CHAT, r#"[[{"role":"user","content":"Hello"}],null,null,null,null]"#);

        let whole = format!("{{{messages}}}");
        for path in ["", "/", "/v1/chat", "/v1/embeddings", "/v1/chat/completions/"] {
            none(path, &whole);
        }
    }

    #[test]
    fn any_bytes_may_come() {
        let body = r#"{"messages":[{"role":"user","content":[{"type":"text","text":"é\u00e9"},
            {"type":"image","source":{"data":[1.5,true,null]}}]}],"stream":true}"#;
        assert!(raw(CHAT, body).is_some());
        let bytes = body.as_bytes();
        for end in 0..bytes.len() {
            assert_eq!(Fingerprint::of(CHAT, &bytes[..end], "m"), None, "cut at {end}");
        }
        for at in 0..bytes.len() {
            for byte in [0, b'"', b'\\', b'{', b']', 0xff] {
                let mut broken = bytes.to_vec();
                broken[at] = byte;
                let fingerprint = Fingerprint::of(CHAT, &broken, "m");
                assert!(byte != 0xff || fingerprint.is_none(), "0xff at {at}");
            }
        }

        // Lists in lists, wherever something is looked at.
        let deep = "[".repeat(200_000) + &"]".repeat(200_000);
        for body in [
            deep.clone(),
            format!(r#"{{"messages":{deep}}}"#),
            format!(r#"{{"messages":[{{"role":{deep},"content":"Hello"}}]}}"#),
            format!(r#"{{"messages":[{{"role":"user","content":{deep}}}]}}"#),
            format!(r#"{{"messages":[{{"role":"user","content":[{{"type":{deep}}}]}}]}}"#),
        ] {
            assert_eq!(raw(CHAT, &body), None);
        }
        // In what is not looked into they do no harm either.
        raw(CHAT, &format!(r#"{{"messages":[{{"role":"user","content":[{{"a":{deep}}}]}}]}}"#));
    }

    #[test]
    fn the_order_among_equals_is_fixed_and_spreads() {
        let peers = [1, 2, 3].map(|number| PeerId::from_bytes(&[0, 1, number]).unwrap());
        let fingerprint = Fingerprint(std::array::from_fn(|at| at as u8));
        let rank = fingerprint.rank(&peers[2]).map(|byte| format!("{byte:02x}")).concat();
        // From Python: hashlib.sha256(bytes(range(32)) + bytes([0, 1, 3])).hexdigest()
        assert_eq!(rank, "ee76f8aa917a7a312ef86f5cec66f89a78e07ba17b29d9883b249a1a0474e288");

        let mut first = [0; 3];
        for number in 0..1000 {
            let conversation = chat(json!(format!("Conversation {number}")));
            let best = (0..3).max_by_key(|at| conversation.rank(&peers[*at])).unwrap();
            first[best] += 1;
        }
        assert!(first.iter().all(|count| *count > 200), "{first:?}");
    }

    #[test]
    fn nothing_is_shown() {
        assert_eq!(format!("{:?}", chat(json!("Hello"))), "…");
    }

    #[test]
    fn a_large_body_is_not_copied() {
        let peak = |path: &str, body: &str| {
            let (fingerprint, peak) = peak_of(|| raw(path, body));
            assert!(fingerprint.is_some());
            peak
        };
        let chat = |first: &str, later: &str| {
            let user = |text| format!(r#"{{"role":"user","content":"{text}"}}"#);
            format!(r#"{{"messages":[{},{}]}}"#, user(first), user(later))
        };
        let large = "a".repeat(16 * MIB);
        for (path, body) in [
            (CHAT, chat(&large, "")),
            (CHAT, chat("Hello", &large)),
            (COMPLETIONS, format!(r#"{{"prompt":"{large}"}}"#)),
        ] {
            let peak = peak(path, &body);
            assert!(peak < 64 * 1024, "{peak}");
        }

        // With an escape the text has to be put together, in a buffer that grows.
        let length = 4 * MIB;
        for text in [
            "a".repeat(length - 2) + r"\n",
            r"\n".to_string() + &"a".repeat(length - 2),
            r"\n".repeat(length / 2),
            "aaaaaa\\n".repeat(length / 8),
        ] {
            let escaped = peak(CHAT, &chat(&text, ""));
            assert!(escaped <= 3 * length + 64 * 1024, "{escaped}");
        }
        // One text at a time: two take no more than one.
        let part = format!(r#"{{"type":"text","text":"{}\n"}}"#, "a".repeat(length - 2));
        let two = format!(r#"{{"messages":[{{"role":"user","content":[{part},{part}]}}]}}"#);
        let two = peak(CHAT, &two);
        assert!(two <= 3 * length + 64 * 1024, "{two}");
    }

    #[test]
    fn a_text_in_the_place_of_a_list_is_not_copied() {
        let large = "a".repeat(4 * MIB);
        for body in [
            format!(r#"{{"messages":"{large}"}}"#),
            format!(r#"{{"messages":["{large}"]}}"#),
            format!(r#""{large}""#),
        ] {
            let (fingerprint, peak) = peak_of(|| raw(CHAT, &body));
            assert_eq!(fingerprint, None);
            assert!(peak < 64 * 1024, "{peak}");
        }
    }
}
