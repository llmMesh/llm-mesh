//! Each rule with a request that passes and one that does not.

use std::time::Instant;

use mesh_net::wire::GENERATION_PATHS;
use serde_json::{Value, json};

use super::*;
use crate::proxy::tests::memory::peak_of;

const CHAT: &str = "/v1/chat/completions";
const COMPLETIONS: &str = "/v1/completions";
const RESPONSES: &str = "/v1/responses";
const MESSAGES: &str = "/v1/messages";
const COUNT_TOKENS: &str = "/v1/messages/count_tokens";
const EMBEDDINGS: &str = "/v1/embeddings";
/// What the engine calls the model in these tests.
const MODEL: &str = "qwen3:8b";
const MIB: usize = 1024 * 1024;
const PNG: &str = "data:image/png;base64,iVBORw0KGgo=";

/// What comes out, as text.
#[track_caller]
fn text_of(path: &str, body: &str) -> String {
    let start: String = body.chars().take(300).collect();
    let made = remade(path, body.as_bytes(), MODEL);
    String::from_utf8(made.unwrap_or_else(|bad| panic!("{bad:?}: {path} {start}"))).unwrap()
}

/// The same as a value, without what is in every body.
#[track_caller]
fn made(path: &str, body: &Value) -> Value {
    let mut made: Value = serde_json::from_str(&text_of(path, &body.to_string())).unwrap();
    let fields = made.as_object_mut().unwrap();
    assert_eq!(fields.remove("model"), Some(json!(MODEL)));
    if path == RESPONSES {
        assert_eq!(fields.remove("store"), Some(json!(false)));
    }
    made
}

#[track_caller]
fn stays(path: &str, body: Value) {
    assert_eq!(made(path, &body), body, "{path}");
}

#[track_caller]
fn becomes(path: &str, body: Value, expected: Value) {
    assert_eq!(made(path, &body), expected, "{path} {body}");
}

#[track_caller]
fn refused_text(path: &str, body: &str, name: &str) {
    let start: String = body.chars().take(300).collect();
    let refused = Err(BadBody::NotAllowed(name.into()));
    assert_eq!(remade(path, body.as_bytes(), MODEL), refused, "{path} {start}");
}

#[track_caller]
fn refused(path: &str, body: Value, name: &str) {
    refused_text(path, &body.to_string(), name);
}

/// A chat whose only message has this content.
fn chat(content: Value) -> Value {
    json!({"messages": [{"role": "user", "content": content}]})
}

fn input(item: Value) -> Value {
    json!({"input": [item]})
}

/// A body with a value that may be anything, as it is written.
fn with_input(json: &str) -> String {
    format!(r#"{{"messages":[{{"content":[{{"type":"tool_use","input":{json}}}]}}]}}"#)
}

/// Every path with a body in which `part` is in the content of something.
fn with_part(part: &Value) -> [(&'static str, Value); 6] {
    let result = json!({"type": "tool_result", "tool_use_id": "t", "content": [part]});
    let output = json!({"type": "function_call_output", "call_id": "c", "output": [part]});
    [
        (CHAT, chat(json!([part]))),
        (MESSAGES, chat(json!([part]))),
        (MESSAGES, chat(json!([result]))),
        (MESSAGES, json!({"system": [part]})),
        (RESPONSES, input(json!({"role": "user", "content": [part]}))),
        (RESPONSES, input(output)),
    ]
}

/// A request with every field that all paths know.
fn of_all() -> Value {
    json!({
        "stream": true, "stream_options": {"include_usage": true}, "temperature": 0.7,
        "top_p": 0.9, "top_k": 40, "min_p": 0.05, "typical_p": 1, "seed": 7,
        "stop": ["\n\n", "END"], "frequency_penalty": 0.1, "presence_penalty": -0.1,
        "repeat_penalty": 1.1, "repetition_penalty": 1.05, "logit_bias": {"15043": -100},
        "max_tokens": 512
    })
}

/// The same with the fields of one path.
fn and(fields: Value) -> Value {
    let mut body = of_all();
    body.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
    body
}

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {"city": {"$ref": "#/$defs/city"}, "days": {"type": "integer"}},
        "required": ["city"],
        "$defs": {"city": {"type": "string", "metadata": {"source": "/a/b", "url": "http://x"}}}
    })
}

/// A whole request of each path, of which nothing is left out.
fn whole_requests() -> [(&'static str, Value); 4] {
    let function = json!({
        "name": "weather", "description": "The weather", "parameters": schema(), "strict": true
    });
    let chat = and(json!({
        "messages": [
            {"role": "system", "content": "Be brief", "name": "house"},
            {"role": "user", "content": [
                {"type": "text", "text": "What is this?"},
                {"type": "image_url", "image_url": {"url": PNG, "detail": "low"}},
                {"type": "image_url", "image_url": PNG},
                {"type": "input_audio", "input_audio": {"data": "UklGRg==", "format": "wav"}}
            ]},
            {"role": "assistant", "content": null, "reasoning_content": "Hm", "reasoning": "Hm",
             "refusal": null, "tool_calls": [{"id": "c1", "type": "function", "function":
                {"name": "weather", "arguments": "{\"city\":\"Brest\"}"}}]},
            {"role": "tool", "tool_call_id": "c1", "content": "Rain"}
        ],
        "max_completion_tokens": 100,
        "response_format": {"type": "json_schema", "json_schema":
            {"name": "w", "description": "d", "schema": schema(), "strict": true}},
        "tools": [{"type": "function", "function": function}],
        "tool_choice": {"type": "function", "function": {"name": "weather"}},
        "parallel_tool_calls": false, "reasoning_effort": "low",
        "reasoning": {"effort": "low", "summary": "auto", "max_tokens": 100, "enabled": true},
        "verbosity": "low", "logprobs": true, "top_logprobs": 3, "store": false,
        "chat_template_kwargs": {"enable_thinking": false, "reasoning_effort": "low"}
    }));
    let completion = and(json!({
        "prompt": "Once", "suffix": "the end", "logprobs": 2, "echo": false
    }));
    let response = and(json!({
        "input": [{"type": "message", "role": "user", "content": "Hello"}],
        "instructions": "Be brief", "max_output_tokens": 100,
        "text": {"format": {"type": "json_schema", "name": "w", "schema": schema()},
                 "verbosity": "low"},
        "tools": [{"type": "function", "name": "weather", "parameters": schema()}],
        "tool_choice": "auto", "parallel_tool_calls": true, "reasoning": {"effort": "low"},
        "include": ["reasoning.encrypted_content"], "truncation": "auto", "top_logprobs": 1
    }));
    let message = and(json!({
        "system": "Be brief",
        "messages": [{"role": "user", "content": [
            {"type": "text", "text": "What is this?"},
            {"type": "image", "source":
                {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}},
            {"type": "document", "source":
                {"type": "base64", "media_type": "application/pdf", "data": "JVBERi0x"}},
            {"type": "document", "source":
                {"type": "text", "media_type": "text/plain", "data": "/etc/passwd is a file"}}
        ]}],
        "stop_sequences": ["END"],
        "tools": [{"name": "weather", "description": "d", "input_schema": schema()}],
        "tool_choice": {"type": "tool", "name": "weather", "disable_parallel_tool_use": true},
        "thinking": {"type": "enabled", "budget_tokens": 1024, "display": "summarized"},
        "output_config": {"effort": "low", "format": {"type": "json_schema", "schema": schema()}}
    }));
    [(CHAT, chat), (COMPLETIONS, completion), (RESPONSES, response), (MESSAGES, message)]
}

#[test]
fn a_whole_request_of_each_path_comes_out_equal() {
    for (path, body) in whole_requests() {
        stays(path, body);
    }
}

/// Gives `take` the body once for each value in it, with another one in its place.
fn with_each_replaced(body: &Value, other: &Value, take: &mut dyn FnMut(Value)) {
    fn places(value: &Value, at: &str, found: &mut Vec<String>) {
        found.push(at.into());
        match value {
            Value::Object(fields) => {
                for (name, value) in fields {
                    let name = name.replace('~', "~0").replace('/', "~1");
                    places(value, &format!("{at}/{name}"), found);
                }
            }
            Value::Array(items) => {
                for (number, item) in items.iter().enumerate() {
                    places(item, &format!("{at}/{number}"), found);
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    places(body, "", &mut found);
    for place in found {
        let mut body = body.clone();
        *body.pointer_mut(&place).unwrap() = other.clone();
        take(body);
    }
}

/// Whatever stands where something else belongs, nothing breaks, and what comes out is JSON that
/// comes out the same if it is made anew once more.
#[test]
fn what_was_made_anew_stays_as_it_is() {
    let others = [
        json!(null), json!(true), json!(7), json!("a"), json!(""), json!([]), json!({}),
        json!([null]), json!([[]]), json!([{}]), json!([7]), json!({"type": "a"}),
        json!({"type": 7}), json!({"type": "function"}), json!({"type": "text"}),
        json!([{"type": "namespace", "tools": [{"type": "tool_search"}]}]),
        json!([{"type": "tool_addition", "tool": {"type": 7, "definition": {}}}]),
        json!([{"type": "tool_removal", "tool": {"type": 7, "name": 7}}]),
        json!([{"type": "search_result", "content": [{"type": "output_text"}]}]),
        json!([{"type": "multi_agent_call", "action": 7}]), json!({"$id": 7, "id": "a"}),
        json!("data:a;;base64,\n"), json!([{"type": "custom", "custom": 7}]),
    ];
    let (mut kept, mut refused) = (0, 0);
    for ((path, body), other) in whole_requests().iter().flat_map(|request| {
        others.iter().map(move |other| (request, other))
    }) {
        with_each_replaced(body, other, &mut |body| {
            let Ok(made) = remade(path, body.to_string().as_bytes(), MODEL) else {
                refused += 1;
                return;
            };
            kept += 1;
            assert!(serde_json::from_slice::<Value>(&made).unwrap().is_object());
            // Only these are added: the model, `store` and one time `annotations`.
            let added = r#""model":"qwen3:8b","store":false,"annotations":[],"#.len();
            assert!(made.len() <= body.to_string().len() + added, "{path} {body}");
            assert_eq!(remade(path, &made, MODEL), Ok(made), "{path} {body}");
        });
    }
    assert!(kept > 1000 && refused > 1000, "{kept} {refused}");
}

#[test]
fn what_codex_sends_comes_through() {
    let command = json!({"type": "object", "properties": {"command": {"type": "array"}}});
    let shell = json!({
        "type": "function", "name": "shell", "description": "Runs a command", "strict": false,
        "parameters": command
    });
    let patch = json!({
        "type": "custom", "name": "apply_patch", "description": "Edits files",
        "format": {"type": "grammar", "syntax": "lark", "definition": "start: /.+/"}
    });
    let files = json!({
        "type": "namespace", "name": "mcp__files", "description": "Files", "tools": [shell]
    });
    let search = json!({
        "type": "tool_search", "execution": "client", "description": "Finds tools",
        "parameters": {"type": "object"}
    });
    let items = json!([
        {"type": "message", "role": "developer", "content":
            [{"type": "input_text", "text": "<permissions>"}]},
        {"role": "user", "content": [
            {"type": "input_text", "text": "Fix it"},
            {"type": "input_image", "image_url": PNG, "detail": "auto"}
        ]},
        {"type": "reasoning", "id": "rs_1", "summary": [{"type": "summary_text", "text": "Hm"}],
         "content": [{"type": "reasoning_text", "text": "Hm"}], "encrypted_content": "gAAAAA"},
        {"type": "message", "id": "msg_1", "status": "completed", "role": "assistant",
         "content": [{"type": "output_text", "text": "I look", "annotations": []}]},
        {"type": "function_call", "id": "fc_1", "call_id": "c1", "name": "shell",
         "namespace": "mcp__files", "arguments": "{\"command\":[\"ls\"]}", "status": "completed"},
        {"type": "function_call_output", "call_id": "c1", "output": "a.rs"},
        {"type": "custom_tool_call", "call_id": "c2", "name": "apply_patch",
         "input": "*** Begin Patch"},
        {"type": "custom_tool_call_output", "call_id": "c2", "output":
            [{"type": "input_text", "text": "Done"}]},
        {"type": "tool_search_call", "call_id": "c3", "execution": "client",
         "arguments": {"query": "calendar"}},
        {"type": "tool_search_output", "call_id": "c3", "execution": "client",
         "status": "completed", "tools": [files]},
        {"type": "additional_tools", "role": "developer", "tools": [shell]},
        {"type": "multi_agent_call", "call_id": "c4", "action": "spawn_agent",
         "namespace": "multi_agent_v2", "arguments": "{}"},
        {"type": "multi_agent_call_output", "call_id": "c4", "output": "started"},
        {"type": "agent_message", "author": "/root", "recipient": "/root/a", "content": [
            {"type": "input_text", "text": "Message Type: task"},
            {"type": "encrypted_content", "encrypted_content": "Look at x"}
        ]},
        {"type": "compaction_trigger", "prompt": "Be brief", "text": "a"}
    ]);
    let body = json!({
        "model": "gpt-5", "instructions": "You are Codex", "input": items,
        "tools": [shell, patch, files, search, {"type": "web_search", "external_web_access": true},
                  {"type": "image_generation"}, {"type": "mcp", "server_url": "http://x"}],
        "tool_choice": "auto", "parallel_tool_calls": true,
        "reasoning": {"effort": "high", "summary": "auto", "context": "all"}, "store": false,
        "stream": true, "include": ["reasoning.encrypted_content"], "service_tier": "priority",
        "prompt_cache_key": "k", "text": {"verbosity": "low"},
        "client_metadata": {"x-codex-installation-id": "i"}
    });
    becomes(RESPONSES, body, json!({
        "instructions": "You are Codex", "input": items, "tools": [shell, patch, files, search],
        "tool_choice": "auto", "parallel_tool_calls": true,
        "reasoning": {"effort": "high", "summary": "auto"}, "stream": true,
        "include": ["reasoning.encrypted_content"], "text": {"verbosity": "low"}
    }));
}

#[test]
fn what_claude_code_sends_comes_through() {
    let read = json!({
        "name": "Read", "description": "Reads a file", "input_schema": schema(),
        "defer_loading": true
    });
    let marked = |mut block: Value| {
        block["cache_control"] = json!({"type": "ephemeral", "ttl": "1h"});
        block
    };
    let body = |mark: &dyn Fn(Value) -> Value| {
        json!({
            "system": [mark(json!({"type": "text", "text": "You are Claude Code"}))],
            "messages": [
                {"role": "user", "content": [mark(json!({"type": "text", "text": "Look"}))]},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "Hm", "signature": "EqQBCg=="},
                    {"type": "redacted_thinking", "data": "EmwKAh"},
                    {"type": "tool_use", "id": "toolu_1", "name": "Read",
                     "input": {"file_path": "/home/anna/a.png", "limit": 1e3}}
                ]},
                {"role": "user", "content": [mark(json!({
                    "type": "tool_result", "tool_use_id": "toolu_1", "is_error": false, "content": [
                        {"type": "text", "text": "A picture"},
                        {"type": "image", "source": {"type": "base64", "media_type": "image/png",
                                                     "data": "iVBORw0KGgo="}},
                        {"type": "tool_reference", "tool_name": "Read"}
                    ]
                }))]},
                {"role": "system", "content": [mark(json!({
                    "type": "tool_addition", "tool": {"type": "tool_definition", "definition": read}
                })), {"type": "tool_removal", "tool": {"type": "tool_reference", "name": "Read"}}]}
            ],
            "tools": [mark(read.clone())], "max_tokens": 32000, "stream": true,
            "thinking": {"type": "adaptive"}, "output_config": {"effort": "high"}
        })
    };
    let mut sent = body(&marked);
    sent["metadata"] = json!({"user_id": "u"});
    sent["context_management"] = json!({"edits": []});
    let search = json!({"type": "web_search_20250305", "name": "web_search", "max_uses": 8});
    sent["tools"].as_array_mut().unwrap().push(search);
    becomes(MESSAGES, sent, body(&|block| block));
}

#[test]
fn a_path_in_base64_letters_is_no_address() {
    let picture = |address: &str| {
        [
            (CHAT, json!({"type": "image_url", "image_url": {"url": address}}), "url"),
            (CHAT, json!({"type": "image_url", "image_url": address}), "image_url"),
            (RESPONSES, json!({"type": "input_image", "image_url": address}), "image_url"),
        ]
    };
    let body = |path, part: Value| match path {
        CHAT => chat(json!([part])),
        _ => input(json!({"role": "user", "content": [part]})),
    };
    let long = format!("data:{};base64,AAAA", "a".repeat(65));
    for address in [
        "/Users/anna/Pictures/scan", "iVBORw0KGgo=", "C:\\a.png", "file:///etc/passwd",
        "http://192.168.1.1/a.png", "https://example.com/a.png", "", " data:image/png;base64,AAAA",
        "DATA:image/png;base64,AAAA", "data:", "data:,AAAA", "data:image/png,AAAA",
        "data:text/plain,/etc/passwd", "data:;base64,AAAA", "data:image/png;base64,",
        "data:image/png;base64,AA AA", "data:image/png;base64,AAA\0",
        "data:image/png;base64,AAAA\\n", "data:image/png;base64,AAAA\t",
        "data:image/png;base64,\n", "data:image/png\n;base64,AAAA",
        "data:image/png;base64,AAAA,AAAA", "data:image/png;base64;a=b,AAAA",
        "data:image/png;a=;base64,;base64,AAAA", "data:image/../../a;base64,AAAA",
        "data:../a;base64,AAAA", "data:image/png/a;base64,AAAA", "data:-i;base64,AAAA",
        "data:image/png;BASE64,AAAA", "data:image/png;base64,http://a.b/c", &long,
        &format!("data:image/png;{};base64,AAAA", "a".repeat(257)),
        &format!("data:image/png;{};base64,AAAA", "\0".repeat(257)),
    ] {
        for (path, part, name) in picture(address) {
            refused(path, body(path, part), name);
        }
    }
    for address in [
        PNG, "data:image/png;base64,iVBORw0KGgo", "data:image/svg+xml;base64,_-8=",
        "data:image/png;base64,+/8=", "data:audio/x-wav;base64,AAAA",
    ] {
        for (path, part, _) in picture(address) {
            stays(path, body(path, part));
        }
    }
    // What stands between the kind and the content goes, and so do the ends of lines.
    for between in [
        "", "charset=utf-8", "a=b;c=d", "name=../../etc/passwd", "name=\"a, b\\\".png\"\n", "é",
        &"\0".repeat(256),
    ] {
        let given = picture(&format!("data:image/png;{between};base64,\r\nAA\nA\r=\n"));
        let kept = picture("data:image/png;base64,AAA=");
        for ((path, given, _), (_, kept, _)) in given.into_iter().zip(kept) {
            becomes(path, body(path, given), body(path, kept));
        }
    }
    // As PHP writes it.
    let part = r#"{"type":"image_url","image_url":"data:image\/png;base64,\/9j\u002F"}"#;
    let escaped = format!(r#"{{"messages":[{{"content":[{part}]}}]}}"#);
    assert!(text_of(CHAT, &escaped).contains(r#""data:image/png;base64,/9j/""#));
}

#[test]
fn content_in_base64_is_base64_and_nothing_else() {
    let bodies = |data: &str| {
        let source = json!({"type": "base64", "media_type": "image/png", "data": data});
        [
            (MESSAGES, chat(json!([{"type": "image", "source": source}]))),
            (MESSAGES, chat(json!([{"type": "document", "source": source}]))),
            (CHAT, chat(json!([{"type": "input_audio", "input_audio": {"data": data}}]))),
        ]
    };
    for data in [
        "", "=", "==", "A", "AAAAA", "AA AA", "AA\tAA", "\n", "AA\\nAA", "AA\u{85}AA",
        "AAAA===", "AA=A", "a.png", "C:\\a", "~/a",
        "file:///a", "data:image/png;base64,AAAA", "../../etc/passwd", "/home/a-b/scan", "é",
        "AA\0A",
    ] {
        for (path, body) in bodies(data) {
            refused(path, body, "data");
        }
    }
    for data in ["AA", "AAA", "AAAA", "AA==", "AAA=", "+/+/", "-_-_"] {
        for (path, body) in bodies(data) {
            stays(path, body);
        }
    }
    for data in ["AA\nAA", "\r\nAAAA\r\n", "A\nA\rA\n\nA"] {
        for ((path, body), (_, kept)) in bodies(data).into_iter().zip(bodies("AAAA")) {
            becomes(path, body, kept);
        }
    }
}

#[test]
fn a_kind_of_media_is_a_short_plain_word() {
    let bodies = |kind: &Value| {
        let source = json!({"type": "base64", "media_type": kind, "data": "AAAA"});
        let audio = json!({"data": "AAAA", "format": kind});
        [
            (MESSAGES, chat(json!([{"type": "image", "source": source}])), "media_type"),
            (CHAT, chat(json!([{"type": "input_audio", "input_audio": audio}])), "format"),
        ]
    };
    for kind in ["image/png", "wav", "image/svg+xml", "application/vnd.ms-excel"] {
        for (path, body, _) in bodies(&json!(kind)) {
            stays(path, body);
        }
    }
    let long = "a".repeat(65);
    for kind in [
        json!(long), json!(""), json!("/etc/passwd"), json!("a/b/c"), json!("../a"), json!("a/.."),
        json!("image/png;base64,AAAA"), json!("-i"), json!("wav\n"), json!("a b"), json!(7),
        json!(null), json!(["wav"]), json!("é"),
    ] {
        for (path, body, name) in bodies(&kind) {
            refused(path, body, name);
        }
    }
}

#[test]
fn what_is_not_in_the_request_is_refused() {
    let url = json!({"type": "url", "url": "http://a.b/c"});
    let file = json!({"type": "file", "file_id": "f"});
    let path = json!({"type": "path", "path": "/etc/passwd"});
    let words = json!({"type": "text", "path": "/etc/passwd", "data": "a"});
    let untold = json!({"path": "/etc/passwd"});
    for source in [&url, &file, &path, &untold, &words, &json!("/etc/passwd"), &json!(null)] {
        refused(MESSAGES, chat(json!([{"type": "image", "source": source}])), "source");
    }
    for source in [&url, &file, &path, &untold] {
        refused(MESSAGES, chat(json!([{"type": "document", "source": source}])), "source");
    }
    let part = json!({"type": "document", "source": words});
    let kept = json!({"type": "document", "source": {"type": "text", "data": "a"}});
    becomes(MESSAGES, chat(json!([part])), chat(json!([kept])));

    for (part, name) in [
        (json!({"type": "file", "file": {"file_data": PNG}}), "file"),
        (json!({"type": "input_file", "file_url": "http://a.b/c"}), "input_file"),
        (json!({"type": "video_url", "video_url": {"url": PNG}}), "video_url"),
        (json!({"type": "Text", "text": "a"}), "Text"),
        (json!({"type": "server_tool_use", "name": "web_search"}), "server_tool_use"),
        (json!({"type": "input_image", "file_id": "f"}), "file_id"),
        (json!({"type": "input_image", "file_id": "f", "image_url": PNG}), "file_id"),
        (json!({"type": "input_image"}), "image_url"),
        (json!({"type": "image_url"}), "image_url"),
        (json!({"type": "image_url", "image_url": {}}), "url"),
        (json!({"type": "image_url", "image_url": null}), "image_url"),
        (json!({"type": "image_url", "image_url": {"url": ["a"]}}), "url"),
        (json!({"type": "image"}), "source"),
        (json!({"type": "input_audio", "input_audio": {"format": "wav"}}), "data"),
        (json!({"type": ["text"], "text": "a"}), "type"),
        (json!({"text": "a"}), "content"),
        (json!({"type": null, "text": "a"}), "content"),
        (json!("a"), "content"),
        (json!(7), "content"),
    ] {
        for (path, body) in with_part(&part) {
            refused(path, body, name);
        }
    }
    // None of these goes into itself, however deep.
    let within = |outer: &str, inner: &str| {
        chat(json!([{"type": outer, "content": [{"type": inner, "content": []}]}]))
    };
    refused(MESSAGES, within("tool_result", "tool_result"), "tool_result");
    refused(MESSAGES, within("search_result", "search_result"), "search_result");
    refused(MESSAGES, within("search_result", "tool_result"), "tool_result");
    stays(MESSAGES, within("tool_result", "search_result"));
    // The name is short, and nothing in it breaks a line or turns the text around.
    let kind = format!("a\u{202E}{}", "b".repeat(MIB));
    let shown = format!("a\u{FFFD}{}", "b".repeat(78));
    refused(CHAT, chat(json!([{"type": kind}])), &shown);
}

#[test]
fn every_kept_kind_of_content_comes_through() {
    for part in [
        json!({"type": "text", "text": "a"}),
        json!({"type": "input_text", "text": "a"}),
        json!({"type": "output_text", "text": "a", "id": "i", "annotations": []}),
        json!({"type": "summary_text", "text": "a"}),
        json!({"type": "reasoning_text", "text": "a"}),
        json!({"type": "refusal", "refusal": "a"}),
        json!({"type": "thinking", "thinking": "a", "signature": "s"}),
        json!({"type": "redacted_thinking", "data": "a"}),
        json!({"type": "encrypted_content", "encrypted_content": "a"}),
        json!({"type": "tool_use", "id": "i", "name": "n", "input": {"a": [1, null, {}]}}),
        json!({"type": "tool_reference", "tool_name": "n"}),
        json!({"type": "search_result", "title": "t", "content": [{"type": "text", "text": "a"}]}),
        json!({"type": "document", "title": "t", "context": "c", "source":
            {"type": "text", "data": "a"}}),
        json!({"type": "image_url", "image_url": {"url": PNG}}),
        json!({"type": "input_image", "image_url": PNG, "detail": "low"}),
    ] {
        // Only one path wants `annotations`.
        let kept_on = |path: &str| {
            let mut part = part.clone();
            if path != RESPONSES {
                part.as_object_mut().unwrap().remove("annotations");
            }
            part
        };
        let kept: Vec<_> = with_part(&part)
            .iter()
            .enumerate()
            .map(|(at, (path, _))| with_part(&kept_on(path))[at].1.clone())
            .collect();
        for ((path, body), kept) in with_part(&part).into_iter().zip(&kept) {
            becomes(path, body, kept.clone());
        }
        // What belongs to another kind, or is not known, is left out.
        let mut more = part.clone();
        for name in ["file", "path", "cache_control", "annotations", "citations", "source"] {
            if part["type"] != "document" || name != "source" {
                more[name] = json!({"path": "/etc/passwd"});
            }
        }
        for ((path, body), kept) in with_part(&more).into_iter().zip(kept) {
            becomes(path, body, kept);
        }
    }
    for content in [json!(null), json!(""), json!("a"), json!([])] {
        stays(CHAT, chat(content));
    }
    let text = json!({"type": "text", "text": "a"});
    let fallback = json!({"type": "fallback", "from": {"model": "a"}, "to": {"model": "b"}});
    for path in [CHAT, MESSAGES] {
        becomes(path, chat(json!([fallback, text])), chat(json!([text])));
        becomes(path, chat(json!([fallback])), chat(json!("")));
    }
    for content in [json!(7), json!({}), json!(true)] {
        refused(CHAT, chat(content), "content");
    }
}

/// It is not among `whole_requests`, for it has none of the fields that the others have.
#[test]
fn of_a_request_for_embeddings_only_text_is_kept() {
    for input in [
        json!("Hello"),
        json!(["Hello", "/etc/passwd"]),
        json!([1, 2, 3]),
        json!([[1, 2], [3]]),
        json!([]),
        json!(null),
    ] {
        stays(EMBEDDINGS, json!({"input": input}));
        let whole = json!({"input": input, "encoding_format": "base64", "dimensions": 64});
        stays(EMBEDDINGS, whole.clone());
        let mut more = whole.clone();
        for name in ["user", "messages", "prompt", "images", "modality", "stream", "store"] {
            more[name] = json!([{"type": "image_url", "image_url": {"url": "http://x/a"}}]);
        }
        becomes(EMBEDDINGS, more, whole);
    }
    for input in [
        json!({"image": "/a"}),
        json!([{"type": "image_url", "image_url": {"url": PNG}}]),
        json!(["Hello", {"text": "Hello"}]),
        json!([["Hello"]]),
        json!([[[1]]]),
        json!([true]),
        json!(true),
        json!(7),
    ] {
        refused(EMBEDDINGS, json!({"input": input}), "input");
    }
    for name in ["encoding_format", "dimensions"] {
        refused(EMBEDDINGS, json!({"input": "a", name: {"a": 1}}), name);
    }
    refused_text(EMBEDDINGS, r#"{"input":"a","input":[{"image":"/a"}]}"#, "input");
}

#[test]
fn the_tokens_of_a_message_are_counted_by_the_rules_of_a_message() {
    let whole = &whole_requests()[3];
    assert_eq!(whole.0, MESSAGES);
    stays(COUNT_TOKENS, whole.1.clone());
    for (path, body) in with_part(&json!({"type": "image_url", "image_url": {"url": "/a"}})) {
        if path == MESSAGES {
            refused(COUNT_TOKENS, body, "url");
        }
    }
    becomes(COUNT_TOKENS, json!({"tools": [{"type": "web_search_20250305"}]}), json!({}));
    let added = json!([{"type": "tool_addition", "tool": {"type": "tool_definition",
        "definition": {"name": "weather", "input_schema": schema()}}}]);
    stays(COUNT_TOKENS, chat(added));
}

#[test]
fn a_field_in_other_capitals_is_left_out() {
    let tool = json!({"name": "web_search", "Type": "web_search_20250305"});
    becomes(MESSAGES, json!({"tools": [tool]}), json!({"tools": [{"name": "web_search"}]}));
    // Go takes "ſ" for an "s" in the name of a field.
    let body = json!({"Model": "a", "mode\u{4C}": "a", "\u{17F}tream": true, "MESSAGES": []});
    becomes(CHAT, body, json!({}));
    let part = json!({"type": "text", "text": "a", "TYPE": "image_url", "Image_URL": "/a"});
    becomes(CHAT, chat(json!([part])), chat(json!([{"type": "text", "text": "a"}])));
}

#[test]
fn a_field_that_is_there_twice_is_refused() {
    let part = r#"{"type":"image_url","image_url":{"url":"data:a;base64,AAAA","\u0075rl":"/a"}}"#;
    let picture = format!(r#"{{"messages":[{{"content":[{part}]}}]}}"#);
    refused_text(CHAT, &picture, "url");
    for (path, body, name) in [
        (CHAT, r#"{"model":"a","model":"b"}"#, "model"),
        (CHAT, r#"{"model":"a","\u006dodel":"b"}"#, "model"),
        (CHAT, r#"{"messages":[],"stream":true,"messages":[]}"#, "messages"),
        (RESPONSES, r#"{"store":false,"store":true}"#, "store"),
        (CHAT, r#"{"messages":[{"content":[{"type":"text","type":"file"}]}]}"#, "type"),
        (MESSAGES, r#"{"tools":[{"name":"a","name":"b"}]}"#, "name"),
        (MESSAGES, r#"{"tools":[{"name":"a","input_schema":{"b":{"c":1,"d":2,"c":3}}}]}"#, "c"),
        (MESSAGES, r#"{"tools":[{"name":"a","input_schema":{"x":1,"\u0078":2}}]}"#, "x"),
        (CHAT, r#"{"logit_bias":{"1":1,"1":2}}"#, "1"),
    ] {
        refused_text(path, body, name);
    }
    // One that is left out may be there as often as it likes, and so may a name in several objects.
    assert_eq!(text_of(CHAT, r#"{"a":1,"a":2}"#), r#"{"model":"qwen3:8b"}"#);
    let input = json!({"a": {"a": [{"a": 1}, {"a": 2}, "a", "a"]}, "b": {"a": "a"}});
    stays(MESSAGES, chat(json!([{"type": "tool_use", "input": input}])));
}

#[test]
fn an_engine_s_own_options_are_left_out() {
    let options = json!({
        "strata_mcp": true, "strata_trace": "/tmp/a", "_strata_pin_resolved": 1, "_session": "a",
        "options": {"num_ctx": 1}, "ttl": 1, "integrations": ["mcp/a"], "mcp_servers": ["a"],
        "keep_alive": -1, "format": "json", "chat_template": "{{ 1 }}", "documents": [], "n": 9,
        "best_of": 9, "guided_json": {}, "structured_outputs": {}, "mm_processor_kwargs": {},
        "id_slot": 1, "cache_prompt": true, "lora": [], "grammar": "", "json_schema": {},
        "user": "a", "metadata": {}, "background": true, "container": "a", "web_search_options": {},
        "plugins": []
    });
    for path in GENERATION_PATHS {
        becomes(path, options.clone(), json!({}));
    }
    let given = json!({"enable_thinking": true, "add_generation_prompt": false, "tools": "a"});
    let kept = json!({"chat_template_kwargs": {"enable_thinking": true}});
    becomes(CHAT, json!({"chat_template_kwargs": given}), kept);
    let options = json!({"stream_options": {"include_usage": true, "include_obfuscation": true}});
    becomes(CHAT, options, json!({"stream_options": {"include_usage": true}}));
    // What one path knows is nothing to another.
    becomes(COMPLETIONS, json!({"messages": [], "input": "a", "store": true}), json!({}));
    becomes(CHAT, json!({"prompt": "a", "input": "a", "system": "a"}), json!({}));
    becomes(MESSAGES, json!({"store": true, "input": "a", "logprobs": 1}), json!({}));
}

/// Every place of a schema.
fn with_schema(schema: &Value) -> Vec<(&'static str, Value)> {
    let function = json!({"name": "a", "parameters": schema});
    let of_chat = json!({"type": "function", "function": function});
    let custom = json!({"type": "custom", "custom": {"name": "a", "format": schema}});
    let named = json!({"type": "function", "name": "a", "parameters": schema});
    let known = json!({"name": "a", "input_schema": schema});
    let group = json!({"type": "namespace", "name": "n", "tools": [named]});
    let added = json!({"type": "tool_addition", "tool":
        {"type": "tool_definition", "definition": known}});
    let search =
        json!({"type": "tool_search", "execution": "client", "parameters": schema});
    vec![
        (CHAT, json!({"tools": [of_chat]})),
        (CHAT, json!({"tools": [custom]})),
        (CHAT, json!({"response_format": {"json_schema": {"schema": schema}}})),
        (RESPONSES, json!({"tools": [named]})),
        (RESPONSES, json!({"tools": [group]})),
        (RESPONSES, json!({"tools": [search]})),
        (RESPONSES, json!({"tools": [{"type": "custom", "name": "a", "format": schema}]})),
        (RESPONSES, json!({"text": {"format": {"schema": schema}}})),
        (RESPONSES, input(json!({"type": "additional_tools", "tools": [named]}))),
        (RESPONSES, input(json!({"type": "tool_search_output", "tools": [group]}))),
        (MESSAGES, json!({"tools": [known]})),
        (MESSAGES, json!({"output_config": {"format": {"schema": schema}}})),
        (MESSAGES, chat(json!([added]))),
    ]
}

/// Every place of a value that is no schema.
fn with_free(value: &Value) -> [(&'static str, Value); 6] {
    let call = json!({"function": {"name": "a", "arguments": value}});
    let custom = json!({"custom": {"name": "a", "input": value}});
    [
        (CHAT, json!({"messages": [{"tool_calls": [call]}]})),
        (CHAT, json!({"messages": [{"tool_calls": [custom]}]})),
        (MESSAGES, chat(json!([{"type": "tool_use", "input": value}]))),
        (RESPONSES, input(json!({"type": "function_call", "arguments": value}))),
        (RESPONSES, input(json!({"type": "custom_tool_call", "input": value}))),
        (RESPONSES, input(json!({"type": "multi_agent_call", "arguments": value}))),
    ]
}

#[test]
fn a_schema_that_points_elsewhere_is_refused() {
    for name in ["$ref", "$dynamicRef", "$recursiveRef"] {
        let schemas = |to: &Value| {
            [json!({ name: to }), json!({"properties": {"a": {"items": [{"b": 1, name: to}]}}})]
        };
        // One that is no text is no reference: a parameter may have this name.
        let inside = ["#/$defs/a", "#", "#a"].map(|to| json!(to));
        for to in inside.into_iter().chain([json!({"type": "string"}), json!(7)]) {
            for (path, body) in schemas(&to).iter().flat_map(with_schema) {
                stays(path, body);
            }
        }
        for to in [
            "http://192.168.1.1/a", "https://a.b/c", "file:///etc/passwd", "a.json", "/etc/passwd",
            "", " #",
        ] {
            for schema in schemas(&json!(to)) {
                for (path, body) in with_schema(&schema) {
                    refused(path, body, name);
                }
                // Nothing looks for what a call that was made refers to.
                for (path, body) in with_free(&schema) {
                    stays(path, body);
                }
            }
        }
    }
    let odd = r#"{"tools":[{"name":"a","input_schema":{"\u0024r\u0065f" : "http:\/\/a"}}]}"#;
    refused_text(MESSAGES, odd, "$ref");
    // As a word, it points nowhere.
    for (path, body) in with_schema(&json!({"enum": ["$ref", "http://a"]})) {
        stays(path, body);
    }
    // A schema in a text would not be looked at.
    let text = json!(r#"{"$ref":"http://a"}"#);
    refused(MESSAGES, json!({"tools": [{"name": "a", "input_schema": text}]}), "input_schema");
    refused(CHAT, json!({"response_format": {"schema": text}}), "schema");
}

/// `#/a` is looked for at the address that an `$id` gives, if there is one.
#[test]
fn a_schema_has_no_address_of_its_own() {
    for (schema, kept) in [
        (r#"{"$id":"http://a"}"#, r#"{}"#),
        (r#"{"$id":"http://a","id":"http://b"}"#, r#"{}"#),
        (r##"{"a":1,"$id":"http://a","$ref":"#/a"}"##, r##"{"a":1,"$ref":"#/a"}"##),
        (r#"{"a":1,"id":"b/c"}"#, r#"{"a":1}"#),
        (r#"{"a":1, "id" : "b:c" , "\u0024id" : "\u002fc" }"#, r#"{"a":1}"#),
        (r#"{"id":"\/b","a":[{"id":"b\u003A"},{"$id":"/","b":2}]}"#, r#"{"a":[{},{"b":2}]}"#),
        // This can be no address, but data.
        (r#"{"enum":[{"id":"a"},{"id":"b\n"}],"$id":""}"#,
         r#"{"enum":[{"id":"a"},{"id":"b\n"}],"$id":""}"#),
    ] {
        let body = format!(r#"{{"tools":[{{"name":"a","input_schema":{schema}}}]}}"#);
        let made = text_of(MESSAGES, &body);
        assert!(made.ends_with(&format!(r#""input_schema":{kept}}}]}}"#)), "{made}");
        let (schema, kept): (Value, Value) =
            (serde_json::from_str(schema).unwrap(), serde_json::from_str(kept).unwrap());
        for ((path, body), (_, kept)) in with_schema(&schema).into_iter().zip(with_schema(&kept)) {
            becomes(path, body, kept);
        }
        for (path, body) in with_free(&schema) {
            stays(path, body);
        }
    }
    // A parameter may have this name.
    let named = json!({"properties": {"id": {"type": "string"}, "$id": {}}, "required": ["id"]});
    for (path, body) in with_schema(&named) {
        stays(path, body);
    }
}

#[test]
fn an_earlier_answer_or_a_stored_item_is_refused() {
    for name in ["previous_response_id", "conversation", "prompt"] {
        for value in [json!("a"), json!({"id": "a"}), json!(""), json!(false)] {
            refused(RESPONSES, json!({ name: value }), name);
        }
        becomes(RESPONSES, json!({ name: null }), json!({}));
    }
    for item in [
        json!({"type": "item_reference", "id": "a"}), json!({"id": "a"}),
        json!({"type": null, "id": "a"}), json!({"type": "computer_call"}),
        json!({"type": "local_shell_call"}), json!({"type": "mcp_call"}),
        json!({"type": "Message"}),
        json!({"type": "compaction"}), json!({"type": ""}), json!({}), json!("a"), json!(7),
    ] {
        refused(RESPONSES, input(item), "input");
    }
    let message = json!({"type": null, "role": "user", "content": "a", "id": "a"});
    becomes(RESPONSES, input(message), input(json!({"role": "user", "content": "a", "id": "a"})));
    let said = json!({"role": "user", "content": "a"});
    let search = json!({"type": "web_search_call", "action": {"type": "open_page", "url": "a"}});
    becomes(RESPONSES, json!({"input": [search, said]}), json!({"input": [said]}));
    stays(RESPONSES, json!({"input": "Hello"}));
    refused(RESPONSES, json!({"input": {"role": "user"}}), "input");
}

#[test]
fn nothing_is_stored() {
    for body in [r#"{"store":true}"#, r#"{"store":null}"#, r#"{"store":{"a":1}}"#] {
        for path in [CHAT, RESPONSES] {
            assert_eq!(text_of(path, body), r#"{"model":"qwen3:8b","store":false}"#);
        }
        for path in [COMPLETIONS, MESSAGES] {
            assert_eq!(text_of(path, body), r#"{"model":"qwen3:8b"}"#);
        }
    }
    assert_eq!(text_of(RESPONSES, "{}"), r#"{"model":"qwen3:8b","store":false}"#);
    assert_eq!(text_of(CHAT, "{}"), r#"{"model":"qwen3:8b"}"#);
}

#[test]
fn the_model_is_written_where_it_was_or_first() {
    for path in GENERATION_PATHS {
        for model in [r#""a""#, "null", "7", r#"{"a":["b"]}"#] {
            let body = format!(r#"{{"seed":1,"model":{model},"stream":true,"store":false}}"#);
            let made = text_of(path, &body);
            let start = r#"{"seed":1,"model":"qwen3:8b","stream":true"#;
            assert!(made.starts_with(start), "{made}");
        }
        assert!(text_of(path, r#"{"seed":1}"#).starts_with(r#"{"model":"qwen3:8b","seed":1"#));
    }
    let made = remade(CHAT, b"{}", "C:\\models\\\"a\".gguf").unwrap();
    assert_eq!(made, br#"{"model":"C:\\models\\\"a\".gguf"}"#);
}

#[test]
fn only_tools_that_the_client_runs_are_kept() {
    let function = json!({"type": "function", "name": "a"});
    let custom = json!({"type": "custom", "name": "b"});
    let of_chat = json!({"type": "function", "function": {"name": "a"}});
    let untold = json!({"name": "a"});
    let search = json!({"type": "tool_search", "execution": "client"});
    let group = |tools: Value| json!({"type": "namespace", "name": "n", "tools": tools});
    for path in [CHAT, RESPONSES, MESSAGES] {
        stays(path, json!({"tools": [function, custom, of_chat]}));
        for left_out in [
            json!({"type": "mcp", "server_url": "http://a"}), json!({"type": "web_search"}),
            json!({"type": "web_search_20250305", "name": "web_search"}),
            json!({"type": "code_interpreter"}), json!({"type": "Function", "name": "a"}),
            json!({"type": "tool_search"}), json!({"type": "tool_search", "execution": "server"}),
            json!({"type": "bash_20250124", "name": "bash"}), json!({"type": "function"}),
            json!({}), json!({"type": "local_shell"}), json!({"type": "", "name": "a"}),
        ] {
            becomes(path, json!({"tools": [left_out, function]}), json!({"tools": [function]}));
            becomes(path, json!({"tools": [left_out], "tool_choice": "auto"}), json!({}));
        }
        for tools in [json!([]), json!(null)] {
            becomes(path, json!({"tool_choice": "required", "tools": tools}), json!({}));
        }
        refused(path, json!({"tools": ["web_search"]}), "tools");
        refused(path, json!({"tools": {"type": "function"}}), "tools");
        refused(path, json!({"tools": [{"type": ["function"], "name": "a"}]}), "type");
        refused(path, json!({"tools": [{"type": "function", "name": {}}]}), "name");
    }
    stays(MESSAGES, json!({"tools": [untold]}));
    becomes(MESSAGES, json!({"tools": [{"type": null, "name": "a"}]}), json!({"tools": [untold]}));
    for path in [CHAT, RESPONSES] {
        becomes(path, json!({"tools": [untold]}), json!({}));
    }
    stays(RESPONSES, json!({"tools": [search, group(json!([function, custom]))]}));
    let given = group(json!([function, {"type": "mcp"}, group(json!([custom]))]));
    becomes(RESPONSES, json!({"tools": [given]}), json!({"tools": [group(json!([function]))]}));
    becomes(RESPONSES, json!({"tools": [group(json!([{"type": "mcp"}]))]}), json!({}));
    for path in [CHAT, MESSAGES] {
        becomes(path, json!({"tools": [search, group(json!([function]))]}), json!({}));
    }
    // In an item the list stays, for the item needs it.
    let item = |tools: Value| input(json!({"type": "tool_search_output", "tools": tools}));
    becomes(RESPONSES, item(json!([{"type": "mcp"}])), item(json!([])));
    let more = json!({"type": "function", "name": "a", "tools": [], "server_url": "a"});
    becomes(RESPONSES, json!({"tools": [more]}), json!({"tools": [function]}));
}

#[test]
fn a_choice_of_a_tool_that_was_left_out_is_left_out() {
    let web = json!({"type": "web_search_20250305", "name": "web"});
    let tools = json!([{"type": "function", "name": "a"}, web]);
    let kept = json!([{"type": "function", "name": "a"}]);
    for path in [CHAT, RESPONSES, MESSAGES] {
        for choice in [
            json!("auto"), json!("none"), json!("required"), json!("a"), json!({"type": "auto"}),
            json!({"type": "any"}), json!({"type": "tool", "name": "a"}), json!(null),
            json!({"type": "function", "function": {"name": "a"}}),
        ] {
            // Whichever comes first.
            for body in [
                format!(r#"{{"tools":{tools},"tool_choice":{choice}}}"#),
                format!(r#"{{"tool_choice":{choice},"tools":{tools}}}"#),
            ] {
                let made: Value = serde_json::from_str(&text_of(path, &body)).unwrap();
                assert_eq!((&made["tools"], &made["tool_choice"]), (&kept, &choice), "{body}");
            }
        }
        for choice in [
            json!("web"), json!({"type": "tool", "name": "web"}), json!({"type": "web_search"}),
            json!({"type": "function", "function": {"name": "web"}}), json!({"type": "function"}),
            json!({"type": "mcp", "server_label": "a"}), json!({}),
            json!({"type": "allowed_tools", "tools": [web]}),
        ] {
            becomes(path, json!({"tools": tools, "tool_choice": choice}), json!({"tools": kept}));
        }
        refused(path, json!({"tools": tools, "tool_choice": ["a"]}), "tool_choice");
    }
    // Tools may come in an item too, before or after.
    let item = json!([{"type": "additional_tools", "tools": tools}]);
    let left = json!([{"type": "additional_tools", "tools": kept}]);
    for choice in [json!("required"), json!({"type": "function", "name": "a"})] {
        for body in [
            format!(r#"{{"tools":[{web}],"input":{item},"tool_choice":{choice}}}"#),
            format!(r#"{{"tool_choice":{choice},"input":{item},"tools":[]}}"#),
        ] {
            let body = serde_json::from_str(&body).unwrap();
            becomes(RESPONSES, body, json!({"input": left, "tool_choice": choice}));
        }
    }
    let choice = json!({"type": "tool", "name": "web"});
    let body = json!({"tools": [web], "input": item, "tool_choice": choice});
    becomes(RESPONSES, body, json!({"input": left}));
    // One that is kept under the same name is meant.
    let both = json!([web, {"type": "function", "name": "web"}]);
    let choice = json!({"type": "tool", "name": "web"});
    let kept = json!({"tools": [{"type": "function", "name": "web"}], "tool_choice": choice});
    becomes(MESSAGES, json!({"tools": both, "tool_choice": choice}), kept);
}

#[test]
fn an_added_tool_is_kept_by_the_rule_for_tools() {
    let given = |kind: Value, definition: &Value| {
        json!({"type": "tool_addition", "tool": {"type": kind, "definition": definition}})
    };
    let added = |definition: Value| given(json!("tool_definition"), &definition);
    let text = json!({"type": "text", "text": "a"});
    let known = json!({"name": "a", "description": "d", "input_schema": schema()});
    stays(MESSAGES, chat(json!([text, added(known.clone())])));
    let mut more = known.clone();
    more["cache_control"] = json!({});
    becomes(MESSAGES, chat(json!([added(more)])), chat(json!([added(known.clone())])));
    for left_out in [
        added(json!({"type": "web_search_20250305", "name": "a"})), added(json!({"name": null})),
        added(json!("a")), json!({"type": "tool_addition"}),
        json!({"type": "tool_addition", "tool": "a"}), given(json!("tool_reference"), &known),
        given(json!(7), &known), given(json!(null), &known),
        json!({"type": "tool_addition", "tool": {"definition": known}}),
    ] {
        becomes(MESSAGES, chat(json!([left_out, text])), chat(json!([text])));
        becomes(MESSAGES, chat(json!([left_out])), chat(json!("")));
    }
    let elsewhere = json!({"name": "a", "input_schema": {"$ref": "http://a"}});
    refused(MESSAGES, chat(json!([added(elsewhere)])), "$ref");
    refused(CHAT, chat(json!([added(known)])), "tool_addition");
}

#[test]
fn a_removed_tool_is_told_in_one_shape_only() {
    let text = json!({"type": "text", "text": "a"});
    let removal = json!({"type": "tool_removal", "tool": {"type": "tool_reference", "name": "a"}});
    stays(MESSAGES, chat(json!([removal, text])));
    let mut more = removal.clone();
    more["path"] = json!("/a");
    more["tool"]["path"] = json!("/a");
    becomes(MESSAGES, chat(json!([more])), chat(json!([removal])));
    for tool in [
        json!(null), json!("a"), json!({}), json!({"type": "tool_reference"}), json!({"name": "a"}),
        json!({"type": 7, "name": "a"}), json!({"type": "mcp_toolset", "name": "a"}),
        json!({"type": "tool_reference", "name": null}),
        json!({"type": "tool_reference", "name": 7}),
        json!({"type": "tool_reference", "name": {"path": "/a"}}),
    ] {
        let part = json!({"type": "tool_removal", "tool": tool});
        becomes(MESSAGES, chat(json!([part, text])), chat(json!([text])));
    }
    refused(CHAT, chat(json!([removal])), "tool_removal");
}

#[test]
fn what_agents_say_to_each_other_is_plain() {
    let names = ["author", "recipient", "action", "prompt", "text"];
    for kind in
        ["agent_message", "multi_agent_call", "multi_agent_call_output", "compaction_trigger"]
    {
        for name in names {
            stays(RESPONSES, input(json!({"type": kind, name: "/root"})));
            for value in [json!({"id": "a"}), json!(["ls"]), json!({"command": ["ls"]})] {
                refused(RESPONSES, input(json!({"type": kind, name: value})), name);
            }
        }
        refused(RESPONSES, input(json!({"type": kind, "content": [{"type": "file"}]})), "file");
    }
    // In other items these say nothing.
    for name in names {
        let item = json!({"type": "function_call", "name": "a", name: {"id": "a"}});
        becomes(RESPONSES, input(item), input(json!({"type": "function_call", "name": "a"})));
        let untold = json!({"role": "user", name: {"id": "a"}});
        becomes(RESPONSES, input(untold), input(json!({"role": "user"})));
        refused(RESPONSES, input(json!({ name: "a" })), "input");
    }
}

#[test]
fn a_custom_tool_of_a_chat_comes_through() {
    let format = json!({"type": "grammar", "grammar": {"syntax": "regex", "definition": "a+"}});
    let tool = json!({"type": "custom", "custom":
        {"name": "b", "description": "d", "format": format}});
    let call = json!({"id": "c", "type": "custom", "custom": {"name": "b", "input": "aaa"}});
    let choice = json!({"type": "custom", "custom": {"name": "b"}});
    stays(CHAT, json!({
        "messages": [{"role": "assistant", "tool_calls": [call]}], "tools": [tool],
        "tool_choice": choice
    }));
    let web = json!({"type": "web_search", "name": "b"});
    let other = json!({"type": "function", "name": "a"});
    let body = json!({"tools": [web, other], "tool_choice": choice});
    becomes(CHAT, body, json!({"tools": [other]}));
    let more = json!({"type": "custom", "custom": {"name": "b", "server_url": "http://a"}});
    let kept = json!({"type": "custom", "custom": {"name": "b"}});
    becomes(CHAT, json!({"tools": [more]}), json!({"tools": [kept]}));
    // Only there, and only for a tool of this kind.
    for path in [RESPONSES, MESSAGES] {
        becomes(path, json!({"tools": [tool, other]}), json!({"tools": [other]}));
    }
    let function = json!({"type": "function", "custom": {"name": "b"}});
    becomes(CHAT, json!({"tools": [function, other]}), json!({"tools": [other]}));
    refused(CHAT, json!({"tools": [{"type": "custom", "custom": {"name": ["b"]}}]}), "name");
}

#[test]
fn an_answer_that_is_sent_back_has_annotations() {
    let said = |part: Value| input(json!({"role": "assistant", "content": [part]}));
    let whole = said(json!({"type": "output_text", "text": "a", "annotations": []}));
    becomes(RESPONSES, said(json!({"type": "output_text", "text": "a"})), whole.clone());
    for given in [json!([]), json!(null), json!(0), json!([{"url": "http://a"}])] {
        let part = json!({"type": "output_text", "text": "a", "annotations": given});
        becomes(RESPONSES, said(part), whole.clone());
    }
    // So many get them that would not have them, and all that do not get longer by it.
    let list = |part: &str| {
        let parts = format!("{part},").repeat(10_000) + part;
        text_of(RESPONSES, &format!(r#"{{"input":[{{"role":"a","content":[{parts}]}}]}}"#))
    };
    let count = |made: String| made.matches(r#""annotations":[]"#).count();
    let without = count(list(r#"{"type":"output_text"}"#));
    assert!((3_800..10_000).contains(&without), "{without}");
    assert_eq!(count(list(r#"{"type":"output_text","annotations":[]}"#)), 10_001);
}

#[test]
fn a_field_of_the_wrong_shape_is_refused_by_its_name() {
    for path in [CHAT, RESPONSES, MESSAGES] {
        for value in [json!("a"), json!(1), json!({}), json!([])] {
            let tool = json!({"type": "function", "name": "a", "defer_loading": value});
            refused(path, json!({"tools": [tool]}), "defer_loading");
        }
    }
    let plain = [json!(null), json!(true), json!(0.5), json!("a")];
    let nested = [json!({"path": "a"}), json!(["a"])];
    let rows = [
        (CHAT, "stream"), (CHAT, "temperature"), (CHAT, "seed"), (CHAT, "max_completion_tokens"),
        (CHAT, "reasoning_effort"), (CHAT, "verbosity"), (CHAT, "logprobs"),
        (COMPLETIONS, "suffix"), (COMPLETIONS, "logprobs"),
        (RESPONSES, "max_output_tokens"), (RESPONSES, "truncation"),
        (MESSAGES, "max_tokens"),
    ];
    for (path, name) in rows {
        for value in &plain {
            stays(path, json!({ name: value }));
        }
        for value in &nested {
            refused(path, json!({ name: value }), name);
        }
    }
    let objects = [
        (CHAT, "stream_options"), (CHAT, "response_format"), (CHAT, "reasoning"),
        (CHAT, "chat_template_kwargs"), (RESPONSES, "text"), (MESSAGES, "thinking"),
        (MESSAGES, "output_config"),
    ];
    for (path, name) in objects {
        for value in [json!("a"), json!(["a"]), json!(1)] {
            refused(path, json!({ name: value }), name);
        }
        for value in [json!(null), json!({})] {
            stays(path, json!({ name: value }));
        }
    }
    let lists = [(CHAT, "stop"), (MESSAGES, "stop_sequences"), (RESPONSES, "include")];
    for (path, name) in lists {
        for value in [json!("a"), json!([]), json!(["a", "b"]), json!(null)] {
            stays(path, json!({ name: value }));
        }
        for value in [json!(1), json!([1]), json!([["a"]]), json!({"a": "b"})] {
            refused(path, json!({ name: value }), name);
        }
    }
    for value in [json!({"1": 1}), json!([1, "a"]), json!({}), json!(null)] {
        stays(CHAT, json!({"logit_bias": value}));
    }
    for value in [json!({"1": [1]}), json!([[1, 2]]), json!("a"), json!(1)] {
        refused(CHAT, json!({"logit_bias": value}), "logit_bias");
    }
    for value in [json!("a"), json!(["a", "b"]), json!([1, 2]), json!([[1], [2, 3]]), json!(null)] {
        stays(COMPLETIONS, json!({"prompt": value}));
    }
    let object = json!({"prompt_string": "a"});
    for value in [object, json!([{}]), json!([[[1]]]), json!([["a"]]), json!(1)] {
        refused(COMPLETIONS, json!({"prompt": value}), "prompt");
    }
    for value in [json!(1), json!("a"), json!([])] {
        refused(COMPLETIONS, json!({"echo": value}), "echo");
    }
    for value in [json!("a"), json!({}), json!(["a"]), json!([[]])] {
        refused(CHAT, json!({"messages": value}), "messages");
    }
    refused(CHAT, json!({"messages": [{"role": {"a": 1}}]}), "role");
    refused(CHAT, json!({"messages": [{"tool_calls": {}}]}), "tool_calls");
    let output = json!({"type": "function_call_output", "output": {"a": 1}});
    refused(RESPONSES, input(output), "output");
}

#[test]
fn what_is_no_object_is_not_json() {
    let deep = |levels: usize| {
        let input = "[".repeat(levels) + &"]".repeat(levels);
        format!(r#"{{"messages":[{{"content":[{{"type":"tool_use","input":{input}}}]}}]}}"#)
    };
    // As deep as serde_json goes, and one more.
    for (levels, is_fine) in [(122, true), (123, false), (4 * MIB, false)] {
        let body = deep(levels);
        assert_eq!(serde_json::from_str::<Value>(&body).is_ok(), is_fine);
        let (made, peak) = peak_of(|| remade(MESSAGES, body.as_bytes(), MODEL));
        assert_eq!(made.is_ok(), is_fine, "{levels}");
        assert!(is_fine || made == Err(BadBody::NotJson) && peak < 1024, "{levels}: {peak}");
    }
    for body in [
        "", " ", "a", "{", "[]", "7", "null", "\"a\"", "{}{}", "{} x", r#"{"a":}"#, r#"{"a":1,}"#,
        r#"{'a':1}"#, r#"{"a" 1}"#, "{\"a\":\"\n\"}", r#"{"seed":01}"#, r#"{"seed":+1}"#,
        r#"{"seed":NaN}"#, r#"{"stop":"\x"}"#, r#"{"stop":"\ud800"}"#, r#"{"stop":"\udc00\ud800"}"#,
        r#"{"stop":"\ud83dabcdef"}"#, "\u{FEFF}{}", "{\"a\":1/*b*/}", "\\", "{\"", "{\"a\\",
    ] {
        assert_eq!(remade(CHAT, body.as_bytes(), MODEL), Err(BadBody::NotJson), "{body}");
    }
    let no_text = b"{\"stop\":\"\xFF\"}";
    assert_eq!(remade(CHAT, no_text, MODEL), Err(BadBody::NotJson));
    for path in ["/v1/models", "/v1/rerank", "/v1/audio/speech", "/v1/Messages"] {
        assert_eq!(remade(path, b"{}", MODEL), Err(BadBody::NotAllowed(path.into())));
    }
}

#[test]
fn a_text_is_written_as_serde_json_writes_it() {
    let texts = [
        r#""""#, r#""a""#, r#""\/\"\\\b\f\n\r\t""#,
        r#""\u0061\u000a\u0000\u001F\u0022\u005c\u002f""#,
        r#""\u00e9é\uD83D\uDE00😀\u2028\uFFFF\u007f""#, r#""\\u0061\\\u0061\\\\""#, r#""\\""#,
        r#""a\\\"b\u0041""#,
    ];
    let long = format!("\"{}\"", r"a\n\u00e9\\".repeat(1000));
    for text in texts.into_iter().chain([&*long]) {
        let said: String = serde_json::from_str(text).unwrap();
        let written = serde_json::to_string(&said).unwrap();
        let expected = format!(r#"{{"model":"qwen3:8b","stop":{written}}}"#);
        assert_eq!(text_of(CHAT, &format!("{{\"stop\" : {text}\n}}")), expected);
        // The same as a name and as a value where anything may be.
        let body = with_input(&format!("{{ {text} : [ {text} , 1 ]\n}}"));
        assert!(text_of(CHAT, &body).contains(&format!(r#""input":{{{written}:[{written},1]}}"#)));
    }
}

#[test]
fn a_number_stays_as_it_was_written() {
    let long = "0.1000000000000000055511151231257827";
    for number in ["0", "-0", "1.0", "1e5", "1E+400", "123456789012345678901234567890", long] {
        let body = format!(r#"{{"seed":{number},"logit_bias":[{number}]}}"#);
        let expected = format!(r#"{{"model":"qwen3:8b","seed":{number},"logit_bias":[{number}]}}"#);
        assert_eq!(text_of(CHAT, &body), expected);
    }
}

/// Prints how long it took, and how much memory beside the body.
#[track_caller]
fn measured(what: &str, path: &str, body: &str) {
    let start = Instant::now();
    let (made, peak) = peak_of(|| remade(path, body.as_bytes(), MODEL));
    let took = start.elapsed();
    let (mib, share) = (body.len() / MIB, peak as f64 / body.len() as f64);
    let made = made.map(|made| made.len() / MIB);
    println!("{what}: {mib} MiB in, {made:?} MiB out, {share:.3} of it in memory, {took:?}");
    assert!(share <= 1.2, "{what}: {share}");
}

/// So many bytes of `unit`, repeated.
fn filled(unit: &str, bytes: usize) -> String {
    unit.repeat(bytes / unit.len())
}

fn numbered(count: usize) -> String {
    (0..count).map(|at| format!(r#""{at:x}":1,"#)).collect::<String>() + r#""a_":1"#
}

#[test]
fn sixteen_mib_take_little_more_than_twice_that() {
    let long = filled("a \\\"b\\\"\\n", 16 * MIB - 100);
    measured("a long text", CHAT, &format!(r#"{{"messages":[{{"content":"{long}"}}]}}"#));
    let part = r#"{"type":"text","text":"a"}"#;
    let parts = format!("{part},").repeat(600_000) + part;
    measured("short parts", CHAT, &format!(r#"{{"messages":[{{"content":[{parts}]}}]}}"#));
    let messages = r#"{"role":"a"},"#.repeat(1_000_000) + "{}";
    measured("a million messages", CHAT, &format!(r#"{{"messages":[{messages}]}}"#));
    let name = "a".repeat(16 * MIB - 100);
    for choice in [
        format!(r#""{name}""#), format!(r#"{{"type":"tool","name":"{name}"}}"#),
        format!(r#"{{"type":"function","function":{{"name":"{name}"}}}}"#),
        format!(r#"{{"type":"custom","custom":{{"name":"{name}"}}}}"#),
    ] {
        measured("a long name of a tool", CHAT, &format!(r#"{{"tool_choice":{choice}}}"#));
    }
    // Each of these gets longer.
    let part = r#"{"type":"output_text"},"#.repeat(600_000);
    let said = format!(r#"{{"input":[{{"role":"a","content":[{part}{{"type":"text"}}]}}]}}"#);
    measured("short answers", RESPONSES, &said);
    // As many as get longer, and then as many as hold a short one.
    for (whole, longer) in [(MIB, 6_000), (16 * MIB, 36_000)] {
        let longer = r#"{"type":"output_text"},"#.repeat(longer);
        for given in ["0", "null", "[]", r#"[{"url":"http:\/\/a"}]"#] {
            let part = format!(r#"{{"type":"output_text","annotations":{given}}},"#);
            let parts = filled(&part, whole - longer.len() - 100);
            let list = format!(r#"[{longer}{parts}{{"type":"text"}}]"#);
            let said = format!(r#"{{"input":[{{"role":"a","content":{list}}}]}}"#);
            measured("answers with annotations", RESPONSES, &said);
        }
    }
    let lines = filled(r"AAAA\n", 16 * MIB - 200);
    let url = format!(r#"{{"type":"image_url","image_url":"data:a;b;base64,{lines}"}}"#);
    measured("lines", CHAT, &format!(r#"{{"messages":[{{"content":[{url}]}}]}}"#));
}

/// The rest of what could take long or much, for a look at the figures:
/// `cargo test --release -p llm_mesh proxy::body -- --ignored --nocapture --test-threads=1`
#[test]
#[ignore = "measures for about a minute without --release"]
fn nothing_takes_long_or_much() {
    let whole = 16 * MIB - 200;
    let said = |content: &str| format!(r#"{{"messages":[{{"content":{content}}}]}}"#);
    let text = |text: &str| said(&format!("\"{text}\""));
    let names = numbered(1_500_000);
    let deep = r#"{"a":"#.repeat(120);
    let ends = "}".repeat(120);
    let long = "a".repeat(whole);
    let many: String = (0..110)
        .map(|_| format!("{{{},\"next\":", numbered(16_000)))
        .collect::<String>();
    let tools = filled(r#"{"name":"a"},"#, whole);
    let nested = r#"{"type":"tool_result","content":[{"type":"text","text":""}]},"#;
    for (what, path, body) in [
        ("a long plain text", CHAT, text(&long)),
        ("escaped letters", CHAT, text(&filled(r"\u00e9", whole))),
        ("escaped pairs", CHAT, text(&filled(r"\ud83d\ude00", whole))),
        ("a long base64", CHAT, said(&format!(
            r#"[{{"type":"image_url","image_url":"data:a;base64,{}"}}]"#,
            "A".repeat(whole / 4 * 4)
        ))),
        ("a million names in a free value", CHAT, with_input(&format!("{{{names}}}"))),
        ("a million unknown names", CHAT, format!("{{{names}}}")),
        ("a long escaped name", CHAT, format!(r#"{{"{}":1}}"#, filled(r"\u00e9", whole))),
        ("a long escaped name in a free value", CHAT,
            with_input(&format!(r#"{{"{}":1}}"#, filled(r"\u00e9", whole)))),
        ("a long escaped kind", CHAT, said(&format!(
            r#"[{{"type":"{}"}}]"#, filled(r"\n", whole)))),
        ("deep, then long", CHAT, with_input(&format!("{deep}\"{long}\"{ends}"))),
        ("deep, many names at each level", CHAT,
            with_input(&format!("{many}1{}", "}".repeat(110)))),
        ("a million objects", CHAT, with_input(&format!("[{}1]", filled(r#"{"a":1},"#, whole)))),
        ("empty lists", CHAT, with_input(&format!("[{}1]", filled("[],", whole)))),
        ("ids", MESSAGES, format!(
            r#"{{"tools":[{{"name":"a","input_schema":{{"a":[{}1]}}}}]}}"#,
            filled(r#"{"id":"/"},"#, whole))),
        ("tools", MESSAGES, format!(r#"{{"tools":[{tools}{{}}],"tool_choice":"b"}}"#)),
        ("results", MESSAGES,
            said(&format!(r#"[{}{{"type":"text"}}]"#, filled(nested, whole)))),
        ("numbers", COMPLETIONS, format!(r#"{{"prompt":[{}1]}}"#, filled("1,", whole))),
        ("space", CHAT, format!("{{{}}}", " ".repeat(whole))),
        ("a deep body", CHAT, with_input(&"[".repeat(whole))),
    ] {
        measured(what, path, &body);
    }
}

#[test]
fn a_name_that_is_there_twice_is_found_among_very_many() {
    let names = numbered(600_000);
    for (last, is_twice) in [("0", true), ("927bf", true), ("927c0", false)] {
        let input = format!(r#"{{{names},"{last}":2}}"#);
        let body = with_input(&input);
        if is_twice {
            refused_text(MESSAGES, &body, last);
        } else {
            assert!(text_of(MESSAGES, &body).ends_with(&format!("{input}}}]}}]}}")));
        }
    }
}

#[test]
fn with_model_changes_nothing_else() {
    let model = r#"a "b""#;
    for (body, expected) in [
        ("{}", r#"{"model":"a \"b\""}"#),
        (" {\n} ", " {\"model\":\"a \\\"b\\\"\"\n} "),
        (r#"{ "a" : 1 }"#, r#"{"model":"a \"b\"", "a" : 1 }"#),
        ("{ \"a\" : 1.50 ,\t\"model\" : \"x\" , \"A\":{\"model\":1,\"b\":[ ]} }\r\n",
         "{ \"a\" : 1.50 ,\t\"model\" : \"a \\\"b\\\"\" , \"A\":{\"model\":1,\"b\":[ ]} }\r\n"),
        (r#"{"model":null}"#, r#"{"model":"a \"b\""}"#),
        (r#"{"model":[{"model":"x"}],"a":"\/\u0061"}"#, r#"{"model":"a \"b\"","a":"\/\u0061"}"#),
        // The last one counts, and only one is left.
        (r#"{"model":"x", "a":1, "model" :"y", "b":2}"#, r#"{"a":1, "model" :"a \"b\"", "b":2}"#),
        (r#"{"a":1,"model":"x","model":"y","\u006dodel":"z"}"#, r#"{"a":1,"model":"a \"b\""}"#),
        // Go takes each of these for it.
        (r#"{"a":1,"a":2,"Model" : "x"}"#, r#"{"a":1,"a":2,"model" : "a \"b\""}"#),
        (r#"{"MODEL":"x","model":"y","b":{"Model":1},"mOd\u0045l":["z"], "c":3}"#,
         r#"{"b":{"Model":1},"model":"a \"b\"", "c":3}"#),
        (r#"{"models":1,"model ":2}"#, r#"{"model":"a \"b\"","models":1,"model ":2}"#),
    ] {
        let made = with_model(&Bytes::from(body), model).unwrap();
        assert_eq!(str::from_utf8(&made).unwrap(), expected);
    }
    // What is no text stays too, and so does what is nested deeply.
    let body = b"{\"a\\ud800\":\"\xFF\",\"\xFE\":1,\"model\":\"\xFD\"}";
    let made = with_model(&Bytes::from_static(body), "m").unwrap();
    assert_eq!(&made[..], b"{\"a\\ud800\":\"\xFF\",\"\xFE\":1,\"model\":\"m\"}");
    let deep = "[".repeat(1000) + &"]".repeat(1000);
    let made = with_model(&format!(r#"{{"a":{deep}}}"#).into(), "m").unwrap();
    assert!(made == format!(r#"{{"model":"m","a":{deep}}}"#));
    for body in ["", "[]", "7", "{", r#"{"model":"a"} x"#, r#"{"model":}"#, r#"["model"]"#] {
        assert_eq!(with_model(&Bytes::from(body), "m"), Err(BadBody::NotJson), "{body}");
    }
    // One copy at most, and none if there is nothing to change.
    let body = Bytes::from(format!(r#"{{"model":"m","prompt":"{}"}}"#, "a".repeat(MIB)));
    let (made, peak) = peak_of(|| with_model(&body, "m").unwrap());
    assert!(made == body && peak < 1024, "{peak}");
    let other = Bytes::from_static(br#"{"Model":"m"}"#);
    assert_eq!(&with_model(&other, "m").unwrap()[..], br#"{"model":"m"}"#);
    let (made, peak) = peak_of(|| with_model(&body, "other").unwrap());
    assert!(made.len() == body.len() + 4 && peak < MIB + 1024, "{peak}");
}
