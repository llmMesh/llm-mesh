//! Left out of the fast tests, for they take seconds each.

use super::*;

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
fn sixteen_mib_take_little_more_than_twice_that() {
    all_measured(16, &[(MIB, 6_000), (16 * MIB, 36_000)]);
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
