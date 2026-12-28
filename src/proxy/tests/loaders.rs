//! Stand-ins for the engines that have more installed than they have loaded, and that load whatever
//! model a request names: Ollama, and LM Studio when it loads on demand. Both have room for one
//! model, so loading one unloads another. They keep what they were made to load, and by whose
//! words.
//!
//! A known limit that they do not show: a real Ollama loads the same model again if a request has
//! other options for loading it than the one before, such as a `num_ctx` that the owner sets and a
//! friend does not. So a friend's request can have it load the same model anew, never another one.

use std::sync::OnceLock;

use super::*;
use crate::engines::ASKED;
use crate::engines::tests::{ERROR as LM_STUDIO_ERROR, LM_STUDIO, MODELS, RUNNING, TAGS, VERSION};

/// Which request of the app has its turn at this engine now, if one has: something that no other
/// request has.
type Turn = Box<dyn Fn() -> Option<String> + Send + Sync>;

/// One time that a model was loaded.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Load {
    pub(crate) model: String,
    /// The first message of the request that was the cause. It shows whose request that was, for
    /// the app makes a friend's body anew but keeps the text.
    pub(crate) words: String,
}

pub(crate) struct Loader {
    pub(crate) engine: StandIn,
    shelf: Arc<Shelf>,
}

struct Shelf {
    kind: Kind,
    installed: Vec<String>,
    /// Those that it lists too, and would ask a service on the internet for.
    online: Vec<String>,
    now: Mutex<Now>,
    /// Each answer waits after its first event, or before all of it if it is not streamed.
    holds: AtomicBool,
    turn: OnceLock<Turn>,
}

#[derive(Default)]
struct Now {
    loaded: Option<String>,
    /// All that it was made to load, one after the other.
    loads: Vec<Load>,
    /// The request of the app that was told what is loaded, and has yet to come. Beside it when it
    /// was first told: whoever follows the engine can ask in between, which nobody can tell apart.
    told: Option<(String, Instant)>,
    /// The longest that such a request took to come.
    longest_gap: Option<Duration>,
    /// The one that came last.
    came: Option<String>,
    /// What the owner loads in the middle of the next look that is for a request.
    at_look: Option<Load>,
}

impl Now {
    fn load(&mut self, load: Load) {
        if self.loaded.as_ref() != Some(&load.model) {
            self.loaded = Some(load.model.clone());
            self.loads.push(load);
        }
    }
}

impl Loader {
    /// One that has nothing loaded.
    pub(crate) fn start(kind: Kind, installed: &[&str], online: &[&str]) -> Self {
        assert!(matches!(kind, Kind::Ollama | Kind::LmStudio), "{kind:?}");
        let owned = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        let shelf = Arc::new(Shelf {
            kind,
            installed: owned(installed),
            online: owned(online),
            now: Mutex::default(),
            holds: AtomicBool::new(false),
            turn: OnceLock::new(),
        });
        let (tells, answers) = (shelf.clone(), shelf.clone());
        let engine =
            StandIn::telling(move |path| tells.tell(path), move |call| answers.answer(call));
        Self { engine, shelf }
    }

    /// From now on nothing is loaded or unloaded between the app's last look at what is loaded and
    /// the request that it looked for. No engine promises that. Without it a test could not say who
    /// was the cause of a load in these milliseconds.
    pub(crate) fn keeps_its_word(&self, turn: impl Fn() -> Option<String> + Send + Sync + 'static) {
        assert!(self.shelf.turn.set(Box::new(turn)).is_ok(), "once is enough");
    }

    /// What its owner does with another program, which knows nothing of the app.
    pub(crate) fn ask(&self, words: &str, model: &str) -> Answer {
        let body = json!({ "model": model, "messages": [{ "role": "user", "content": words }] });
        request(self.engine.port, post(&body.to_string()))
    }

    /// As Ollama does by itself when nobody has asked for the model for a while.
    pub(crate) fn unload(&self) {
        self.shelf.to_change().loaded = None;
    }

    /// Its owner loads this at the worst moment: the app asks what is loaded, just before it sends
    /// a request, and has not been answered yet.
    pub(crate) fn loads_at_next_look(&self, words: &str, model: &str) {
        let load = Load { model: model.into(), words: words.into() };
        self.shelf.now.lock().unwrap().at_look = Some(load);
    }

    pub(crate) fn loads(&self) -> Vec<Load> {
        self.shelf.now.lock().unwrap().loads.clone()
    }

    /// The longest time from the app's last look to the request that it looked for: how long
    /// `keeps_its_word` may have put off a change. `None`: no such request has come.
    pub(crate) fn longest_gap(&self) -> Option<Duration> {
        self.shelf.now.lock().unwrap().longest_gap
    }

    pub(crate) fn set_holds(&self, holds: bool) {
        self.shelf.holds.store(holds, SeqCst);
    }

    /// The model that each request of the app's was for.
    pub(crate) fn asked_by_app(&self) -> Vec<String> {
        let got = self.engine.got();
        let of_app = got.iter().filter(|got| got.header(ASKED).is_some());
        of_app.map(|got| load_for(&got.body).model).collect()
    }
}

impl Shelf {
    fn turn(&self) -> Option<String> {
        self.turn.get().and_then(|turn| turn())
    }

    /// For whoever changes what is loaded, and is not the app.
    fn to_change(&self) -> MutexGuard<'_, Now> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let now = self.now.lock().unwrap();
            // One that was refused after the look has no turn any more.
            if now.told.as_ref().is_none_or(|(told, _)| Some(told) != self.turn().as_ref()) {
                return now;
            }
            drop(now);
            assert!(Instant::now() < deadline, "a request neither came nor ended");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// The answer to a question, with its head.
    fn tell(&self, path: &str) -> String {
        let (status, body) = match (self.kind, path) {
            (_, MODELS) => {
                let all = self.installed.iter().chain(&self.online);
                let entry = |id| json!({ "id": id, "object": "model", "owned_by": "library" });
                (200, json!({ "object": "list", "data": all.map(entry).collect::<Vec<_>>() }))
            }
            (Kind::Ollama, VERSION) => (200, json!({ "version": "0.12.6" })),
            (Kind::Ollama, TAGS) => {
                let tag = |name| json!({ "name": name, "model": name });
                let online = self.online.iter().map(|name| {
                    let mut tag = tag(name);
                    tag["remote_model"] = json!(name);
                    tag["remote_host"] = json!("https://ollama.com:443");
                    tag
                });
                let all: Vec<_> = self.installed.iter().map(tag).chain(online).collect();
                (200, json!({ "models": all }))
            }
            (Kind::Ollama, RUNNING) => {
                let running = self.tell_loaded().into_iter();
                let running = running.map(|name| json!({ "name": name, "model": name }));
                (200, json!({ "models": running.collect::<Vec<_>>() }))
            }
            (Kind::LmStudio, LM_STUDIO) => {
                let loaded = self.tell_loaded();
                let model = |name| {
                    let is_loaded = loaded.as_ref() == Some(name);
                    let instances = if is_loaded { vec![json!({ "id": name })] } else { vec![] };
                    json!({ "type": "llm", "key": name, "loaded_instances": instances })
                };
                (200, json!({ "models": self.installed.iter().map(model).collect::<Vec<_>>() }))
            }
            // It says so to every path that it does not know.
            (Kind::LmStudio, _) => (200, serde_json::from_str(LM_STUDIO_ERROR).unwrap()),
            _ => (404, json!({ "error": "not found" })),
        };
        let (body, kind) = (body.to_string(), "Content-Type: application/json");
        format!("HTTP/1.1 {status} S\r\n{kind}\r\nContent-Length: {}\r\n\r\n{body}", body.len())
    }

    /// The last question of a look. A request that waits for the answer goes by it.
    fn tell_loaded(&self) -> Option<String> {
        let mut now = self.now.lock().unwrap();
        let waits = self.turn().filter(|turn| now.came.as_ref() != Some(turn));
        if waits.is_some()
            && let Some(load) = now.at_look.take()
        {
            now.load(load);
        }
        let before = now.told.take();
        now.told = waits.map(|turn| match before {
            Some((told, since)) if told == turn => (told, since),
            _ => (turn, Instant::now()),
        });
        now.loaded.clone()
    }

    /// Loads the model that a request names, if it is another one than the one that is loaded.
    /// Whether there is such a model.
    fn is_ready_with(&self, load: Load, by_app: bool) -> bool {
        let mut now = if by_app { self.now.lock().unwrap() } else { self.to_change() };
        if by_app {
            now.came = self.turn();
            if let Some((told, since)) = now.told.take()
                && now.came.as_ref() == Some(&told)
            {
                now.longest_gap = now.longest_gap.max(Some(since.elapsed()));
            }
        }
        let is_online = self.online.contains(&load.model);
        let is_installed = self.installed.contains(&load.model);
        if is_installed {
            now.load(load);
        }
        is_installed || is_online
    }

    fn answer(&self, call: &mut Call) -> Result<(), Gone> {
        let got = call.got();
        let load = load_for(&got.body);
        let model = load.model.clone();
        if !self.is_ready_with(load, got.header(ASKED).is_some()) {
            let message = format!("model '{model}' not found");
            let error = json!({ "message": message, "type": "not_found_error" });
            return call.json(404, &json!({ "error": error }).to_string());
        }
        let holds = |call: &mut Call| if self.holds.load(SeqCst) { call.hold() } else { Ok(()) };
        if !call.is_streamed() {
            holds(call)?;
            return call.json(200, &whole_at(&got.path, &model, &said_by(&model)).to_string());
        }
        call.stream()?;
        let events = events_at(&got.path, &model, &said_by(&model));
        for (at, event) in as_stream(&got.path, &events).iter().enumerate() {
            if at == 1 {
                holds(call)?;
            }
            call.piece(event)?;
        }
        call.end()
    }
}

/// What a request has loaded if that is not there yet.
fn load_for(body: &str) -> Load {
    let body: Value = serde_json::from_str(body).unwrap();
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    Load { model: text(&body["model"]), words: text(&body["messages"][0]["content"]) }
}

/// The text of every answer, so that whoever reads it knows which model it comes from.
pub(crate) fn said_by(model: &str) -> String {
    format!("this is <{model}>")
}

/// A whole answer to a request for text, as it is on this path.
pub(crate) fn whole_at(path: &str, model: &str, said: &str) -> Value {
    let usage = json!({ "input_tokens": 11, "output_tokens": 8 });
    let counts = json!({ "prompt_tokens": 11, "completion_tokens": 8, "total_tokens": 19 });
    match path {
        "/v1/chat/completions" => json!({
            "id": "chatcmpl-1", "object": "chat.completion", "model": model, "usage": counts,
            "choices": [{ "index": 0, "finish_reason": "stop",
                "message": { "role": "assistant", "content": said } }],
        }),
        "/v1/completions" => json!({
            "id": "cmpl-1", "object": "text_completion", "model": model, "usage": counts,
            "choices": [{ "index": 0, "finish_reason": "stop", "text": said }],
        }),
        "/v1/responses" => json!({
            "id": "resp_1", "object": "response", "status": "completed", "model": model,
            "usage": usage,
            "output": [{ "type": "message", "id": "msg_1", "role": "assistant",
                "content": [{ "type": "output_text", "text": said, "annotations": [] }] }],
        }),
        "/v1/messages" => json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": model, "usage": usage,
            "content": [{ "type": "text", "text": said }], "stop_reason": "end_turn",
        }),
        other => panic!("{other} makes no text"),
    }
}

/// The data of the events of a streamed one.
pub(crate) fn events_at(path: &str, model: &str, said: &str) -> Vec<Value> {
    let chunk = |object: &str, choice: Value| {
        json!({ "id": "chunk-1", "object": object, "model": model, "choices": [choice] })
    };
    match path {
        "/v1/chat/completions" => {
            let chunk = |delta: Value, reason: Value| {
                let choice = json!({ "index": 0, "delta": delta, "finish_reason": reason });
                chunk("chat.completion.chunk", choice)
            };
            vec![
                chunk(json!({ "role": "assistant" }), Value::Null),
                chunk(json!({ "content": said }), Value::Null),
                chunk(json!({}), json!("stop")),
            ]
        }
        "/v1/completions" => {
            let chunk = |text: &str, reason: Value| {
                let choice = json!({ "index": 0, "text": text, "finish_reason": reason });
                chunk("text_completion", choice)
            };
            vec![chunk("", Value::Null), chunk(said, Value::Null), chunk("", json!("stop"))]
        }
        "/v1/responses" => {
            let whole = whole_at(path, model, said);
            let mut begun = whole.clone();
            (begun["status"], begun["output"]) = (json!("in_progress"), json!([]));
            vec![
                json!({ "type": "response.created", "sequence_number": 0, "response": begun }),
                json!({ "type": "response.output_text.delta", "delta": said }),
                json!({ "type": "response.completed", "sequence_number": 2, "response": whole }),
            ]
        }
        "/v1/messages" => {
            let mut begun = whole_at(path, model, said);
            (begun["content"], begun["stop_reason"]) = (json!([]), Value::Null);
            let delta = json!({ "type": "text_delta", "text": said });
            vec![
                json!({ "type": "message_start", "message": begun }),
                json!({ "type": "content_block_delta", "index": 0, "delta": delta }),
                json!({ "type": "message_stop" }),
            ]
        }
        other => panic!("{other} makes no text"),
    }
}

/// These events as they are written, with what ends such a stream.
pub(crate) fn as_stream(path: &str, events: &[Value]) -> Vec<String> {
    let written = events.iter().map(|data| match data["type"].as_str() {
        Some(name) => format!("event: {name}\ndata: {data}\n\n"),
        None => format!("data: {data}\n\n"),
    });
    let has_done = matches!(path, "/v1/chat/completions" | "/v1/completions");
    written.chain(has_done.then(|| DONE.to_string())).collect()
}
