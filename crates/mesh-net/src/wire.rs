//! What two members say to each other over a stream: HTTP/1.1, one request per stream. The names
//! and limits here are all that both ends have to agree on; the HTTP itself is up to whoever uses
//! the streams.

use std::error::Error;
use std::fmt;
use std::time::Duration;

use serde::de::value::MapAccessDeserializer;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

/// `GET` it for the member's status: an answer that stays open, with a line for each status.
pub const STATUS_PATH: &str = "/peer/v2/status";
/// `POST` to one of these to have a model of the member answer. The member's engine gets a body that
/// is made anew of what is known to be harmless in the one that was sent, and whatever could tell
/// about the member's computer is taken out of the answer.
pub const GENERATION_PATHS: [&str; 4] = [
    "/v1/chat/completions",
    "/v1/completions",
    "/v1/responses",
    "/v1/messages",
];
/// Names, in a request to a [generation path](GENERATION_PATHS), the model that is to answer: its
/// name from the member's status, as UTF-8 bytes.
pub const MODEL_HEADER: &str = "mesh-model";

/// Two statuses are at least this far apart.
pub const STATUS_GAP: Duration = Duration::from_secs(1);
/// Without a change, the status is sent again after this long.
pub const STATUS_EVERY: Duration = Duration::from_secs(15);
/// A status that is older says nothing any more.
pub const STATUS_STALE: Duration = Duration::from_secs(45);

/// The longest body, in bytes, of a request to a member.
pub const MAX_BODY: usize = 16 * 1024 * 1024;
/// The longest display name, in `char`s. A longer one is cut.
pub const MAX_NAME: usize = 64;
/// The longest name of a model, in `char`s. A longer one is never cut, for requests are matched on
/// it: it makes the status bad.
pub const MAX_MODEL_NAME: usize = 255;
/// The most models in a status, the first by name. More are left out.
pub const MOST_MODELS: usize = 32;
/// The longest status line in bytes, without the `\n`. The longest that [`PeerStatus::to_line`]
/// makes is well below. That one fits only because its characters are written as they are, and
/// not as `\uXXXX`.
const MAX_LINE: usize = 64 * 1024;

/// What a member says of itself. Goes over the wire through [`Self::to_line`] and [`StatusLines`],
/// which see to the limits.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PeerStatus {
    /// For display. Up to [`MAX_NAME`] characters, of any kind: whoever shows it has to replace those
    /// that control the text or its direction.
    pub name: String,
    /// Whether the machine answers for others.
    pub sharing: bool,
    /// Those that a member can ask for, by name and at most [`MOST_MODELS`]. None when the machine
    /// does not share.
    #[serde(default, deserialize_with = "models_or_none")]
    pub models: Vec<PeerModel>,
    /// Requests with all its engines, its owner's included.
    pub running: u32,
    /// Requests in all its queues, its owner's included.
    pub waiting: u32,
}

/// A model that a member has ready. Its figures are those of the engine that would answer for it,
/// whichever model that is busy with: a request would wait for those too.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PeerModel {
    /// 1 to [`MAX_MODEL_NAME`] characters, none of them a control character: it travels in
    /// [`MODEL_HEADER`].
    pub name: String,
    /// Requests with the engine.
    pub running: u32,
    /// Requests in its queue.
    pub waiting: u32,
    /// The average speed of the model's answers, if there is one yet.
    pub tokens_per_sec: Option<f32>,
}

impl PeerStatus {
    /// The status as JSON and a `\n`, always one that [`StatusLines`] takes. A name that is too long
    /// is cut; a model whose name or speed cannot be used is left out, and so are those beyond the
    /// first [`MOST_MODELS`].
    pub fn to_line(&self) -> Vec<u8> {
        let mut sent = self.clone();
        cut(&mut sent.name);
        sent.models.retain(|model| model.check().is_ok());
        first_by_name(&mut sent.models);
        let mut line = serde_json::to_vec(&sent).expect("texts and numbers can be written");
        line.push(b'\n');
        line
    }

    fn from_line(line: &[u8]) -> Result<Self, BadStatus> {
        // The JSON reader does not look at the bytes of a text that it skips.
        let line = str::from_utf8(line).map_err(|_| BadStatus::NotUtf8)?;
        // The derived reader would also take a list of the fields' values.
        if !line.starts_with('{') {
            return Err(BadStatus::NotStatus);
        }
        let mut status: Self = serde_json::from_str(line).map_err(|_| BadStatus::NotStatus)?;
        status.models.iter().try_for_each(PeerModel::check)?;
        first_by_name(&mut status.models);
        cut(&mut status.name);
        Ok(status)
    }
}

impl PeerModel {
    /// Whether it can be told to a member, and if not, what is wrong with it.
    fn check(&self) -> Result<(), BadStatus> {
        let length = self.name.chars().count();
        if !(1..=MAX_MODEL_NAME).contains(&length) || self.name.chars().any(char::is_control) {
            return Err(BadStatus::ModelName);
        }
        let is_speed = |speed: f32| speed.is_finite() && speed >= 0.0;
        if !self.tokens_per_sec.is_none_or(is_speed) {
            return Err(BadStatus::Speed);
        }
        Ok(())
    }
}

/// Reads the models as a list or `null`.
fn models_or_none<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<PeerModel>, D::Error> {
    let models = Option::<Vec<AsObject>>::deserialize(from)?.unwrap_or_default();
    Ok(models.into_iter().map(|AsObject(model)| model).collect())
}

/// A model that is written as an object. The derived reader would also take a list of the fields'
/// values.
struct AsObject(PeerModel);

impl<'de> Deserialize<'de> for AsObject {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Object;

        impl<'de> Visitor<'de> for Object {
            type Value = PeerModel;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, fields: A) -> Result<Self::Value, A::Error> {
                PeerModel::deserialize(MapAccessDeserializer::new(fields))
            }
        }

        from.deserialize_map(Object).map(Self)
    }
}

/// Puts the models in the order of their names, whatever the case, and keeps the first
/// [`MOST_MODELS`].
fn first_by_name(models: &mut Vec<PeerModel>) {
    models.sort_by_cached_key(|model| (model.name.to_lowercase(), model.name.clone()));
    models.truncate(MOST_MODELS);
}

/// Cuts a display name to [`MAX_NAME`] characters.
fn cut(name: &mut String) {
    if let Some((end, _)) = name.char_indices().nth(MAX_NAME) {
        name.truncate(end);
    }
}

/// Reads the statuses of one stream, in whatever pieces they come. Fields that it does not know are
/// ignored; a speed, or the list of models, that is not there is the same as `null`.
#[derive(Default)]
pub struct StatusLines {
    /// The beginning of a line whose end has yet to come. Never more than [`MAX_LINE`].
    begun: Vec<u8>,
    bad: Option<BadStatus>,
}

/// Shows how much is unfinished, not what: it comes from another machine.
impl fmt::Debug for StatusLines {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatusLines")
            .field("unfinished", &self.begun.len())
            .field("bad", &self.bad)
            .finish()
    }
}

impl StatusLines {
    /// Takes the next bytes of the stream, and returns the statuses that end in them.
    ///
    /// What it returns grows with `bytes`, and takes several times their room. So pass what one read
    /// gave, not a stream that was gathered first, and keep only the last status.
    ///
    /// After an error the stream is of no more use, and every further call returns that error again.
    /// Statuses that came in the same `bytes` before the bad one are lost.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<PeerStatus>, BadStatus> {
        if let Some(bad) = self.bad {
            return Err(bad);
        }
        let statuses = self.read(bytes);
        if let Err(bad) = statuses {
            self.bad = Some(bad);
            self.begun = Vec::new();
        }
        statuses
    }

    fn read(&mut self, bytes: &[u8]) -> Result<Vec<PeerStatus>, BadStatus> {
        let mut statuses = Vec::new();
        for piece in bytes.split_inclusive(|byte| *byte == b'\n') {
            let end = piece.strip_suffix(b"\n");
            let piece = end.unwrap_or(piece);
            if self.begun.len() + piece.len() > MAX_LINE {
                return Err(BadStatus::TooLong);
            }
            self.begun.extend_from_slice(piece);
            if end.is_some() {
                statuses.push(PeerStatus::from_line(&self.begun)?);
                self.begun.clear();
            }
        }
        Ok(statuses)
    }
}

/// What was wrong with a member's status. Quotes nothing of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadStatus {
    /// A line has more than 64 KiB.
    TooLong,
    /// A line is not UTF-8.
    NotUtf8,
    /// A line is not a JSON object with the fields of a status.
    NotStatus,
    /// A model's name is empty, too long, or has a control character.
    ModelName,
    /// A speed is negative or not finite.
    Speed,
}

impl fmt::Display for BadStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TooLong => "a status line is too long",
            Self::NotUtf8 => "a status line is not UTF-8",
            Self::NotStatus => "a status line is not a status",
            Self::ModelName => "a status names a model by a name that cannot be used",
            Self::Speed => "a status gives a speed that cannot be",
        })
    }
}

impl Error for BadStatus {}

#[cfg(test)]
mod tests {
    use super::*;

    const ANNA: &str = r#"{"name":"Anna","sharing":true,"models":[{"name":"Qwen 9B","running":1,"waiting":2,"tokens_per_sec":18.5}],"running":3,"waiting":4}"#;

    fn anna() -> PeerStatus {
        PeerStatus {
            name: "Anna".into(),
            sharing: true,
            models: vec![model("Qwen 9B")],
            running: 3,
            waiting: 4,
        }
    }

    fn model(name: &str) -> PeerModel {
        PeerModel {
            name: name.into(),
            running: 1,
            waiting: 2,
            tokens_per_sec: Some(18.5),
        }
    }

    /// Anna's machine with these models.
    fn having(models: Vec<PeerModel>) -> PeerStatus {
        PeerStatus { models, ..anna() }
    }

    /// What a member makes of `line`, whose end is added.
    fn read(line: impl AsRef<[u8]>) -> Result<Vec<PeerStatus>, BadStatus> {
        StatusLines::default().push(&[line.as_ref(), b"\n"].concat())
    }

    /// What a member makes of a line of `status`.
    fn sent(status: &PeerStatus) -> PeerStatus {
        let line = status.to_line();
        let mut statuses = StatusLines::default().push(&line).unwrap();
        assert_eq!(statuses.len(), 1, "{}", String::from_utf8_lossy(&line));
        statuses.remove(0)
    }

    fn text(line: Vec<u8>) -> String {
        String::from_utf8(line).unwrap()
    }

    /// Anna's line with a field's value replaced.
    fn with(old: &str, new: &str) -> String {
        assert!(ANNA.contains(old));
        ANNA.replace(old, new)
    }

    #[test]
    fn a_line_is_exactly() {
        assert_eq!(text(anna().to_line()), format!("{ANNA}\n"));
        let mut slow = model("Qwen 9B");
        slow.tokens_per_sec = None;
        let expected = with("18.5", "null");
        assert_eq!(text(having(vec![slow]).to_line()), format!("{expected}\n"));
        let bare = having(vec![]);
        let expected = r#"{"name":"Anna","sharing":true,"models":[],"running":3,"waiting":4}"#;
        assert_eq!(text(bare.to_line()), format!("{expected}\n"));
        assert_eq!(sent(&bare), bare);
    }

    #[test]
    fn a_status_round_trips_with_several_models() {
        let free = PeerModel {
            name: "Llama 8B".into(),
            running: 0,
            waiting: 0,
            tokens_per_sec: None,
        };
        let both = having(vec![free.clone(), model("Qwen 9B")]);
        assert_eq!(sent(&both), both);
        // They come by name, whatever the order in which they are given and the case.
        let small = model("qwen 2B");
        let given = having(vec![model("Qwen 9B"), small.clone(), free.clone()]);
        assert_eq!(sent(&given).models, [free, small, model("Qwen 9B")]);
    }

    #[test]
    fn models_beyond_the_32_first_by_name_are_left_out() {
        let numbered = |numbers: std::ops::Range<u32>| -> Vec<_> {
            numbers
                .map(|number| model(&format!("m{number:02}")))
                .collect()
        };
        let mut all = numbered(0..40);
        all.reverse();
        assert_eq!(sent(&having(all.clone())).models, numbered(0..32));
        // One that cannot be sent takes no place.
        all.push(model(""));
        assert_eq!(sent(&having(all)).models, numbered(0..32));
        // Another program may send more.
        let one = &ANNA[ANNA.find("[").unwrap() + 1..ANNA.find("]").unwrap()];
        let many: Vec<_> = (0..40)
            .rev()
            .map(|number| one.replace("Qwen 9B", &format!("m{number:02}")))
            .collect();
        let read = read(with(one, &many.join(","))).unwrap().remove(0);
        assert_eq!(read.models, numbered(0..32));
    }

    #[test]
    fn a_model_with_a_bad_name_or_speed_costs_only_itself_when_sent() {
        let at = |speed| PeerModel {
            tokens_per_sec: Some(speed),
            ..model("bad")
        };
        let too_long = "é".repeat(MAX_MODEL_NAME + 1);
        for bad in [
            model(""),
            model("a\nb"),
            model(&too_long),
            at(-0.5),
            at(f32::INFINITY),
            at(f32::NAN),
        ] {
            let both = having(vec![bad.clone(), model("Qwen 9B")]);
            assert_eq!(sent(&both), anna(), "{bad:?}");
        }
        // Received, one is enough to make the status bad.
        let one = &ANNA[ANNA.find("[").unwrap() + 1..ANNA.find("]").unwrap()];
        for (old, new, error) in [
            ("Qwen 9B", "", BadStatus::ModelName),
            ("Qwen 9B", r"a\nb", BadStatus::ModelName),
            ("Qwen 9B", too_long.as_str(), BadStatus::ModelName),
            ("18.5", "-0.5", BadStatus::Speed),
            ("18.5", "1e39", BadStatus::Speed), // more than an `f32` holds
        ] {
            let both = with(one, &format!("{one},{}", one.replace(old, new)));
            assert_eq!(read(both), Err(error), "{new}");
        }
    }

    #[test]
    fn models_may_be_missing_or_null_but_not_an_object() {
        let list = &ANNA[ANNA.find("[").unwrap()..=ANNA.find("]").unwrap()];
        for none in [
            with(&format!(r#""models":{list},"#), ""),
            with(list, "null"),
        ] {
            assert_eq!(read(&none).unwrap(), [having(vec![])], "{none}");
        }
        let one = &list[1..list.len() - 1];
        for wrong in [one, "{}", "7", r#""Qwen 9B""#, "[null]", r#"["Qwen 9B"]"#] {
            let line = with(list, wrong);
            assert_eq!(read(&line), Err(BadStatus::NotStatus), "{line}");
        }
    }

    #[test]
    fn what_both_ends_agree_on() {
        assert_eq!(STATUS_PATH, "/peer/v2/status");
        assert_eq!(MODEL_HEADER, "mesh-model");
        let times = [STATUS_GAP, STATUS_EVERY, STATUS_STALE];
        assert_eq!(times.map(|time| time.as_secs()), [1, 15, 45]);
        assert_eq!(MAX_BODY, 16_777_216);
        assert_eq!((MAX_NAME, MAX_MODEL_NAME), (64, 255));
        assert_eq!((MOST_MODELS, MAX_LINE), (32, 65_536));
    }

    #[test]
    fn lines_in_any_pieces() {
        let three = [
            anna(),
            PeerStatus {
                // Longer in bytes than in characters, and a line end that is not one.
                name: "Zoë\n🦀".into(),
                ..anna()
            },
            having(vec![]),
        ];
        let bytes = three.each_ref().map(PeerStatus::to_line).concat();
        assert_eq!(StatusLines::default().push(&bytes).unwrap(), three);
        for size in [1, 7, 200] {
            let mut lines = StatusLines::default();
            let pieces = bytes.chunks(size);
            let read: Vec<_> = pieces
                .flat_map(|piece| lines.push(piece).unwrap())
                .collect();
            assert_eq!(read, three, "in pieces of {size}");
        }
    }

    #[test]
    fn an_unknown_field_is_ignored() {
        // Of the machine, and of its model.
        let more = with(r#""running""#, r#""since":[1,{"a":null}],"running""#);
        assert_eq!(read(more).unwrap(), [anna()]);
    }

    #[test]
    fn a_missing_speed_is_none() {
        let mut slow = model("Qwen 9B");
        slow.tokens_per_sec = None;
        let line = with(r#","tokens_per_sec":18.5"#, "");
        assert_eq!(read(line).unwrap(), [having(vec![slow])]);
    }

    #[test]
    fn a_missing_name_or_a_wrong_type_is_bad() {
        for (old, new) in [
            (r#""name":"Anna","#, ""),
            (r#""sharing":true,"#, ""),
            (r#""name":"Qwen 9B","#, ""),
            (r#""Anna""#, "null"),
            ("true", "1"),
            (r#""running":1,"#, ""),
            (r#""running":3,"#, ""),
            (r#""running":1"#, r#""running":-1"#),
            (r#""running":3"#, r#""running":1.5"#),
            (r#""waiting":2"#, r#""waiting":4294967296"#),
            ("18.5", r#""18.5""#),
            ("4}", "4"),
            ("4}", "4}{}"),
            // The fields in their order, without their names.
            (
                r#"{"name":"Qwen 9B","running":1,"waiting":2,"tokens_per_sec":18.5}"#,
                r#"["Qwen 9B",1,2,18.5]"#,
            ),
        ] {
            let line = with(old, new);
            assert_eq!(read(&line), Err(BadStatus::NotStatus), "{line}");
        }
        let listed = r#"["Anna",true,null,3,4]"#;
        let indented = format!(" {ANNA}");
        for line in ["", "null", "7", "Anna", "[]", "{}", listed, &indented] {
            assert_eq!(read(line), Err(BadStatus::NotStatus), "{line}");
        }
    }

    #[test]
    fn a_line_beyond_64_kib_is_bad_before_its_end_arrives() {
        // As long as may be, with a field that nobody knows.
        let long = |length: usize| {
            let fill = "x".repeat(length - ANNA.len() - r#""x":"","#.len());
            with(
                "{\"name\":\"Anna\"",
                &format!(r#"{{"x":"{fill}","name":"Anna""#),
            )
        };
        assert_eq!(long(MAX_LINE).len(), MAX_LINE);
        assert_eq!(read(long(MAX_LINE)).unwrap(), [anna()]);
        assert_eq!(read(long(MAX_LINE + 1)), Err(BadStatus::TooLong));

        let mut lines = StatusLines::default();
        assert_eq!(
            lines.push(long(MAX_LINE + 1)[..MAX_LINE].as_bytes()),
            Ok(vec![])
        );
        assert_eq!(lines.push(b"x"), Err(BadStatus::TooLong));
        // It counts from the last line end.
        let mut lines = StatusLines::default();
        assert_eq!(lines.push(&anna().to_line()).unwrap(), [anna()]);
        assert_eq!(lines.push(&[b'x'; MAX_LINE]), Ok(vec![]));
        assert_eq!(lines.push(b"x"), Err(BadStatus::TooLong));
    }

    #[test]
    fn not_utf8_is_bad() {
        // In a field that is read, and in one that is not.
        for line in [
            with("Anna", "?"),
            with("{\"name\":\"A", "{\"x\":\"?\",\"name\":\"A"),
        ] {
            assert!(read(&line).is_ok(), "{line}");
            let mut line = line.into_bytes();
            let mark = line.iter().position(|byte| *byte == b'?').unwrap();
            line[mark] = 0xff;
            assert_eq!(read(line), Err(BadStatus::NotUtf8));
        }
    }

    #[test]
    fn names() {
        // Each character has 2 bytes.
        let named = |length: usize| PeerStatus {
            name: "é".repeat(length),
            ..anna()
        };
        assert_eq!(sent(&named(64)), named(64));
        assert_eq!(named(65).to_line(), named(64).to_line());
        let line = with("Anna", &named(65).name);
        assert_eq!(read(line).unwrap(), [named(64)]);
        // Whoever shows it cleans it.
        let odd = PeerStatus {
            name: "a\u{1}\u{202e}b".into(),
            ..anna()
        };
        assert_eq!(sent(&odd), odd);

        let longest = having(vec![model(&"é".repeat(255))]);
        assert_eq!(sent(&longest), longest);
        let too_long = "é".repeat(256);
        for (name, escaped) in [
            (too_long.as_str(), too_long.as_str()),
            ("", ""),
            ("a\tb", r"a\tb"),
            ("a\r\nb", r"a\r\nb"),
            ("a\u{7f}b", r"a\u007fb"),
            ("a\u{85}b", r"a\u0085b"),
        ] {
            let line = with("Qwen 9B", escaped);
            assert_eq!(read(line), Err(BadStatus::ModelName), "{escaped}");
            // Not sent, and the rest is.
            let odd = having(vec![model(name)]);
            assert_eq!(sent(&odd), having(vec![]), "{escaped}");
        }

        for written in ["-0.5", "1e39", "-1e39"] {
            let line = with("18.5", written);
            assert_eq!(read(line), Err(BadStatus::Speed), "{written}");
        }
        // No JSON at all, or no number that anyone can hold.
        for written in ["NaN", "1e999"] {
            assert_eq!(read(with("18.5", written)), Err(BadStatus::NotStatus));
        }
    }

    #[test]
    fn the_longest_status_fits_a_line() {
        let busiest = |number: usize| PeerModel {
            // Different ones, by their last character.
            name: "🦀".repeat(MAX_MODEL_NAME - 1) + ["🐀", "🐁"][number % 2],
            running: u32::MAX,
            waiting: u32::MAX,
            tokens_per_sec: Some(f32::MAX),
        };
        let mut models: Vec<_> = (0..MOST_MODELS).map(busiest).collect();
        models.sort_by_key(|model| model.name.clone());
        let longest = PeerStatus {
            name: "\u{1}".repeat(MAX_NAME), // six bytes each
            sharing: false,
            models,
            running: u32::MAX,
            waiting: u32::MAX,
        };
        assert!(longest.to_line().len() <= 65_536);
        assert_eq!(sent(&longest), longest);
    }

    #[test]
    fn nothing_is_read_after_a_bad_line() {
        let mut lines = StatusLines::default();
        let good = anna().to_line();
        // The one before it is lost with it.
        let bytes = [&good, b"Anna\n".as_slice()].concat();
        assert_eq!(lines.push(&bytes), Err(BadStatus::NotStatus));
        assert_eq!(lines.push(&good), Err(BadStatus::NotStatus));
        assert_eq!(lines.push(b""), Err(BadStatus::NotStatus));
    }

    #[test]
    fn debug_shows_how_much_is_unfinished_and_none_of_it() {
        let mut lines = StatusLines::default();
        lines.push(b"{\"name\":").unwrap();
        let expected = "StatusLines { unfinished: 8, bad: None }";
        assert_eq!(format!("{lines:?}"), expected);
    }

    #[test]
    fn an_error_quotes_nothing() {
        for line in [with("true", "\"secret\""), with("Qwen 9B", "secret\\n")] {
            let error = read(line).unwrap_err();
            assert!(!format!("{error} {error:?}").contains("secret"));
        }
    }
}
