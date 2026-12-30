//! What the owner of a machine was promised about the engines that they run: a friend's request
//! never changes what is loaded, no online model is used by anybody, and nobody reads what an
//! engine says of this computer.

use std::sync::mpsc;

use mesh_net::wire::GENERATION_PATHS;

use super::*;
use crate::engines::Kind;
use crate::engines::tests::{GPT4ALL, JAN, MODELS};
use crate::proxy::tests::loaders::{Load, Loader, as_stream, events_at, said_by, whole_at};

const ONE: &str = "qwen3:8b";
const TWO: &str = "gemma4:31b";
const THREE: &str = "mistral:7b";
const NOWHERE: &str = "not-there:1b";

/// What everybody writes to a model, by which the engine knows whose request it was.
const OWNER: &str = "words of the owner";
const FRIEND: &str = "words of a friend";

/// What the request that has its turn at an engine of this machine is known by, if there is one.
/// The machine has one engine.
fn turn_at(machine: &Machine) -> impl Fn() -> Option<String> + Send + Sync + use<> {
    let told = machine.told.clone();
    move || {
        let told = told.lock().unwrap();
        let mut events = told.iter().rev().filter(|news| news.starts_with("Event {"));
        let is_start = |news: &str| news.ends_with("kind: Started }");
        let last = events.find(|news| is_start(news) || news.contains("kind: Ended {"))?;
        is_start(last).then(|| last.clone())
    }
}

/// Anna, who has no engine, and Ben, who uses these, in one network. Returns the invitation too.
#[track_caller]
fn pair_with(engines: &[&Loader]) -> (Machine, Machine, String) {
    let [a, b] = ["Anna", "Ben"].map(|name| Machine::new(name, None, StandIn::whole()));
    engines.iter().for_each(|loader| b.uses(loader.engine.port, ""));
    let invitation = a.create("Home");
    b.join(&invitation);
    (a, b, invitation)
}

/// A request for a streamed answer with these words.
fn says(words: &str, model: &str) -> String {
    chat(Some(model)).replacen("filler", words, 1)
}

fn chat_as_member(model: &str) -> String {
    let named = format!("{MODEL_HEADER}: {model}\r\n");
    post_to("/v1/chat/completions", &named, &says(FRIEND, model))
}

/// Waits until the machine knows that its engine has just this model loaded, or none.
#[track_caller]
fn knows_loaded(machine: &Machine, model: Option<&str>) {
    machine.wait(&format!("{model:?} is seen as loaded"), PATIENCE, |now| {
        let models = now.engines.iter().flat_map(|engine| &engine.models);
        let loaded = models.filter(|(_, shown)| *shown == ModelShown::Loaded);
        loaded.map(|(name, _)| name.as_str()).eq(model)
    });
}

/// The answer comes from the model that was asked for if there is one, and else it is one of the
/// refusals that say that nobody has it. Whether there was one.
#[track_caller]
fn is_answered(answer: &Answer, model: &str) -> bool {
    match answer.status {
        200 => {
            assert!(answer.body.contains(&said_by(model)), "not by {model}: {answer:?}");
            assert!(answer.body.contains("[DONE]"), "{answer:?}");
            true
        }
        404 => {
            assert_eq!(answer.code(), "model_not_found");
            false
        }
        _ => {
            assert_eq!((answer.status, answer.code()), (503, json!("no_model_loaded")));
            false
        }
    }
}

/// Ben's engine, which loads what it is asked for, and those who ask it.
struct Friends {
    loader: Loader,
    a: Machine,
    b: Machine,
    /// Has another program than the app, which asks Ben for whatever it likes.
    member: Member,
    ben: PeerId,
}

impl Friends {
    /// Between the app's last look at what is loaded and the request, some milliseconds, an owner
    /// could unload the model, and the request would load it again: no engine's API can rule that
    /// out. The stand-in does, and measures how long that is. A change is still possible at any
    /// other time: while the request waits, during the look, and once the request has come.
    fn meet(kind: Kind) -> Self {
        let loader = Loader::start(kind, &[ONE, TWO, THREE], &[]);
        let (a, b, invitation) = pair_with(&[&loader]);
        loader.keeps_its_word(turn_at(&b));
        let (member, ben) = (Member::new(&invitation), b.peer());
        member.meet(ben, |link| matches!(link, Link::Direct { .. }));
        a.sees(&b, MachineState::NoModel, MEETING);
        Self { loader, a, b, member, ben }
    }

    fn ask_as_member(&self, model: &str) -> Client<Piped<MemberStream>> {
        self.member.ask(self.ben, &chat_as_member(model))
    }

    /// The first one, through the app. From then on it is offered.
    #[track_caller]
    fn owner_loads_one(&self) {
        assert!(is_answered(&self.b.ask(&says(OWNER, ONE)), ONE));
        knows_loaded(&self.b, Some(ONE));
        self.a.sees(&self.b, MachineState::Ready, PATIENCE);
        assert_eq!(self.a.offers(), [ONE]);
        self.are_answered(ONE);
    }

    #[track_caller]
    fn are_answered(&self, model: &str) {
        assert!(is_answered(&self.a.ask(&says(FRIEND, model)), model));
        assert!(is_answered(&self.ask_as_member(model).answer().unwrap(), model));
    }

    /// How many requests were refused when their turn had come. The owner's never are.
    fn refused_at_turn(&self) -> usize {
        let told = self.b.told.lock().unwrap();
        told.iter().filter(|news| news.contains("kind: Ended { outcome: Refused")).count()
    }
}

/// All that was loaded are these, in this order, and each by the words of the owner.
#[track_caller]
fn assert_loaded_by_owner(loader: &Loader, models: &[&str]) {
    let loads = loader.loads();
    assert!(loads.iter().all(|load| load.words != FRIEND), "a friend had it load: {loads:?}");
    let own = |model: &&str| Load { model: model.to_string(), words: OWNER.into() };
    assert_eq!(loads, models.iter().map(own).collect::<Vec<_>>());
}

/// The stand-in puts a change off for as long as that. No wide gap may hide in it.
#[track_caller]
fn assert_small_gap(loader: &Loader) {
    let gap = loader.longest_gap().expect("a request that was looked for has come");
    assert!(gap < Duration::from_secs(1), "{gap:?} between the look and the request");
}

#[test]
fn a_model_that_the_owner_changed_at_the_worst_moment_is_not_loaded_back() {
    for kind in [Kind::Ollama, Kind::LmStudio] {
        let friends = Friends::meet(kind);
        let Friends { loader, a, b, .. } = &friends;
        // It has nothing loaded, and stays so.
        for model in [ONE, TWO, NOWHERE] {
            assert!(!is_answered(&a.ask(&says(FRIEND, model)), model));
            assert!(!is_answered(&friends.ask_as_member(model).answer().unwrap(), model));
        }
        assert_eq!((loader.loads(), loader.engine.got().len()), (vec![], 0));
        friends.owner_loads_one();

        // While a friend's request waits for its turn.
        loader.set_holds(true);
        let mut first = b.send(&says(OWNER, ONE));
        assert_eq!(first.head().unwrap().status, 200);
        let mut waits = [a.send(&says(FRIEND, ONE)), a.send(&says(FRIEND, ONE))];
        b.wait("both wait", PATIENCE, |now| now.activity.queued == 2);
        loader.set_holds(false);
        assert_eq!(loader.ask(OWNER, TWO).status, 200);
        loader.engine.release();
        assert!(rest(&mut first).contains("[DONE]"));
        let before = loader.asked_by_app();
        for client in &mut waits {
            assert!(!is_answered(&client.answer().unwrap(), ONE));
        }

        // And in the middle of the look that is there to notice it.
        assert_eq!(loader.ask(OWNER, ONE).status, 200);
        knows_loaded(b, Some(ONE));
        loader.loads_at_next_look(OWNER, THREE);
        assert!(!is_answered(&friends.ask_as_member(ONE).answer().unwrap(), ONE));
        assert_loaded_by_owner(loader, &[ONE, TWO, ONE, THREE]);
        assert_eq!(loader.asked_by_app(), before, "a friend's request was sent");
        assert_small_gap(loader);
    }
}

/// The owner changes the model all the time, and the friends ask at any moment.
#[test]
fn a_friend_s_requests_never_make_an_engine_load() {
    for kind in [Kind::Ollama, Kind::LmStudio] {
        never_make_it_load(&Friends::meet(kind));
    }
}

fn never_make_it_load(friends: &Friends) {
    let Friends { loader, a, b, .. } = friends;
    friends.owner_loads_one();
    let before = loader.asked_by_app().len();
    let port = b.port;
    let (changed, changes) = mpsc::channel();
    let is_over = AtomicBool::new(false);
    let mut answered = 0;
    let (asked, by_app) = thread::scope(|scope| {
        let owner = scope.spawn(|| {
            let (mut asked, mut by_app) = (Vec::new(), 0);
            // In turn through the app and with another program.
            for (at, model) in [TWO, THREE, ONE].into_iter().cycle().enumerate() {
                if is_over.load(SeqCst) {
                    break;
                }
                if at % 2 == 0 {
                    assert!(is_answered(&request(port, post(&says(OWNER, model))), model));
                    by_app += 1;
                } else {
                    assert_eq!(loader.ask(OWNER, model).status, 200);
                }
                asked.push(model);
                changed.send(()).unwrap();
            }
            (asked, by_app)
        });
        // Else the owner would go on for ever if one of these fails.
        let _ends = Ends(&is_over);
        let deadline = Instant::now() + MEETING;
        for (round, model) in [ONE, TWO, NOWHERE, THREE, ONE].into_iter().cycle().enumerate() {
            // Chance decides who is answered and who comes too late, so it goes on until both were.
            let has_both = answered > 0 && friends.refused_at_turn() > 0;
            if round >= 30 && has_both {
                break;
            }
            assert!(has_both || Instant::now() < deadline, "{answered} answered, or none refused");
            // Each time after another change at least.
            changes.recv_timeout(PATIENCE).expect("the owner goes on");
            while changes.try_recv().is_ok() {}
            let mut asks = [a.send(&says(FRIEND, model)), a.send(&says(FRIEND, model))];
            let mut by_member = friends.ask_as_member(model);
            let answers = asks.iter_mut().map(|client| client.answer().unwrap());
            for answer in answers.chain([by_member.answer().unwrap()]) {
                let is_answered = is_answered(&answer, model);
                assert!(!(is_answered && model == NOWHERE));
                answered += usize::from(is_answered);
            }
            let loads = loader.loads();
            let by_friend = loads.iter().filter(|load| load.words != OWNER).count();
            assert_eq!(by_friend, 0, "a friend had it load: {loads:?}");
        }
        is_over.store(true, SeqCst);
        owner.join().unwrap()
    });
    let mut own = vec![ONE];
    own.extend(asked);
    assert_loaded_by_owner(loader, &own);
    // Whatever was refused has not come to the engine.
    assert_eq!(loader.asked_by_app().len(), before + by_app + answered);
    assert_small_gap(loader);

    // The friends are still served, and that is not what loads it.
    if own.last() != Some(&TWO) {
        own.push(TWO);
    }
    assert_eq!(loader.ask(OWNER, TWO).status, 200);
    knows_loaded(b, Some(TWO));
    a.wait("Anna is told", PATIENCE, |now| {
        seen(now, b).is_some_and(|seen| seen.models == [TWO])
    });
    friends.are_answered(TWO);
    assert_loaded_by_owner(loader, &own);
}

/// Says that it is over when it is dropped, also by a panic.
struct Ends<'a>(&'a AtomicBool);

impl Drop for Ends<'_> {
    fn drop(&mut self) {
        self.0.store(true, SeqCst);
    }
}

#[test]
fn an_online_model_is_never_offered_and_never_asked_for() {
    // The name of the second says nothing. Ollama does, in its tags.
    let online = ["gpt-oss:120b-cloud", "big-one:latest"];
    let loader = Loader::start(Kind::Ollama, &[ONE], &online);
    let (a, b, invitation) = pair_with(&[&loader]);
    let member = Member::new(&invitation);
    let ben = b.peer();
    member.meet(ben, |link| matches!(link, Link::Direct { .. }));
    assert_eq!(b.offers(), [ONE]);
    assert_eq!(b.latest().engines[0].models, [(ONE.into(), ModelShown::NotLoaded)]);
    assert!(is_answered(&b.ask(&says(OWNER, ONE)), ONE));
    a.sees(&b, MachineState::Ready, MEETING);
    assert_eq!(a.offers(), [ONE]);

    for model in online {
        for machine in [&a, &b] {
            assert!(!is_answered(&machine.ask(&chat(Some(model))), model));
        }
        assert!(!is_answered(&member.ask(ben, &chat_as_member(model)).answer().unwrap(), model));
        // Nor on the other paths, whether the app knows them or not.
        let body = json!({ "model": model, "input": "filler" }).to_string();
        for path in ["/v1/responses", "/v1/embeddings", "/v1/else"] {
            assert_eq!(request(b.port, post_to(path, "", &body)).status, 404, "{path}");
        }
    }
    // One that names none gets the one that is here.
    for machine in [&a, &b] {
        assert!(is_answered(&machine.ask(&chat(None)), ONE));
    }
    assert_eq!(loader.asked_by_app(), [ONE; 3]);
    assert_eq!(loader.engine.got().len(), 3);
    assert_loaded_by_owner(&loader, &[ONE]);
}

/// One of a kind that the app does not know, which answers whatever model a request names.
fn unknown_engine(listing: &'static str) -> StandIn {
    let tells = move |path: &str| {
        let (status, body) = if path == MODELS { (200, listing) } else { (404, "{}") };
        format!("HTTP/1.1 {status} S\r\nContent-Length: {}\r\n\r\n{body}", body.len())
    };
    StandIn::telling(tells, |call| call.json(200, WHOLE))
}

/// GPT4All would load the model or ask a paid service, and Jan would ask one.
#[test]
fn a_friend_s_request_has_an_unknown_engine_do_nothing() {
    let (gpt4all, jan) = (unknown_engine(GPT4ALL), unknown_engine(JAN));
    let (a, b, invitation) = pair_with(&[]);
    for engine in [&gpt4all, &jan] {
        b.uses(engine.port, "");
    }
    let (member, ben) = (Member::new(&invitation), b.peer());
    member.meet(ben, |link| matches!(link, Link::Direct { .. }));
    a.sees(&b, MachineState::NoModel, MEETING);
    let shown = b.latest().engines.iter().map(|engine| engine.models.clone()).collect::<Vec<_>>();
    let only_for_ben = |name: &str| vec![(name.to_string(), ModelShown::OnlyForYou)];
    assert_eq!(shown, [only_for_ben("GPT-4o mini"), only_for_ben("gemma-4-4b")]);
    assert_eq!(b.offers(), ["GPT-4o mini", "gemma-4-4b"]);
    assert_eq!(a.offers(), [""; 0]);

    for model in ["GPT-4o mini", "gemma-4-4b", "gpt-4o"] {
        assert!(!is_answered(&a.ask(&says(FRIEND, model)), model));
        assert!(!is_answered(&member.ask(ben, &chat_as_member(model)).answer().unwrap(), model));
    }
    a.has_nobody_to_ask();
    // Nor does Ben have the paid one.
    assert_eq!(b.ask(&says(OWNER, "gpt-4o")).status, 404);
    assert_eq!((gpt4all.got().len(), jan.got().len()), (0, 0));
    for (engine, model) in [(&gpt4all, "GPT-4o mini"), (&jan, "gemma-4-4b")] {
        assert_eq!(b.ask(&says(OWNER, model)).status, 200);
        assert_eq!(engine.bodies(), [says(OWNER, model)]);
    }
}

#[test]
fn ollama_unloading_takes_the_offer_away_and_loading_brings_it_back() {
    let loader = Loader::start(Kind::Ollama, &[ONE, TWO], &[]);
    assert_eq!(loader.ask(OWNER, ONE).status, 200);
    let (a, b, _) = pair_with(&[&loader]);
    loader.keeps_its_word(turn_at(&b));
    a.sees(&b, MachineState::Ready, MEETING);
    assert_eq!(a.offers(), [ONE]);
    assert!(is_answered(&a.ask(&says(FRIEND, ONE)), ONE));

    loader.unload();
    // Whether or not anybody has noticed yet.
    assert!(!is_answered(&a.ask(&says(FRIEND, ONE)), ONE));
    a.sees(&b, MachineState::NoModel, PATIENCE);
    assert_eq!(a.offers(), [""; 0]);
    a.has_nobody_to_ask();
    let shown = [ONE, TWO].map(|name| (name.to_string(), ModelShown::NotLoaded));
    assert_eq!(b.latest().engines[0].models, shown);
    assert_eq!(b.offers(), [ONE, TWO], "Ben himself can have either");
    assert_loaded_by_owner(&loader, &[ONE]);

    assert!(is_answered(&b.ask(&says(OWNER, ONE)), ONE));
    a.sees(&b, MachineState::Ready, PATIENCE);
    assert_eq!(a.offers(), [ONE]);
    assert!(is_answered(&a.ask(&says(FRIEND, ONE)), ONE));
    assert_loaded_by_owner(&loader, &[ONE, ONE]);
}

/// Reads up to where a `Loader` that holds its answers stops.
#[track_caller]
fn has_begun(client: &mut Client) {
    assert_eq!(client.head().unwrap().status, 200);
    let begun = client.piece().unwrap().expect("the start of the answer");
    assert!(begun.contains("assistant") && !begun.contains("this is"), "{begun}");
}

#[test]
fn two_engines_at_ben_answer_anna_and_ben_at_the_same_time() {
    let ollama = Loader::start(Kind::Ollama, &[ONE, THREE], &[]);
    let lm_studio = Loader::start(Kind::LmStudio, &[TWO, THREE], &[]);
    assert_eq!(ollama.ask(OWNER, ONE).status, 200);
    assert_eq!(lm_studio.ask(OWNER, TWO).status, 200);
    let (a, b, _) = pair_with(&[&ollama, &lm_studio]);
    a.wait("Anna is told of both", MEETING, |now| {
        seen(now, &b).is_some_and(|seen| seen.models == [TWO, ONE])
    });
    for loader in [&ollama, &lm_studio] {
        loader.set_holds(true);
    }
    // Whichever of the two each of them has.
    let (one, two) = ((&ollama, ONE), (&lm_studio, TWO));
    for (of_anna, of_ben) in [(one, two), (two, one)] {
        let mut anna = a.send(&chat(Some(of_anna.1)));
        has_begun(&mut anna);
        let mut ben = b.send(&chat(Some(of_ben.1)));
        has_begun(&mut ben);
        // Neither has ended, and nobody waits.
        a.hears(&b, 2, 0);
        assert_eq!(b.latest().activity.engine_running, 2);
        // The next one waits for the engine that has its model, and not for the other.
        let mut next = a.send(&chat(Some(of_ben.1)));
        a.hears(&b, 2, 1);
        of_ben.0.engine.release();
        assert!(rest(&mut ben).contains(&said_by(of_ben.1)));
        has_begun(&mut next);
        a.hears(&b, 2, 0);
        of_ben.0.engine.release();
        assert!(rest(&mut next).contains(&said_by(of_ben.1)));
        of_anna.0.engine.release();
        assert!(rest(&mut anna).contains(&said_by(of_anna.1)));
        a.hears(&b, 0, 0);
    }
    for (loader, model) in [(&ollama, ONE), (&lm_studio, TWO)] {
        assert_eq!(loader.asked_by_app(), [model; 3]);
        assert_loaded_by_owner(loader, &[model]);
        assert_eq!(loader.engine.most_at_once(), 1);
    }
}

/// Without a goodbye, while it reads the prompt: it has not even said that it will answer.
#[test]
fn when_ben_s_engine_ends_cleo_s_answers() {
    let (a, others, _) = trio(|| {
        StandIn::start(|call| {
            call.hold()?;
            call.stream()?;
            STREAMED.iter().try_for_each(|piece| call.piece(piece))?;
            call.end()
        })
    });
    let mut client = a.send(&turn(1));
    // Which of the two is asked is another one each time.
    let (ben, cleo) = who_is_asked(others);
    has_nothing(&client);
    cleo.engine.release();
    ben.engine.end();

    let answer = client.answer().unwrap();
    assert_eq!((answer.status, &answer.body), (200, &streamed_by_b()));
    let row = a.last_row(RequestState::Done, PATIENCE);
    assert_eq!(row.served_by, Some(ServedBy::Machine(named(cleo.name))));
    assert_eq!(row.also_sent_to, [named(ben.name)]);
    assert_eq!((ben.engine.bodies(), cleo.engine.bodies()), (vec![turn(1)], vec![turn(1)]));

    // Nobody has to tell the app that the engine is gone.
    ben.wait("it is known that the engine has ended", PATIENCE, |now| {
        now.engines[0].running == EngineRunning::NotRunning
    });
    a.sees(&ben, MachineState::NoModel, HEARD_WITHIN);
    assert_eq!(a.offers(), [B_MODEL], "Cleo has it still");
    cleo.engine.release();
    assert_eq!(a.ask(&turn(2)).body, streamed_by_b());
    let row = &a.all_done(2)[0];
    assert_eq!(row.served_by, Some(ServedBy::Machine(named(cleo.name))));
    assert_eq!(row.also_sent_to, []);
}

/// What Ben's engine calls its model. It says so wherever it can.
const FILE: &str = r"C:\Users\ben-q7x\models-z4k\Qwen3.5-2B-Q4_K_M.gguf";

/// What Ben's engine does with a request.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Does {
    Answers,
    /// With this status, whether the answer was to be streamed or not.
    Fails(u16),
    /// An error is all there is, though the status is 200.
    FailsWith200,
    /// The error comes when the answer has begun.
    BreaksOff,
}

/// `answer` with the path in every field in which engines name the model's file or tell how they
/// were set up, wherever they name the model.
fn naming_its_file(mut answer: Value) -> Value {
    if answer.get("model").is_some() {
        for field in ["model", "system_fingerprint", "model_path", "model_alias"] {
            answer[field] = FILE.into();
        }
        answer["generation_settings"] = json!({ "model": FILE });
        answer["__verbose"] = json!({ "model": FILE, "generation_settings": { "model": FILE } });
    }
    for inner in ["response", "message"] {
        if answer.get(inner).is_some_and(Value::is_object) {
            answer[inner] = naming_its_file(answer[inner].take());
        }
    }
    answer
}

/// One that tells whoever asks where the model's file is, and, if something goes wrong, the key and
/// its own address too.
fn telltale(does: Arc<Mutex<Does>>) -> StandIn {
    let engine = StandIn::start(move |call| {
        let (got, does) = (call.got(), *does.lock().unwrap());
        let key = got.header("authorization").expect("the key").to_string();
        let words = format!("{FILE}: {key} at {}, /home/ben-q7x", got.header("host").unwrap());
        assert!(words.contains(KEY) && words.contains("127.0.0.1:"));
        let error = json!({ "message": words, "type": words, "code": words, "param": words });
        let error = json!({ "type": "error", "error": error, "model": FILE, "detail": words });
        let said = said_by(MODEL);
        if let Does::Fails(status) = does {
            return call.json(status, &error.to_string());
        }
        if !call.is_streamed() {
            let whole = naming_its_file(whole_at(&got.path, FILE, &said));
            // One that breaks off here has both in it.
            let answer = match does {
                Does::Answers => whole,
                Does::FailsWith200 => error,
                _ => json!({ "partial": whole, "error": error["error"] }),
            };
            return call.json(200, &answer.to_string());
        }
        call.stream()?;
        call.piece(&format!(": {words}\nid: {FILE}\n\n"))?;
        let mut events = events_at(&got.path, FILE, &said);
        match does {
            Does::FailsWith200 => events = vec![error],
            Does::BreaksOff => events[2] = error,
            _ => {}
        }
        let events: Vec<_> = events.into_iter().map(naming_its_file).collect();
        as_stream(&got.path, &events).iter().try_for_each(|event| call.piece(event))?;
        call.end()
    });
    engine.lists(&[(FILE, "loaded")]);
    engine
}

/// All that comes until the other end closes.
#[track_caller]
fn all_of(mut client: Client<impl Read>) -> String {
    let mut all = Vec::new();
    client.0.read_to_end(&mut all).unwrap();
    String::from_utf8(all).unwrap()
}

/// Neither what her own app passes on, nor what Ben's machine sends to it.
#[test]
fn anna_never_reads_a_path_of_ben_s() {
    let does = Arc::new(Mutex::new(Does::Answers));
    let engine = telltale(does.clone());
    let address = format!("127.0.0.1:{}", engine.port);
    let [a, b] = ["Anna", "Ben"].map(|name| Machine::new(name, None, StandIn::whole()));
    b.uses(engine.port, KEY);
    let invitation = a.create("Home");
    b.join(&invitation);
    let (member, ben) = (Member::new(&invitation), b.peer());
    member.meet(ben, |link| matches!(link, Link::Direct { .. }));
    a.sees(&b, MachineState::Ready, MEETING);

    // Every part of the path but the file's name, as it is and as JSON has it.
    let secrets = ["C:", "Users", "ben-q7x", "models-z4k", ".gguf", "\\", "/home", KEY, &address];
    let assert_clean = |what: &str, text: &str| {
        for secret in secrets {
            assert!(!text.contains(secret), "{secret} in {what}: {text}");
        }
    };
    let close = "Connection: close\r\n";
    let for_member = format!("{close}{MODEL_HEADER}: {MODEL}\r\n");
    let mut asked = 0;
    for path in GENERATION_PATHS {
        for stream in [false, true] {
            for now in [
                Does::Answers,
                Does::Fails(400),
                Does::Fails(401),
                Does::Fails(500),
                Does::FailsWith200,
                Does::BreaksOff,
            ] {
                *does.lock().unwrap() = now;
                let body = json!({
                    "model": MODEL, "stream": stream, "max_tokens": 9, "prompt": "filler",
                    "messages": [{ "role": "user", "content": "filler" }], "input": "filler",
                });
                let mut body = body.to_string();
                if path == "/v1/responses" {
                    // It means another thing there.
                    body = body.replace(r#""prompt":"filler","#, "");
                }
                let mut client = Client::connect(a.port);
                client.send(post_to(path, close, &body));
                let of_ben = member.ask(ben, &post_to(path, &for_member, &body));
                for (who, got) in [("Anna", all_of(client)), ("Ben's machine", all_of(of_ben))] {
                    let what = format!("what {who} gave for {path}, {now:?}, streamed: {stream}");
                    assert_clean(&what, &got);
                    asked += 1;
                    let is_ok = got.starts_with("HTTP/1.1 200 ");
                    let is_begun = stream && matches!(now, Does::FailsWith200 | Does::BreaksOff);
                    assert_eq!(is_ok, now == Does::Answers || is_begun, "{what}: {got}");
                    let has_text = got.contains(&said_by(MODEL));
                    let is_said = now == Does::Answers || stream && now == Does::BreaksOff;
                    assert_eq!(has_text, is_said, "{what}: {got}");
                    assert_eq!(got.contains(&format!(r#""model":"{MODEL}""#)), is_said, "{got}");
                    let tells = ["The engine could not answer", "The engine refused the request",
                        "The engine did not answer"];
                    let is_told = tells.iter().any(|told| got.contains(told));
                    assert_eq!(is_told, now != Does::Answers, "{what}: {got}");
                }
            }
        }
    }
    assert_eq!(engine.got().len(), asked, "each of them was at the engine");
    assert!(engine.bodies().iter().all(|body| body.contains(r"C:\\Users\\ben-q7x")));

    // Nor in what is told without a request.
    let mut list = Client::connect(a.port);
    list.send(local("GET /v1/models").replacen("\r\n", &format!("\r\n{close}"), 1));
    let list = all_of(list);
    assert!(list.contains(MODEL), "{list}");
    assert_clean("the list of models", &list);
    let mut status = member.ask(ben, &format!("GET {STATUS_PATH} HTTP/1.1\r\nHost: b\r\n\r\n"));
    let head = format!("{:?}", status.head().unwrap().headers);
    let line = status.piece().unwrap().unwrap();
    assert!(line.contains(MODEL), "{line}");
    assert_clean("Ben's status", &(head + &line));
    let mut known = Snapshot::clone(&a.latest());
    // Her own folder, which she may read.
    known.settings_folder.path = "her own".into();
    assert_clean("what Anna's app knows", &format!("{known:?}"));
}
