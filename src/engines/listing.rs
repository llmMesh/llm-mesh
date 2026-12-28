//! What an engine has, read from its answers. None of it is trusted: the answers are read where
//! they lie, and what is not as expected counts as not said.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::value::RawValue;

use crate::names::{is_blank, is_unfit};

/// The longest name of a model, in characters.
const NAME_LIMIT: usize = 255;
/// So many models of one engine are read, the first ones. The rest is as if it was not there: each
/// is copied at every round.
const MODEL_LIMIT: usize = 1000;
/// How the name of a model file ends.
const MODEL_FILE: &str = ".gguf";
/// How the names of Ollama's online models end.
const ONLINE: &str = "cloud";
/// Whose Jan says that the models of paid services are.
const REMOTE: &str = "remote";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    LlamaCpp,
    Ollama,
    LmStudio,
    Vllm,
    Other,
}

/// Whether a model is ready to answer, so that asking it changes nothing in the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loaded {
    Yes,
    No,
    /// The engine does not say.
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    /// What the engine calls it, and is asked by. It can hold the path of a file.
    pub id: String,
    /// What people and other machines call it.
    pub name: String,
    pub loaded: Loaded,
    pub is_embedding: bool,
}

impl Listed {
    /// Whether the user's networks may have it.
    pub fn is_offered(&self) -> bool {
        self.loaded == Loaded::Yes && !self.is_embedding
    }
}

/// What an engine has answered.
pub struct Answers<'a> {
    /// To `/v1/models`.
    pub models: &'a [u8],
    /// Its `Server` header.
    pub server: Option<&'a str>,
    /// There if it has told a version as Ollama does.
    pub ollama: Option<Ollama<'a>>,
    /// To `/api/v1/models`, whatever that was.
    pub lm_studio: Option<&'a [u8]>,
}

pub struct Ollama<'a> {
    /// To `/api/tags`.
    pub tags: &'a [u8],
    /// To `/api/ps`.
    pub running: &'a [u8],
}

/// What answers, and the models that can be used, in its order. `None`: it is no engine, or an
/// Ollama that has not said which of its models are online. An online model is left out, also where
/// it is listed a second time as if it was here.
pub fn read_listing(answers: &Answers) -> Option<(Kind, Vec<Listed>)> {
    let entries = object::<Models>(whole(answers.models)?)?.data;
    let entries = items(entries?)?.into_iter().take(MODEL_LIMIT);
    let entries = entries.map(|entry| object(entry.get()));
    let entries = entries.collect::<Option<Vec<Entry>>>()?;
    let remote = entries.iter().filter(|entry| is_remote(entry));
    let remote: HashSet<_> = remote.map(|entry| entry.id.clone()).collect();
    let (kind, mut models) = of_its_kind(entries, answers)?;
    models.retain(|model| !remote.contains(&*model.id));
    Some((kind, models))
}

fn of_its_kind(entries: Vec<Entry>, answers: &Answers) -> Option<(Kind, Vec<Listed>)> {
    if answers.server == Some("llama.cpp") {
        // One model is the one that it was started with. Of several it says which are loaded.
        let is_loaded = entries.len() == 1;
        return Some((Kind::LlamaCpp, by_status(entries, is_loaded)));
    }
    if let Some(ollama) = &answers.ollama {
        return Some((Kind::Ollama, of_ollama(entries, ollama)?));
    }
    if let Some(known) = answers.lm_studio.and_then(known_to_lm_studio) {
        return Some((Kind::LmStudio, of_lm_studio(entries, &known)));
    }
    let is_vllm = |entry: &Entry| entry.owned_by.and_then(text).as_deref() == Some("vllm");
    if !entries.is_empty() && entries.iter().all(is_vllm) {
        return Some((Kind::Vllm, by_status(entries, true)));
    }
    // Some list all that is installed, as GPT4All does, and load what a request names. So even a
    // single model may be one that is not loaded.
    Some((Kind::Other, by_status(entries, false)))
}

/// Whether the engine only passes requests for this model on to a service.
fn is_remote(entry: &Entry) -> bool {
    let owner = entry.owned_by.and_then(text);
    owner.is_some_and(|owner| owner.eq_ignore_ascii_case(REMOTE))
}

/// `is_all_loaded`: the engine is known to list only what it has loaded. What it says itself of a
/// model comes first.
fn by_status(entries: Vec<Entry>, is_all_loaded: bool) -> Vec<Listed> {
    let unsaid = if is_all_loaded { Loaded::Yes } else { Loaded::Unknown };
    let listed = entries.into_iter().filter_map(|entry| {
        let loaded = entry.status.map_or(unsaid, loaded_by);
        usable(entry, loaded, false)
    });
    listed.collect()
}

/// What a model's `status` says, which is an object with a text `value`.
fn loaded_by(status: &RawValue) -> Loaded {
    let value = object::<Status>(status.get()).and_then(|status| status.value);
    match value.and_then(text).as_deref() {
        Some("loaded") => Loaded::Yes,
        Some(_) => Loaded::No,
        None => Loaded::Unknown,
    }
}

/// A model that the tags do not have is left out: nobody has said that it is not online.
fn of_ollama(entries: Vec<Entry>, answers: &Ollama) -> Option<Vec<Listed>> {
    let (mut here, mut online) = (HashSet::new(), HashSet::new());
    for tag in ollama_models(answers.tags)? {
        let is_online = [tag.remote_host, tag.remote_model].into_iter().flatten().any(is_set);
        let models = if is_online { &mut online } else { &mut here };
        models.extend([tag.name, tag.model].into_iter().flatten().filter_map(text));
    }
    let running = ollama_models(answers.running)?;
    let running = running.into_iter().flat_map(|model| [model.name, model.model]);
    let running: HashSet<_> = running.flatten().filter_map(text).collect();

    let entries = entries.into_iter();
    let entries = entries.filter(|entry| here.contains(&entry.id) && !online.contains(&entry.id));
    let listed = entries.filter_map(|entry| {
        let loaded = if running.contains(&entry.id) { Loaded::Yes } else { Loaded::No };
        usable(entry, loaded, false)
    });
    Some(listed.collect())
}

/// The models in one of Ollama's own lists, without those that are none; `None` if it is no list.
fn ollama_models(answer: &[u8]) -> Option<Vec<OllamaModel<'_>>> {
    let models = items(object::<OwnList>(whole(answer)?)?.models?)?;
    Some(models.into_iter().filter_map(|model| object(model.get())).collect())
}

/// Whether a field has something in it.
fn is_set(field: &RawValue) -> bool {
    text(field).is_none_or(|text| !text.is_empty())
}

/// What LM Studio says of the models that it knows, by the names that it takes in requests: whether
/// each is loaded, and whether it is for embeddings. `None` if this is not such an answer.
fn known_to_lm_studio(answer: &[u8]) -> Option<HashMap<Cow<'_, str>, (Loaded, bool)>> {
    let models = items(object::<OwnList>(whole(answer)?)?.models?)?;
    let is_empty = models.is_empty();
    let (mut known, mut keys) = (HashMap::new(), Vec::new());
    for model in models {
        let Some(model) = object::<LmStudioModel>(model.get()) else { continue };
        let Some(key) = model.key.and_then(text) else { continue };
        let kind = model.kind.and_then(text);
        let is_embedding = kind.as_deref() == Some("embedding");
        // One of another kind does not generate text, so nothing is promised of it.
        let is_known = is_embedding || kind.as_deref() == Some("llm");
        let said = |loaded| (if is_known { loaded } else { Loaded::Unknown }, is_embedding);
        for instance in model.loaded_instances.and_then(items).unwrap_or_default() {
            let id = object::<Instance>(instance.get()).and_then(|instance| instance.id);
            if let Some(id) = id.and_then(text) {
                known.entry(id).or_insert(said(Loaded::Yes));
            }
        }
        keys.push((key, said(Loaded::No)));
    }
    if keys.is_empty() && !is_empty {
        return None;
    }
    // A key is loaded only if an instance has it for its name. Asking for it while the instance has
    // another could load the model a second time.
    for (key, said) in keys {
        known.entry(key).or_insert(said);
    }
    Some(known)
}

fn of_lm_studio(
    entries: Vec<Entry>,
    known: &HashMap<Cow<'_, str>, (Loaded, bool)>,
) -> Vec<Listed> {
    let listed = entries.into_iter().filter_map(|entry| {
        let said = known.get(&entry.id).copied();
        let (loaded, is_embedding) = said.unwrap_or((Loaded::Unknown, false));
        usable(entry, loaded, is_embedding)
    });
    listed.collect()
}

/// The model of an entry; `None` if it is online, or its name cannot be shown and asked for.
fn usable(entry: Entry, loaded: Loaded, is_embedding: bool) -> Option<Listed> {
    let loaded = if makes_no_text(&entry) { Loaded::Unknown } else { loaded };
    let id = entry.id;
    let name = name_of(&id);
    let is_unusable = id.chars().any(is_unfit)
        || is_blank(name.chars())
        || name.chars().nth(NAME_LIMIT).is_some()
        || without_end(name.trim_end(), ONLINE).is_some();
    if is_unusable {
        return None;
    }
    Some(Listed { name: name.into(), id: id.into(), loaded, is_embedding })
}

/// Whether the engine says that something else than text comes out of it, as PolyStrata does of its
/// model for pictures.
fn makes_no_text(entry: &Entry) -> bool {
    let architecture = entry.architecture.and_then(|value| object::<Architecture>(value.get()));
    let made = architecture.and_then(|architecture| architecture.output_modalities);
    let made = made.and_then(items);
    made.is_some_and(|made| !made.into_iter().any(|one| text(one).as_deref() == Some("text")))
}

/// The id, or of a path its last part: the folders before it are nobody's business. A name with an
/// owner before it, as in `openai/gpt-oss-20b`, is no path.
fn name_of(id: &str) -> &str {
    let file = without_end(id, MODEL_FILE);
    let is_path = file.is_some()
        || id.starts_with(['/', '~', '.'])
        || id.contains('\\')
        || id.get(1..3) == Some(":/"); // after the letter of a drive
    if !is_path {
        return id;
    }
    let path = file.unwrap_or_else(|| id.trim_end_matches(['/', '\\']));
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// `text` without `end`, if it ends in it, in whatever letter case.
fn without_end<'a>(text: &'a str, end: &str) -> Option<&'a str> {
    let (start, found) = text.split_at_checked(text.len().checked_sub(end.len())?)?;
    found.eq_ignore_ascii_case(end).then_some(start)
}

/// The answer to `/v1/models`.
#[derive(Deserialize)]
struct Models<'a> {
    #[serde(borrow)]
    data: Option<&'a RawValue>,
}

/// One model in it.
#[derive(Deserialize)]
struct Entry<'a> {
    #[serde(borrow)]
    id: Cow<'a, str>,
    #[serde(borrow)]
    owned_by: Option<&'a RawValue>,
    #[serde(borrow)]
    status: Option<&'a RawValue>,
    #[serde(borrow)]
    architecture: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Status<'a> {
    #[serde(borrow)]
    value: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Architecture<'a> {
    #[serde(borrow)]
    output_modalities: Option<&'a RawValue>,
}

/// A list of an engine's own API, of Ollama as of LM Studio.
#[derive(Deserialize)]
struct OwnList<'a> {
    #[serde(borrow)]
    models: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct OllamaModel<'a> {
    #[serde(borrow)]
    name: Option<&'a RawValue>,
    #[serde(borrow)]
    model: Option<&'a RawValue>,
    #[serde(borrow)]
    remote_host: Option<&'a RawValue>,
    #[serde(borrow)]
    remote_model: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct LmStudioModel<'a> {
    #[serde(borrow)]
    key: Option<&'a RawValue>,
    #[serde(borrow, rename = "type")]
    kind: Option<&'a RawValue>,
    #[serde(borrow)]
    loaded_instances: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Instance<'a> {
    #[serde(borrow)]
    id: Option<&'a RawValue>,
}

/// A text without its escapes: a part of the answer if it has none.
#[derive(Deserialize)]
struct Text<'a>(#[serde(borrow)] Cow<'a, str>);

/// The text that a value is, if it is one.
fn text(value: &RawValue) -> Option<Cow<'_, str>> {
    serde_json::from_str(value.get()).ok().map(|Text(text)| text)
}

/// The items of the list that a value is, if it is one.
fn items(value: &RawValue) -> Option<Vec<&RawValue>> {
    serde_json::from_str(value.get()).ok()
}

/// The object that `json` is, if it is one: serde takes a list for one too.
fn object<'a, T: Deserialize<'a>>(json: &'a str) -> Option<T> {
    json.starts_with('{').then(|| serde_json::from_str(json).ok()).flatten()
}

/// The JSON of a whole answer, without the space before it.
fn whole(answer: &[u8]) -> Option<&str> {
    str::from_utf8(answer).ok().map(str::trim_ascii_start)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::Loaded::{No, Unknown, Yes};
    use super::*;
    use crate::proxy::tests::memory::peak_of;

    /// An answer to `/v1/models` with these ids.
    fn models(ids: &[&str]) -> String {
        let entries: Vec<_> = ids.iter().map(|id| json!({"id": id, "object": "model"})).collect();
        json!({"object": "list", "data": entries}).to_string()
    }

    /// What is read when there is no more than the answer to `/v1/models` and the header.
    fn plain(models: &str, server: Option<&str>) -> Option<(Kind, Vec<Listed>)> {
        let models = models.as_bytes();
        read_listing(&Answers { models, server, ollama: None, lm_studio: None })
    }

    fn of_ollama(models: &str, tags: &str, running: &str) -> Option<(Kind, Vec<Listed>)> {
        let ollama = Some(Ollama { tags: tags.as_bytes(), running: running.as_bytes() });
        // The other questions get an answer too, but not one of theirs.
        let lm_studio = Some(&b"404 page not found"[..]);
        read_listing(&Answers { models: models.as_bytes(), server: None, ollama, lm_studio })
    }

    fn of_lm_studio(models: &str, own: &str) -> Option<(Kind, Vec<Listed>)> {
        let lm_studio = Some(own.as_bytes());
        let models = models.as_bytes();
        read_listing(&Answers { models, server: None, ollama: None, lm_studio })
    }

    /// The kind, and of each model its name and whether it is loaded.
    #[track_caller]
    fn short(read: &Option<(Kind, Vec<Listed>)>) -> (Kind, Vec<(&str, Loaded)>) {
        let (kind, models) = read.as_ref().expect("an engine");
        (*kind, models.iter().map(|model| (&*model.name, model.loaded)).collect())
    }

    /// The name that a model with this id has, if it is not left out.
    fn name(id: &str) -> Option<String> {
        let (_, mut listed) = plain(&models(&[id]), None).expect("an engine");
        assert!(listed.iter().all(|model| model.id == id), "it is asked by its own id");
        listed.pop().map(|model| model.name)
    }

    #[test]
    fn a_llama_server_has_its_model_loaded_and_names_it_by_its_file() {
        let models =
            r#"{"object":"list","data":[{"id":"E:\\m\\Qwen3.5-2B-Q4_K_M.gguf","object":"model"}]}"#;
        let model = Listed {
            id: r"E:\m\Qwen3.5-2B-Q4_K_M.gguf".into(),
            name: "Qwen3.5-2B-Q4_K_M".into(),
            loaded: Yes,
            is_embedding: false,
        };
        assert!(model.is_offered());
        assert_eq!(plain(models, Some("llama.cpp")), Some((Kind::LlamaCpp, vec![model])));
    }

    /// Every one is copied at each round, and into each snapshot.
    #[test]
    fn of_a_huge_list_the_first_1000_models_are_read() {
        let ids: Vec<_> = (0..1001).map(|number| format!("m{number}")).collect();
        let ids: Vec<_> = ids.iter().map(String::as_str).collect();
        for (count, read) in [(999, 999), (1000, 1000), (1001, 1000)] {
            let (_, listed) = plain(&models(&ids[..count]), None).expect("an engine");
            assert!(listed.iter().map(|model| &*model.name).eq(ids[..read].iter().copied()));
        }
    }

    #[test]
    fn the_name_of_a_model_holds_no_folder_of_the_user() {
        for (id, expected) in [
            ("/home/anna/m/Qwen 2B.gguf", "Qwen 2B"),
            ("C:/Users/anna/Qwen.GGUF", "Qwen"),
            (r"\\nas\models\Qwen.gguf", "Qwen"),
            ("models/Qwen.gguf", "Qwen"),
            ("Qwen.gguf", "Qwen"),
            // The folder of a model, as vLLM names it.
            ("/home/anna/Qwen3-8B", "Qwen3-8B"),
            ("/home/anna/Qwen3-8B/", "Qwen3-8B"),
            ("~/m/Qwen3-8B", "Qwen3-8B"),
            ("../Qwen3-8B", "Qwen3-8B"),
            ("C:/m/Qwen3-8B", "Qwen3-8B"),
            (r"m\Qwen3-8B", "Qwen3-8B"),
            // No paths.
            ("openai/gpt-oss-20b", "openai/gpt-oss-20b"),
            ("hf.co/unsloth/Qwen3-GGUF:Q4_K_M", "hf.co/unsloth/Qwen3-GGUF:Q4_K_M"),
            ("qwen3:8b", "qwen3:8b"),
            ("é", "é"),
        ] {
            assert_eq!(name(id).as_deref(), Some(expected), "of {id:?}");
        }
    }

    #[test]
    fn a_model_that_nobody_could_ask_for_is_left_out() {
        let (longest, folders) = ("é".repeat(255), format!("/{}/a.gguf", "m".repeat(300)));
        assert_eq!(name(&longest), Some(longest.clone()));
        assert_eq!(name(&folders).as_deref(), Some("a"), "only the name has to be short");
        let too_long = longest + "é";
        for id in [
            "", " ", "\u{200B}", "a\nb", "a\0", "a\u{202E}b", "a\u{2028}", "/m\n/a.gguf", "/",
            "/m/.gguf", ".gguf", &too_long,
        ] {
            assert_eq!(name(id), None, "{id:?}");
        }
        // The others stay.
        let read = plain(&models(&["", "a", "b\n", "c"]), None);
        assert_eq!(short(&read), (Kind::Other, vec![("a", Unknown), ("c", Unknown)]));
    }

    #[test]
    fn a_model_whose_name_ends_in_cloud_is_left_out_of_every_kind() {
        let ids = ["x:cloud", "x-cloud", "x:31b-Cloud", "CLOUD", "x:cloud ", "/m/x-cloud.gguf"];
        for id in ids {
            assert_eq!(name(id), None, "{id:?}");
            for server in [None, Some("llama.cpp")] {
                let read = plain(&models(&[id, "here"]), server).unwrap().1;
                assert_eq!(read.len(), 1, "{id:?}");
            }
            let own = json!({"models": [{"key": id, "loaded_instances": [{"id": id}]}]});
            let read = of_lm_studio(&models(&[id]), &own.to_string());
            assert_eq!(read, Some((Kind::LmStudio, vec![])), "{id:?}");
            let vllm = json!({"data": [{"id": id, "owned_by": "vllm"}]}).to_string();
            assert_eq!(plain(&vllm, None), Some((Kind::Vllm, vec![])), "{id:?}");
            // Even if Ollama does not mark it.
            let tags = json!({"models": [{"name": id, "model": id}]}).to_string();
            let read = of_ollama(&models(&[id]), &tags, &tags);
            assert_eq!(read, Some((Kind::Ollama, vec![])), "{id:?}");
        }
        for id in ["cloudy", "cloud:8b", "cloud/x", "clou", "é"] {
            assert_eq!(name(id).as_deref(), Some(id));
        }
    }

    #[test]
    fn an_ollama_has_loaded_what_runs_and_its_online_models_are_gone() {
        let tags = r#"{"models":[
            {"name":"qwen3:8b","model":"qwen3:8b"},
            {"name":"gemma4:31b","model":"gemma4:31b","remote_host":"","remote_model":null},
            {"name":"kimi:cloud","model":"kimi:cloud","remote_host":"https://ollama.com"},
            {"name":"mine","model":"mine","remote_host":"https://ollama.com"},
            {"name":"other","model":"other","remote_model":"kimi"},
            {"name":"odd","model":"odd","remote_host":["https://ollama.com"]},
            7
        ]}"#;
        let running = r#"{"models":[{"name":"qwen3:8b","model":"qwen3:8b"},{"name":"mine"}]}"#;
        // The last one came after the tags were asked for: nobody has said that it is not online.
        let ids = ["qwen3:8b", "gemma4:31b", "kimi:cloud", "mine", "other", "odd", "new"];
        let read = of_ollama(&models(&ids), tags, running);
        assert_eq!(short(&read), (Kind::Ollama, vec![("qwen3:8b", Yes), ("gemma4:31b", No)]));
        // One model is not taken for loaded here.
        let read = of_ollama(&models(&["qwen3:8b"]), tags, r#"{"models":[]}"#);
        assert_eq!(short(&read), (Kind::Ollama, vec![("qwen3:8b", No)]));
        // Said twice, once to be online.
        let twice = r#"{"models":[{"name":"a","remote_host":"h"},{"name":"a"}]}"#;
        assert_eq!(of_ollama(&models(&["a"]), twice, twice), Some((Kind::Ollama, vec![])));
    }

    #[test]
    fn an_ollama_that_does_not_say_what_is_online_or_runs_is_not_used() {
        let (models, good) = (models(&["a"]), r#"{"models":[{"name":"a","model":"a"}]}"#);
        assert_eq!(short(&of_ollama(&models, good, good)), (Kind::Ollama, vec![("a", Yes)]));
        for bad in [
            "",
            "404 page not found",
            r#"{"error":"not now"}"#,
            r#"{"models":null}"#,
            r#"{"models":{}}"#,
            r#"[[{"name":"a"}]]"#,
            r#"{"models":[{"name":"a"}"#,
        ] {
            assert_eq!(of_ollama(&models, bad, good), None, "tags {bad:?}");
            assert_eq!(of_ollama(&models, good, bad), None, "running {bad:?}");
        }
    }

    #[test]
    fn lm_studio_says_what_is_loaded_and_what_is_for_embeddings() {
        let own = r#"{"models":[
            {"type":"llm","key":"a","loaded_instances":[{"id":"a"}]},
            {"type":"embedding","key":"e","loaded_instances":[]},
            {"type":"embedding","key":"f","loaded_instances":[{"id":"f"}]},
            {"type":"llm","key":"b","loaded_instances":[]},
            {"type":"decision","key":"g","loaded_instances":[{"id":"g"}]},
            {"type":"decision","key":"h","loaded_instances":[]},
            {"key":"i","loaded_instances":[{"id":"i"}]},
            {"type":"llm"}
        ]}"#;
        let read = of_lm_studio(&models(&["a", "e", "f", "b", "g", "h", "i", "d"]), own);
        let expected = vec![
            ("a", Yes),
            ("e", No),
            ("f", Yes),
            ("b", No),
            ("g", Unknown),
            ("h", Unknown),
            ("i", Unknown),
            ("d", Unknown),
        ];
        assert_eq!(short(&read), (Kind::LmStudio, expected));
        let read = read.unwrap().1;
        let embeddings = read.iter().filter(|model| model.is_embedding);
        assert_eq!(embeddings.map(|model| &*model.name).collect::<Vec<_>>(), ["e", "f"]);
        let offered = read.iter().filter(|model| model.is_offered());
        assert_eq!(offered.map(|model| &*model.name).collect::<Vec<_>>(), ["a"]);

        // Nothing said of the only model does not make it one that is loaded.
        let read = of_lm_studio(&models(&["a"]), r#"{"models":[]}"#);
        assert_eq!(short(&read), (Kind::LmStudio, vec![("a", Unknown)]));
    }

    /// Asked for by its key, a model that is loaded under another name could be loaded again.
    #[test]
    fn lm_studio_has_loaded_a_model_under_the_names_of_its_instances() {
        let own = r#"{"models":[
            {"type":"llm","key":"a","loaded_instances":[{"id":"mine"},{"id":"a:2"},{},7]},
            {"type":"llm","key":"b","loaded_instances":[{"id":"c"}]},
            {"type":"llm","key":"c","loaded_instances":[]},
            {"type":"embedding","key":"e","loaded_instances":[{"id":"d"}]},
            {"type":"llm","key":"d"}
        ]}"#;
        let read = of_lm_studio(&models(&["a", "mine", "a:2", "b", "c", "d", "e"]), own);
        let expected = vec![
            ("a", No),
            ("mine", Yes),
            ("a:2", Yes),
            ("b", No),
            ("c", Yes),
            ("d", Yes),
            ("e", No),
        ];
        assert_eq!(short(&read), (Kind::LmStudio, expected));
        let offered = read.as_ref().unwrap().1.iter().filter(|model| model.is_offered());
        assert_eq!(offered.map(|model| &*model.name).collect::<Vec<_>>(), ["mine", "a:2", "c"]);
    }

    #[test]
    fn an_answer_to_lm_studio_s_question_that_is_none_makes_no_lm_studio() {
        for own in [
            "",
            r#"{"error":"Unexpected endpoint or method. (GET /api/v1/models)"}"#,
            r#"{"models":[{"name":"a"}]}"#,
            r#"{"models":"a"}"#,
            r#"[[{"key":"a","loaded_instances":[]}]]"#,
        ] {
            let read = of_lm_studio(&models(&["a"]), own);
            assert_eq!(short(&read), (Kind::Other, vec![("a", Unknown)]), "{own}");
        }
    }

    #[test]
    fn a_status_is_believed() {
        let one = r#"{"object":"list","data":[
            {"id":"q","object":"model","status":{"value":"unloaded"}}
        ]}"#;
        assert_eq!(short(&plain(one, None)), (Kind::Other, vec![("q", No)]));
        let status = |value: Value| json!({"value": value, "args": []});
        let models = json!({"data": [
            {"id": "a", "status": status(json!("loaded"))},
            {"id": "b", "status": status(json!("loading"))},
            {"id": "c", "status": status(json!(true))},
            {"id": "d", "status": status(json!(null))},
            {"id": "e", "status": "loaded"},
        ]});
        let expected = vec![("a", Yes), ("b", No), ("c", Unknown), ("d", Unknown), ("e", Unknown)];
        for (server, kind) in [(None, Kind::Other), (Some("llama.cpp"), Kind::LlamaCpp)] {
            assert_eq!(short(&plain(&models.to_string(), server)), (kind, expected.clone()));
        }
    }

    #[test]
    fn a_status_that_cannot_be_read_is_not_taken_for_loaded() {
        for status in [
            json!("unloaded"),
            json!("loaded"),
            json!({}),
            json!({"state": "unloaded"}),
            json!({"value": null}),
            json!({"value": true}),
            json!([{"value": "loaded"}]),
            json!(false),
        ] {
            for owner in ["me", "vllm"] {
                let entry = json!({"id": "a", "owned_by": owner, "status": status});
                let read = plain(&json!({"data": [entry]}).to_string(), None);
                assert_eq!(short(&read).1, [("a", Unknown)], "{owner} {status}");
            }
        }
        // This says nothing, so the header does.
        for (server, loaded) in [(None, Unknown), (Some("llama.cpp"), Yes)] {
            let read = plain(r#"{"data":[{"id":"a","status":null}]}"#, server);
            assert_eq!(short(&read).1, [("a", loaded)], "{server:?}");
        }
    }

    /// PolyStrata lists its model for pictures so, beside the one for text.
    #[test]
    fn a_model_that_makes_no_text_is_not_offered() {
        let read_with = |architecture: Value| {
            let status = json!({"value": "loaded"});
            let entry = json!({"id": "a", "status": status, "architecture": architecture});
            plain(&json!({"data": [entry]}).to_string(), None).unwrap().1.remove(0).loaded
        };
        for modalities in [json!(["image"]), json!([]), json!([7])] {
            let loaded = read_with(json!({"output_modalities": modalities}));
            assert_eq!(loaded, Unknown, "{modalities}");
        }
        for architecture in [
            json!({"input_modalities": ["image"], "output_modalities": ["text"]}),
            json!({"output_modalities": ["image", "text"]}),
            json!({"output_modalities": null}),
            json!({"output_modalities": "image"}),
            json!({}),
            json!("llama"),
            json!(null),
        ] {
            assert_eq!(read_with(architecture.clone()), Yes, "{architecture}");
        }
    }

    #[test]
    fn vllm_lists_only_what_it_has_loaded() {
        let models = |owners: [&str; 2]| {
            let [a, b] = owners.map(|owner| json!(owner));
            json!({"data": [{"id": "a", "owned_by": a}, {"id": "b", "owned_by": b}]}).to_string()
        };
        let read = plain(&models(["vllm", "vllm"]), Some("uvicorn"));
        assert_eq!(short(&read), (Kind::Vllm, vec![("a", Yes), ("b", Yes)]));
        // Something that stands before several engines.
        let read = plain(&models(["vllm", "other"]), None);
        assert_eq!(short(&read), (Kind::Other, vec![("a", Unknown), ("b", Unknown)]));
    }

    /// It can be all that is installed, and a request would load it.
    #[test]
    fn what_an_unknown_engine_lists_without_a_word_is_not_taken_for_loaded() {
        for server in [None, Some("nginx"), Some("llama.cpp/1"), Some("LLAMA.CPP")] {
            for ids in [&["a"][..], &["a", "b"]] {
                let read = plain(&models(ids), server);
                let expected = ids.iter().map(|id| (*id, Unknown)).collect();
                assert_eq!(short(&read), (Kind::Other, expected), "{server:?}");
                assert!(read.unwrap().1.iter().all(|model| !model.is_offered()));
            }
        }
        let owned = json!({"data": [{"id": "a", "owned_by": "vllm-like"}]}).to_string();
        assert_eq!(short(&plain(&owned, None)), (Kind::Other, vec![("a", Unknown)]));
    }

    #[test]
    fn a_llama_server_has_loaded_the_only_model_that_it_lists() {
        let read = |ids: &[&str]| plain(&models(ids), Some("llama.cpp"));
        assert_eq!(short(&read(&["a"])), (Kind::LlamaCpp, vec![("a", Yes)]));
        assert_eq!(short(&read(&["a", "b"])).1, [("a", Unknown), ("b", Unknown)]);
        // It lists two, whichever of them can be used.
        assert_eq!(short(&read(&["a", "b:cloud"])).1, [("a", Unknown)]);
    }

    /// Jan passes a request for one of these on to the paid service that has it.
    #[test]
    fn a_model_that_a_remote_service_has_is_left_out_of_every_kind() {
        for owner in ["remote", "Remote", "REMOTE"] {
            let status = json!({"value": "loaded"});
            let remote = json!({"id": "far", "owned_by": owner, "status": status});
            let here = json!({"id": "here", "owned_by": "remote control", "status": status});
            let both = json!({"data": [remote, here]}).to_string();
            let tags = r#"{"models":[{"name":"far"},{"name":"here"}]}"#;
            let known = |id| json!({"type": "llm", "key": id, "loaded_instances": [{"id": id}]});
            let own = json!({"models": [known("far"), known("here")]});
            for read in [
                plain(&both, None),
                plain(&both, Some("llama.cpp")),
                of_ollama(&both, tags, tags),
                of_lm_studio(&both, &own.to_string()),
            ] {
                assert_eq!(short(&read).1, [("here", Yes)], "{owner}: {read:?}");
            }
            // Listed twice, it can be asked for by the same name.
            let twice = json!({"data": [{"id": "far", "status": status}, remote]}).to_string();
            assert_eq!(plain(&twice, None), Some((Kind::Other, vec![])));
            // The other one is not the only one that is listed.
            let quiet = json!({"data": [{"id": "far", "owned_by": owner}, {"id": "here"}]});
            let read = plain(&quiet.to_string(), Some("llama.cpp"));
            assert_eq!(short(&read).1, [("here", Unknown)]);
        }
    }

    #[test]
    fn two_ids_with_one_name_both_stay_in_their_order() {
        let read = plain(&models(&["/one/a.gguf", "/two/a.gguf"]), Some("llama.cpp")).unwrap().1;
        assert_eq!(read.iter().map(|model| &*model.id).collect::<Vec<_>>(), [
            "/one/a.gguf",
            "/two/a.gguf"
        ]);
        assert!(read.iter().all(|model| model.name == "a"));
    }

    #[test]
    fn only_a_list_of_models_is_of_an_engine() {
        for empty in [r#"{"data":[]}"#, " \r\n{\"object\":\"list\",\"data\":[]}\n"] {
            assert_eq!(plain(empty, None), Some((Kind::Other, vec![])), "{empty}");
        }
        for none in [
            r#"{"error":"Unexpected endpoint or method. (GET /v1/models)"}"#,
            "",
            "<html></html>",
            "null",
            "[]",
            r#"[[{"id":"a"}]]"#,
            r#"{"data":null}"#,
            r#"{"data":{"id":"a"}}"#,
            r#"{"data":["a"]}"#,
            r#"{"data":[["a"]]}"#,
            r#"{"data":[{"id":"a"},{"name":"b"}]}"#,
            r#"{"data":[{"id":7}]}"#,
            r#"{"data":[{"id":null}]}"#,
            r#"{"data":[{"id":"\ud800"}]}"#,
            r#"{"data":[{"id":"a"}]"#,
            r#"{"data":[{"id":"a"}]} and more"#,
        ] {
            assert_eq!(plain(none, Some("llama.cpp")), None, "{none}");
        }
        let models = b"{\"data\":[{\"id\":\"\xFF\"}]}";
        let answers = Answers { models, server: None, ollama: None, lm_studio: None };
        assert_eq!(read_listing(&answers), None);
    }

    /// Each is of 1 MiB, the most that is read.
    #[test]
    fn an_answer_made_to_do_harm_does_none() {
        const MIB: usize = 1024 * 1024;
        let filled = |start: &str, item: &str, end: &str| {
            let room = (MIB - start.len() - end.len()) / item.len();
            format!("{start}{}{end}", item.repeat(room))
        };
        let entries = filled(r#"{"data":["#, r#"{"id":"a"},"#, r#"{"id":"a"}]}"#);
        let own = filled(r#"{"models":["#, r#"{"key":"a"},"#, r#"{"name":"a"}]}"#);
        let deep = filled(r#"{"data":[{"id":"a","meta":"#, "[", "");
        let deep_status = filled(r#"{"data":[{"id":"a","status":"#, r#"{"value":"#, "");
        let (opened, closed) = ("[".repeat(MIB / 3), "]".repeat(MIB / 3));
        let closed_deep = format!(r#"{{"data":[{{"id":"a","status":{opened}{closed}}}]}}"#);

        for (models, count) in [
            (&entries, Some(MODEL_LIMIT)),
            (&deep, None),
            (&deep_status, None),
            (&closed_deep, Some(1)),
        ] {
            let (models, own) = (models.as_bytes(), own.as_bytes());
            for ollama in [None, Some(Ollama { tags: own, running: own })] {
                let answers = Answers { models, server: None, ollama, lm_studio: Some(own) };
                let (read, peak) = peak_of(|| read_listing(&answers));
                assert_eq!(read.map(|(_, models)| models.len()), count);
                assert!(peak < 32 * MIB, "{peak}");
            }
        }
    }
}
