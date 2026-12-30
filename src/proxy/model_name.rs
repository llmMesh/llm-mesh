//! How model names are compared. Different engines and different people write the same model in
//! different ways; this module keeps the three levels of sameness in one place, separate from who
//! answers. Nothing here knows a model family or uses a pattern engine.

/// How closely two names name the same model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Closeness {
    /// The same name, ignoring letter case and space around it.
    Exact,
    /// The same name but for a last `:<digits only>`, another loaded copy of the same file.
    Near,
    /// The same model after the folders, file suffix and format or quantization parts are ignored.
    Wide,
}

impl Closeness {
    /// The closest has the lowest.
    pub fn rank(self) -> u8 {
        match self {
            Self::Exact => 0,
            Self::Near => 1,
            Self::Wide => 2,
        }
    }
}

/// Whether two names are the same at the exact level: only letter case and outer space differ.
pub fn is_same(one: &str, other: &str) -> bool {
    compared(one) == compared(other)
}

/// Whether two names differ at most by another loaded copy: a last `:<digits only>`.
pub fn is_near(one: &str, other: &str) -> bool {
    near_key(one) == near_key(other)
}

/// Whether two names are the same model at the widest level this app uses.
pub fn is_wide(one: &str, other: &str) -> bool {
    wide_key(one) == wide_key(other)
}

/// The closest level at which two names match, if they match at all.
pub fn closeness(asked: &str, model: &str) -> Option<Closeness> {
    if is_same(asked, model) {
        Some(Closeness::Exact)
    } else if is_near(asked, model) {
        Some(Closeness::Near)
    } else if is_wide(asked, model) {
        Some(Closeness::Wide)
    } else {
        None
    }
}

/// A model's name as it is when names are compared exactly. Where there are many, make this of
/// each once.
pub fn compared(name: &str) -> String {
    name.trim().to_lowercase()
}

/// A name without a last `:<digits only>`. Only digits are a copy number: `qwen3:8b` is a
/// different size, not another copy of `qwen3`.
pub fn near_key(name: &str) -> String {
    without_copy_number(name.trim()).to_lowercase()
}

/// The key by which two engines' names are taken for the same model even when their spellings
/// differ. It is built in the order that keeps distinct models distinct.
pub fn wide_key(name: &str) -> String {
    let lowered = name.trim().to_lowercase();
    // A path before the model name is where the file is kept, not what the model is.
    let tail = lowered.rsplit('/').next().unwrap_or(&lowered);
    let cleaned = without_suffixes(tail);
    // If everything is a format or quantization, or only separators, there is no name left to
    // compare: keep this name itself so that such a name matches only itself, not every model.
    let fallback = || {
        if cleaned.is_empty() {
            lowered.clone()
        } else {
            cleaned.clone()
        }
    };
    let mut parts = parts(&cleaned);
    if parts.is_empty() {
        return fallback();
    }
    // Format and quantization are not part of what model it is, and come one after another.
    loop {
        let Some(last) = parts.last() else { break };
        if is_format_or_quant(last) {
            parts.pop();
            continue;
        }
        if let Some(count) = quant_tail_len(&parts) {
            parts.truncate(parts.len() - count);
            continue;
        }
        break;
    }
    if parts.is_empty() {
        return fallback();
    }
    // Engines write `gemma-3` and `gemma3` alike, but `qwen3-5b` and `qwen-35b` are different
    // models: only a separator between a letter and a following digit is dropped.
    let mut key = String::new();
    for (at, part) in parts.iter().enumerate() {
        if at > 0 {
            let before = parts[at - 1].chars().last();
            let after = part.chars().next();
            let joins = before.is_some_and(char::is_alphabetic)
                && after.is_some_and(|c| c.is_ascii_digit());
            if !joins {
                key.push('-');
            }
        }
        key.push_str(part);
    }
    key
}

/// A trimmed name without a last `:<digits only>`.
fn without_copy_number(name: &str) -> &str {
    let Some((before, digits)) = name.rsplit_once(':') else { return name };
    let is_copy = !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
    if is_copy { before } else { name }
}

/// A name without the endings that say how a file is kept, not what model it is.
fn without_suffixes(mut name: &str) -> String {
    loop {
        let before = name.len();
        if let Some(rest) = name.strip_suffix(".gguf") {
            name = rest;
        } else if let Some(rest) = name.strip_suffix(":latest") {
            name = rest;
        } else {
            // A copy number can follow a file ending, or another copy number.
            let stripped = without_copy_number(name);
            if stripped.len() < name.len() {
                name = stripped;
            }
        }
        if name.len() == before {
            break;
        }
    }
    name.to_string()
}

/// The parts of a name between its separators. All of `-`, `_`, space, `:` and `@` separate the
/// same way, and repeated separators make no empty part.
fn parts(name: &str) -> Vec<&str> {
    name.split(|c: char| matches!(c, '-' | '_' | ':' | '@') || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .collect()
}

/// Whether a whole part is a format or a quantization. Sizes such as `8b`, `30b`, `a3b` and
/// version numbers such as `v0.3` are no quantization, so they stay in the name.
fn is_format_or_quant(part: &str) -> bool {
    if matches!(part, "gguf" | "mlx" | "awq" | "gptq" | "exl2" | "safetensors" | "onnx") {
        return true;
    }
    if let Some(digits) = part.strip_suffix("bit") {
        return !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
    }
    if let Some(digits) = part.strip_prefix("int").or_else(|| part.strip_prefix("uint")) {
        return !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
    }
    for prefix in ["float", "fp", "bf", "f"] {
        if let Some(digits) = part.strip_prefix(prefix)
            && !digits.is_empty()
            && digits.bytes().all(|byte| byte.is_ascii_digit())
        {
            return true;
        }
    }
    // `q4`, `q8`, `iq4`, `tq2` and the like. The prefix needs digits right after it, which keeps
    // names like `qwen3` and `q4.5` out.
    for prefix in ["iq", "tq", "q"] {
        if let Some(rest) = part.strip_prefix(prefix) {
            let digits = rest.bytes().take_while(|byte| byte.is_ascii_digit()).count();
            if digits > 0 && rest[digits..].bytes().all(|byte| byte.is_ascii_alphabetic()) {
                return true;
            }
            break;
        }
    }
    false
}

/// A quantization core such as `q4`, `q8`, `iq4`, for a quantization split by separators.
fn is_quant_core(part: &str) -> bool {
    for prefix in ["iq", "tq", "q"] {
        if let Some(rest) = part.strip_prefix(prefix) {
            return !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit());
        }
    }
    false
}

/// A piece that can follow a quantization core, such as the `k` and `m` of `q4_k_m` or the `xs`
/// of `iq4_xs`. Kept narrow so that a following name part like `it` is not taken for one.
fn is_quant_piece(part: &str) -> bool {
    matches!(
        part,
        "k" | "s" | "m" | "l" | "xl" | "xs" | "xxs" | "nl" | "0" | "1" | "2" | "3" | "4" | "5"
            | "6" | "7" | "8" | "9"
    )
}

/// How many parts at the end make one quantization with its pieces, as `q4_k_m` or `ud-iq4_xs`.
fn quant_tail_len(parts: &[&str]) -> Option<usize> {
    let end = parts.len();
    // A quantization and its pieces are a few parts at most, so only the end is looked at.
    for core in (end.saturating_sub(4)..end).rev() {
        if !is_quant_core(parts[core]) {
            continue;
        }
        let tail = &parts[core + 1..];
        if tail.len() > 3 || !tail.iter().all(|part| is_quant_piece(part)) {
            continue;
        }
        let mut start = core;
        if start > 0 && parts[start - 1] == "ud" {
            start -= 1;
        }
        return Some(end - start);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pair is the same model at the wide level, whichever order it is written in.
    #[test]
    fn the_same_model_written_in_different_engines_names() {
        let same = [
            ("gemma-3-27b", "google/gemma-3-27b"),
            ("gemma-3-27b", "gemma-3-27b:2"),
            ("gemma-3-27b", "gemma3:27b"),
            ("gemma-3-27b", "gemma-3-27b-Q4_K_M"),
            ("gemma-3-27b", "gemma-3-27b@q4_k_m"),
            ("gemma-3-27b", "lmstudio-community/gemma-3-27b-GGUF"),
            ("qwen3", "qwen3:latest"),
            ("Qwen3-30B-A3B", "qwen/qwen3-30b-a3b"),
            ("Qwen3-30B-A3B", "qwen3:30b-a3b"),
            ("Qwen3-30B-A3B", "qwen3-30b-a3b@ud-q4_k_xl"),
            ("qwen3", "QWEN3 "),
            (" Modèle-É ", "modèle-é"),
        ];
        for (one, other) in same {
            assert!(is_wide(one, other), "{one:?} and {other:?}");
            assert_eq!(is_wide(one, other), is_wide(other, one), "{one:?} {other:?}");
        }
        assert_eq!(wide_key("gemma-3-27b"), "gemma3-27b");
        assert_eq!(wide_key("lmstudio-community/gemma-3-27b-GGUF"), "gemma3-27b");
        assert_eq!(wide_key("Qwen3-30B-A3B"), "qwen3-30b-a3b");
        assert_eq!(wide_key("gemma-3-27b-Q4_K_M.gguf"), "gemma3-27b");
        assert_eq!(wide_key("gemma-3-27b:latest"), "gemma3-27b");
        assert_eq!(wide_key("gemma-3-27b:2"), "gemma3-27b");
        assert_eq!(wide_key("gemma-3-27b-8bit-awq"), "gemma3-27b");
        assert_eq!(wide_key("gemma-3-27b-BF16-GGUF"), "gemma3-27b");
        assert_eq!(wide_key("gemma-3-27b-UD-Q4_K_XL"), "gemma3-27b");
    }

    /// These differ even at the widest level, whichever order they are compared in.
    #[test]
    fn different_models_and_parts_stay_different() {
        let different = [
            ("gemma", "gemma-3-27b"),
            ("qwen3", "qwen3-8b"),
            ("qwen3-8b", "qwen3-14b"),
            ("qwen3-8b", "qwen3.5-8b"),
            ("qwen-35b", "qwen3-5b"),
            ("qwen3-30b", "qwen3-30b-a3b"),
            ("gemma-3-27b", "gemma-3-27b-it"),
            ("gemma-3-27b", "gemma-3-27b-instruct"),
            ("gemma-3-27b", "gemma-3-27b-coder"),
            ("gemma-3-27b", "gemma-3-27b-vl"),
            ("gemma-3-27b", "gemma-3-27b-thinking"),
            ("gemma-3-27b", "gemma-3-27b-distill"),
            ("model-v0.2", "model-v0.3"),
            ("qwen3:8b", "qwen3"),
            ("gemma-3-27b", "gemma-3-27b:3:27b"),
        ];
        for (one, other) in different {
            assert!(!is_wide(one, other), "{one:?} and {other:?}");
            assert_eq!(is_wide(one, other), is_wide(other, one), "{one:?} {other:?}");
        }
        assert_eq!(wide_key("v0.3"), "v0.3");
        assert_eq!(wide_key("qwen3-30b-a3b"), "qwen3-30b-a3b");
    }

    /// Near is the exact name with another loaded copy's number taken off, and no wider.
    #[test]
    fn a_trailing_copy_number_is_near_only() {
        for (one, other) in [
            ("gemma-3-27b", "gemma-3-27b:2"),
            ("gemma-3-27b:2", "gemma-3-27b:3"),
            ("Gemma-3-27B ", "gemma-3-27b:12"),
        ] {
            assert!(!is_same(one, other), "{one:?} {other:?}");
            assert!(is_near(one, other), "{one:?} {other:?}");
            assert!(is_near(other, one), "{one:?} {other:?}");
            assert_eq!(closeness(one, other), Some(Closeness::Near), "{one:?} {other:?}");
            assert_eq!(closeness(other, one), Some(Closeness::Near), "{one:?} {other:?}");
        }
        for (one, other) in [
            ("gemma-3-27b", "gemma3:27b"),
            ("Qwen3-30B-A3B", "qwen/qwen3-30b-a3b"),
            ("qwen3:8b", "qwen3"),
        ] {
            assert!(!is_near(one, other), "{one:?} {other:?}");
            assert_eq!(closeness(one, other), closeness(other, one), "{one:?} {other:?}");
        }
        assert_eq!(closeness("gemma-3-27b", "gemma3:27b"), Some(Closeness::Wide));
        assert!(is_same(" gemma-3-27B ", "GEMMA-3-27b"));
        assert_eq!(closeness(" gemma-3-27B ", "GEMMA-3-27b"), Some(Closeness::Exact));
    }

    /// Names that are all separators or all quantization do not become a wild card.
    #[test]
    fn odd_names_match_only_themselves() {
        let long = "x".repeat(10_000);
        let odd: [&str; 16] = [
            "", "   ", "-", "---", "___", "@", ":", "a/", "q4_k_m", "Q8_0", "q4_k_m:2", "é", "模型",
            "---q4_k_m---", &long, "م",
        ];
        for one in odd {
            for other in odd {
                assert_eq!(is_same(one, other), is_same(other, one), "{one:?} {other:?}");
                assert_eq!(is_near(one, other), is_near(other, one), "{one:?} {other:?}");
                assert_eq!(is_wide(one, other), is_wide(other, one), "{one:?} {other:?}");
            }
        }
        assert!(is_same("", "   "));
        assert!(!is_wide("q4_k_m", "gemma-3-27b"));
        assert!(!is_wide("q4_k_m", "q8_0"));
        assert!(!is_wide("---", "___"));
        assert!(!is_wide("---", "gemma-3-27b"));
        assert!(!is_wide("a/", "gemma-3-27b"));
        assert!(!is_wide("a/", ""));
        assert!(is_wide("q4_k_m", "Q4_K_M"));
        assert!(is_wide("模型-3B", "模型3b"));
        assert!(!is_wide(&long, &"y".repeat(10_000)));
    }
}
