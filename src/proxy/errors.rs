//! The JSON bodies the proxy writes itself, in the shapes OpenAI clients read.

use serde_json::json;

/// An error in the OpenAI shape.
pub fn error_body(message: &str, kind: &str, code: &str) -> String {
    json!({"error": {"message": message, "type": kind, "code": code}}).to_string()
}

/// The answer to a request for a model that is not served here, with the names that are.
pub fn model_not_found(asked: &str, served: &[String]) -> String {
    let names = if served.is_empty() { "none".into() } else { served.join(", ") };
    json!({"error": {
        "message": format!("The model '{asked}' is not served here. Served: {names}"),
        "type": "invalid_request_error",
        "code": "model_not_found",
        "param": "model",
        "available_models": served,
    }})
    .to_string()
}

/// The answer to a request that names no model while there are several to choose from.
pub fn several_models(served: &[String]) -> String {
    json!({"error": {
        "message": format!("'model' must name one of those served: {}", served.join(", ")),
        "type": "invalid_request_error",
        "code": "model_required",
        "param": "model",
        "available_models": served,
    }})
    .to_string()
}

/// The answer to `GET /v1/models`. `created` is a Unix time in seconds, which clients expect.
pub fn models_list(served: &[String], created: u64) -> String {
    let data: Vec<_> = served
        .iter()
        .map(|name| {
            json!({"id": name, "object": "model", "created": created, "owned_by": "llm-mesh"})
        })
        .collect();
    json!({"object": "list", "data": data}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn parse(body: &str) -> Value {
        serde_json::from_str(body).unwrap()
    }

    fn served() -> Vec<String> {
        vec!["Qwen3.5-2B-Q4_K_M".into()]
    }

    #[test]
    fn the_error_shape_is_openai_s() {
        let body = error_body("No model is loaded", "service_unavailable", "no_model_loaded");
        assert_eq!(
            parse(&body),
            json!({"error": {
                "message": "No model is loaded",
                "type": "service_unavailable",
                "code": "no_model_loaded",
            }})
        );
    }

    #[test]
    fn model_not_found_lists_what_is_served() {
        assert_eq!(
            parse(&model_not_found("gpt-4o", &served())),
            json!({"error": {
                "message": "The model 'gpt-4o' is not served here. Served: Qwen3.5-2B-Q4_K_M",
                "type": "invalid_request_error",
                "code": "model_not_found",
                "param": "model",
                "available_models": ["Qwen3.5-2B-Q4_K_M"],
            }})
        );

        let two = parse(&model_not_found("gpt-4o", &["a".into(), "b".into()]));
        assert_eq!(
            two["error"]["message"],
            "The model 'gpt-4o' is not served here. Served: a, b"
        );

        let none = parse(&model_not_found("gpt-4o", &[]));
        assert_eq!(
            none["error"]["message"],
            "The model 'gpt-4o' is not served here. Served: none"
        );
        assert_eq!(none["error"]["available_models"], json!([]));
    }

    #[test]
    fn several_models_are_listed_to_choose_from() {
        assert_eq!(
            parse(&several_models(&["Four".into(), "nine".into()])),
            json!({"error": {
                "message": "'model' must name one of those served: Four, nine",
                "type": "invalid_request_error",
                "code": "model_required",
                "param": "model",
                "available_models": ["Four", "nine"],
            }})
        );
    }

    #[test]
    fn a_name_with_quotes_is_escaped() {
        let asked = "a \"b\" \\ c\n";
        let body = parse(&model_not_found(asked, &served()));
        let message = body["error"]["message"].as_str().unwrap();
        assert!(message.starts_with(&format!("The model '{asked}' is not")), "{message}");
    }

    #[test]
    fn the_models_list_is_openai_s() {
        assert_eq!(
            parse(&models_list(&served(), 1_798_000_000)),
            json!({"object": "list", "data": [
                {
                    "id": "Qwen3.5-2B-Q4_K_M",
                    "object": "model",
                    "created": 1_798_000_000,
                    "owned_by": "llm-mesh",
                },
            ]})
        );
        assert_eq!(parse(&models_list(&[], 1)), json!({"object": "list", "data": []}));
    }
}
