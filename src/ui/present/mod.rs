//! How state reads on screen: the words, sizes and addresses the views show.

pub mod engines;
pub mod network;
pub mod update;

use std::path::Path;
use std::time::Duration;

use crate::core::state::{
    Activity, AskedBy, EndpointState, MachineName, Notice, RequestRow, RequestState, ServedBy,
    Settings, SettingsField, Snapshot, port_sentence,
};
use crate::ui::app::Page;

/// The page that the app opens on. With neither an engine nor a network there is nothing to use,
/// and an engine is the first thing to get.
pub fn first_page(s: &Snapshot) -> Page {
    let has_nothing = s.engines.is_empty() && s.network.networks.is_empty();
    if has_nothing { Page::Engines } else { Page::Network }
}

/// The endpoint as shown, or what is wrong with it.
pub fn endpoint_text(e: &EndpointState) -> String {
    match e {
        EndpointState::Listening { port } => format!("127.0.0.1:{port}/v1"),
        EndpointState::Unavailable { port, reason } => port_sentence(*port, *reason),
    }
}

/// The address to give to other apps; `None` when nothing of ours answers there.
pub fn endpoint_url(e: &EndpointState) -> Option<String> {
    match e {
        EndpointState::Listening { .. } => Some(format!("http://{}", endpoint_text(e))),
        EndpointState::Unavailable { .. } => None,
    }
}

/// Stands where there is nothing to show.
pub const DASH: &str = "—";

/// Said instead of the table while there are no requests.
pub const ACTIVITY_EMPTY: &str = "Requests to your endpoint show up here.";

/// The values of the Activity page's tiles.
pub struct ActivityTiles {
    pub in_flight: String,
    pub queued: String,
    pub average: String,
}

pub fn activity_tiles(a: &Activity) -> ActivityTiles {
    ActivityTiles {
        in_flight: a.in_flight.to_string(),
        queued: a.queued.to_string(),
        average: token_speed(a.average_tokens_per_sec, true),
    }
}

/// How the result of a request looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Normal,
    /// Goes with a dot.
    Busy,
    Muted,
    Danger,
}

/// What each cell of a request's row says.
pub struct RequestCells {
    pub time: String,
    pub model: String,
    pub from: MachineName,
    pub served_by: MachineName,
    /// Who else can have read it, if somebody can.
    pub served_by_hint: Option<String>,
    pub duration: String,
    pub speed: String,
    pub result: String,
    /// The same for a narrow window, where the end of the longest one would be cut off.
    pub result_short: String,
    pub tone: Tone,
}

/// What stands where the name of another machine can stand.
fn unmarked(name: &str) -> MachineName {
    MachineName { name: name.into(), mark: None }
}

pub fn request_cells(row: &RequestRow) -> RequestCells {
    let (result, tone) = request_result(row);
    RequestCells {
        time: format!("{:02}:{:02}:{:02}", row.at.hour, row.at.minute, row.at.second),
        model: row.model.clone().unwrap_or_else(|| DASH.into()),
        from: match &row.asked_by {
            AskedBy::You => unmarked("You"),
            AskedBy::Machine(name) => name.clone(),
        },
        served_by: match &row.served_by {
            None => unmarked(DASH),
            Some(ServedBy::ThisMachine) => unmarked("This machine"),
            Some(ServedBy::Machine(name)) => name.clone(),
        },
        served_by_hint: also_sent_to(row),
        duration: row.duration.map_or_else(|| DASH.into(), format_duration),
        speed: token_speed(row.tokens_per_sec, row.tokens_exact),
        result_short: match (row.state, row.tokens) {
            // The others say what the number counts.
            (RequestState::Generating, Some(count)) => {
                format!("Generating · {}{count}", tilde(row.tokens_exact))
            }
            _ => result.clone(),
        },
        result,
        tone,
    }
}

fn also_sent_to(row: &RequestRow) -> Option<String> {
    let names: Vec<_> = row.also_sent_to.iter().map(|machine| machine.name.as_str()).collect();
    let start = if row.served_by.is_some() { "Also sent to" } else { "Sent to" };
    (!names.is_empty()).then(|| format!("{start} {}", names.join(", ")))
}

fn request_result(row: &RequestRow) -> (String, Tone) {
    let with_tokens = |word: &str| match row.tokens {
        None => word.into(),
        Some(count) => {
            let unit = if count == 1 { "token" } else { "tokens" };
            format!("{word} · {}{count} {unit}", tilde(row.tokens_exact))
        }
    };
    match row.state {
        RequestState::Queued => ("Queued".into(), Tone::Muted),
        RequestState::Waiting => ("Waiting".into(), Tone::Muted),
        RequestState::Generating => (with_tokens("Generating"), Tone::Busy),
        RequestState::Done => (with_tokens("Done"), Tone::Normal),
        RequestState::Cancelled => ("Cancelled".into(), Tone::Muted),
        RequestState::Refused { status } => (format!("Refused · {status}"), Tone::Danger),
        RequestState::Failed { status } => (format!("Failed · {status}"), Tone::Danger),
        RequestState::CutOff => ("Failed · cut off".into(), Tone::Danger),
    }
}

/// Goes before a figure that is not exact.
fn tilde(exact: bool) -> &'static str {
    if exact { "" } else { "~" }
}

fn token_speed(tokens_per_sec: Option<f32>, exact: bool) -> String {
    match tokens_per_sec {
        Some(speed) => format!("{}{speed:.1} tok/s", tilde(exact)),
        None => DASH.into(),
    }
}

/// Rounded before the unit is chosen, so that it never reads "60.0 s" or "1 min 60 s".
fn format_duration(duration: Duration) -> String {
    let millis = duration.as_millis();
    let tenths = (millis + 50) / 100;
    if tenths < 600 {
        format!("{}.{} s", tenths / 10, tenths % 10)
    } else {
        let seconds = (millis + 500) / 1000;
        format!("{} min {:02} s", seconds / 60, seconds % 60)
    }
}

/// Text around a path, prepared so that a path too long for one line breaks at its separators.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathText {
    /// For a screen reader.
    pub plain: String,
    /// For the screen. It has invisible characters that `plain` has not.
    pub shown: String,
}

impl PathText {
    pub fn new(before: &str, path: &Path, after: &str) -> Self {
        let path = path.display().to_string();
        let breakable = breakable_path(&path);
        Self {
            plain: format!("{before}{path}{after}"),
            shown: format!("{before}{breakable}{after}"),
        }
    }
}

/// Lets a line end here.
const MAY_BREAK: char = '\u{200b}';
/// Keeps a line from ending here.
const NO_BREAK: char = '\u{2060}';

/// `path` with invisible characters that let a line end after a separator and nowhere else, and
/// not after the root (`E:\`, `/`), which would be left alone at the end of a line. A name
/// wider than a whole line is still broken somewhere.
fn breakable_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() * 2);
    let is_separator = |c| c == '\\' || c == '/';
    let drive = if path.as_bytes().get(1) == Some(&b':') { 2 } else { 0 };
    let first_name = path[drive..].find(|c| !is_separator(c)).map_or(path.len(), |ix| drive + ix);
    let mut chars = path.char_indices().peekable();
    while let Some((ix, c)) = chars.next() {
        out.push(c);
        let Some(&(_, next)) = chars.peek() else { break };
        if ix >= first_name && is_separator(c) && !is_separator(next) {
            out.push(MAY_BREAK);
        } else if could_break_between(c, next) {
            out.push(NO_BREAK);
        }
    }
    out
}

/// Whether line breaking, left alone, could end a line between these. Says yes too often rather
/// than too rarely, but not before a character that combines with the one before it.
fn could_break_between(a: char, b: char) -> bool {
    const FIRST_EAST_ASIAN: char = '\u{2e80}'; // written without spaces, so breaks anywhere
    let in_word = |c: char| c.is_alphanumeric() && c < FIRST_EAST_ASIAN;
    let may_combine = !b.is_ascii() && !b.is_alphanumeric();
    !may_combine && !(in_word(a) && in_word(b))
}

/// A notice as it is read.
pub fn notice(notice: &Notice) -> PathText {
    match notice {
        Notice::SettingsNotSaved { path } => {
            PathText::new("Settings could not be saved to ", path, ".")
        }
        Notice::SettingsSetAside { kept_as } => PathText::new(
            "Your settings file could not be read and was kept as ",
            kept_as,
            ".",
        ),
        Notice::NetworksNotSaved { path } => {
            PathText::new("Your networks could not be saved to ", path, ".")
        }
        Notice::NetworksSetAside { path } => PathText::new(
            "The file with your networks could not be read and was kept as ",
            path,
            ".",
        ),
        Notice::EngineKeysNotSaved => {
            PathText::new("Your engine keys could not be saved.", Path::new(""), "")
        }
        Notice::EngineKeysSetAside { path } => PathText::new(
            "Your engine keys could not be read. The file was kept as ",
            path,
            ".",
        ),
    }
}

/// What the Settings form's fields hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsText {
    pub name: String,
    pub port: String,
    pub port_mapping: bool,
    /// In the form only where updates are offered; kept as it is saved otherwise.
    pub look_for_updates: bool,
}

impl SettingsText {
    pub fn of(settings: &Settings) -> Self {
        Self {
            name: settings.display_name.clone(),
            port: settings.port.to_string(),
            port_mapping: settings.port_mapping,
            look_for_updates: settings.look_for_updates,
        }
    }

    /// The settings to send to the core, which checks them.
    pub fn to_settings(&self) -> Settings {
        Settings {
            display_name: self.name.clone(),
            port: parse_port(&self.port),
            port_mapping: self.port_mapping,
            look_for_updates: self.look_for_updates,
        }
    }
}

/// What the switch for `port_mapping` does.
pub const PORT_MAPPING_HINT: &str =
    "Helps others reach this machine directly; your networks reconnect when you save a change.";

/// What the Settings page says beside the settings folder.
pub const SETTINGS_FOLDER_WARNING: &str =
    "Keep this folder private: it holds your network codes, engine keys and this machine's identity. Don't share it, or the app together with it.";

/// Why the settings are in the per-user folder instead of beside the program.
pub fn settings_fallback(reason: &str) -> String {
    format!(
        "The folder beside the program can't be used, so the settings are in your user folder. {reason}"
    )
}

/// The port typed, or 0, which the core rejects with its message about ports.
fn parse_port(text: &str) -> u16 {
    text.trim().parse().unwrap_or(0)
}

/// The line under a settings field: why its value was rejected.
pub fn field_note(s: &Snapshot, field: SettingsField) -> Option<String> {
    let error = s.settings_error.as_ref().filter(|error| error.field == field)?;
    Some(error.message.clone())
}

/// The name to complete first run with, or what to say when there is none.
pub fn first_run_name(text: &str) -> Result<&str, &'static str> {
    match text.trim() {
        "" => Err("Enter a display name"),
        name => Ok(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::state::{PortProblem, SettingsError, TimeOfDay};

    fn unavailable(reason: PortProblem) -> EndpointState {
        EndpointState::Unavailable { port: 4010, reason }
    }

    #[test]
    fn endpoint_text_for_both_states() {
        assert_eq!(endpoint_text(&EndpointState::Listening { port: 4010 }), "127.0.0.1:4010/v1");
        assert_eq!(endpoint_text(&unavailable(PortProblem::InUse)), "Port 4010 is in use");
    }

    #[test]
    fn each_port_problem_has_its_sentence() {
        for (reason, sentence) in [
            (PortProblem::InUse, "Port 4010 is in use"),
            (PortProblem::NotAllowed, "Port 4010 can't be opened here"),
            (PortProblem::Other, "Port 4010 can't be opened"),
        ] {
            assert_eq!(port_sentence(4010, reason), sentence);
            assert_eq!(endpoint_text(&unavailable(reason)), sentence);
        }
    }

    #[test]
    fn endpoint_url_only_when_listening() {
        assert_eq!(
            endpoint_url(&EndpointState::Listening { port: 4010 }).as_deref(),
            Some("http://127.0.0.1:4010/v1")
        );
        assert_eq!(endpoint_url(&unavailable(PortProblem::InUse)), None);
    }

    #[test]
    fn each_notice_says_what_happened_to_which_file() {
        let not_saved = notice(&Notice::EngineKeysNotSaved);
        assert_eq!(not_saved.plain, "Your engine keys could not be saved.");
        assert_eq!(not_saved.shown, not_saved.plain);
        let path = "D:/cfg/engine-keys.json.bad".into();
        assert_eq!(
            notice(&Notice::EngineKeysSetAside { path }).plain,
            "Your engine keys could not be read. The file was kept as D:/cfg/engine-keys.json.bad."
        );
        assert_eq!(
            notice(&Notice::SettingsNotSaved { path: "D:/cfg/config.json".into() }).plain,
            "Settings could not be saved to D:/cfg/config.json."
        );
        assert_eq!(
            notice(&Notice::SettingsSetAside { kept_as: "D:/cfg/config.json.bad".into() }).plain,
            "Your settings file could not be read and was kept as D:/cfg/config.json.bad."
        );
        assert_eq!(
            notice(&Notice::NetworksNotSaved { path: "D:/cfg/networks.json".into() }).plain,
            "Your networks could not be saved to D:/cfg/networks.json."
        );
        assert_eq!(
            notice(&Notice::NetworksSetAside { path: "D:/cfg/networks.json.bad".into() }).plain,
            "The file with your networks could not be read and was kept as D:/cfg/networks.json.bad."
        );
    }

    /// The text without what steers its line breaks.
    fn visible(text: &str) -> String {
        text.replace([MAY_BREAK, NO_BREAK], "")
    }

    #[test]
    fn a_path_may_break_after_its_separators_only() {
        for (path, parts) in [
            // The root stays with the first name: alone at the end of a line it says nothing.
            (r"E:\my models\new-files", vec![r"E:\my models\", "new-files"]),
            ("D:/a/b.gguf", vec!["D:/a/", "b.gguf"]),
            (r"\\server\share\", vec![r"\\server\", r"share\"]),
            ("/home/ada", vec!["/home/", "ada"]),
            (r"C:\a\/b", vec![r"C:\a\/", "b"]),
            (r"C:\", vec![r"C:\"]),
            ("models", vec!["models"]),
            ("", vec![""]),
        ] {
            let shown = breakable_path(path);
            assert_eq!(visible(&shown), path);
            let shown_parts: Vec<_> = shown.split(MAY_BREAK).map(visible).collect();
            assert_eq!(shown_parts, parts, "{path}");
        }
    }

    #[test]
    fn a_name_in_a_path_is_held_together() {
        let joined = |text: &str| text.replace('|', &NO_BREAK.to_string());
        for (path, expected) in [
            ("my models", "my| |models"),
            ("a-b_c.d", "a|-|b|_|c|.|d"),
            ("E:", "E|:"),
            ("été", "été"),
            ("模型库", "模|型|库"),
            ("e\u{301}a", "e\u{301}|a"), // the accent stays on its letter
        ] {
            assert_eq!(breakable_path(path), joined(expected), "{path}");
        }
    }

    fn saved() -> Settings {
        Snapshot::for_tests().settings
    }

    #[test]
    fn port_text_is_a_port_or_zero() {
        for (text, port) in [
            ("5000", 5000),
            ("  5000 ", 5000),
            ("65535", 65535),
            ("65536", 0),
            ("-1", 0),
            ("50 00", 0),
            ("http", 0),
            ("", 0),
        ] {
            assert_eq!(parse_port(text), port, "{text:?}");
        }
    }

    #[test]
    fn settings_text_builds_the_settings_to_save() {
        let text = SettingsText {
            name: "Bea".into(),
            port: " 5000 ".into(),
            port_mapping: false,
            look_for_updates: true,
        };
        let expected = Settings {
            display_name: "Bea".into(),
            port: 5000,
            port_mapping: false,
            look_for_updates: true,
        };
        assert_eq!(text.to_settings(), expected);
    }

    #[test]
    fn settings_text_shows_saved_settings_unchanged() {
        for is_on in [false, true] {
            let settings = Settings { port_mapping: is_on, look_for_updates: !is_on, ..saved() };
            assert_eq!(SettingsText::of(&settings).to_settings(), settings);
        }
    }

    #[test]
    fn an_error_is_noted_on_its_own_field_only() {
        for field in SettingsField::ALL {
            let error = SettingsError { field, message: "No good".into() };
            let s = Snapshot {
                settings_error: Some(error),
                ..Snapshot::for_tests()
            };
            for other in SettingsField::ALL {
                let expected = (other == field).then(|| "No good".to_string());
                assert_eq!(field_note(&s, other), expected, "{other:?} with {field:?} bad");
            }
        }
    }

    #[test]
    fn the_port_field_has_no_note() {
        let mut s = Snapshot::for_tests();
        s.settings.port = 5000; // saved, and served from then on
        assert_eq!(field_note(&s, SettingsField::Port), None);
    }

    #[test]
    fn first_run_needs_a_name() {
        for blank in ["", "   "] {
            assert_eq!(first_run_name(blank), Err("Enter a display name"));
        }
        assert_eq!(first_run_name(" Ada L "), Ok("Ada L"));
    }

    fn request(state: RequestState) -> RequestRow {
        RequestRow {
            id: 1,
            at: TimeOfDay { hour: 9, minute: 41, second: 7 },
            model: Some("Qwen".into()),
            asked_by: AskedBy::You,
            served_by: Some(ServedBy::ThisMachine),
            also_sent_to: Vec::new(),
            state,
            tokens: None,
            tokens_exact: false,
            tokens_per_sec: None,
            duration: None,
        }
    }

    #[test]
    fn tiles_show_counts_and_the_average_or_a_dash() {
        let tiles = |in_flight, queued, average| {
            let ActivityTiles { in_flight, queued, average } = activity_tiles(&Activity {
                in_flight,
                queued,
                average_tokens_per_sec: average,
                ..Default::default()
            });
            [in_flight, queued, average]
        };
        assert_eq!(tiles(1, 2, Some(4.52)), ["1", "2", "4.5 tok/s"]);
        assert_eq!(tiles(0, 0, None), ["0", "0", "—"]);
    }

    #[test]
    fn each_result_has_its_words_and_tone() {
        use RequestState::*;
        for (state, tokens, exact, words, tone) in [
            (Queued, None, false, "Queued", Tone::Muted),
            (Waiting, None, false, "Waiting", Tone::Muted),
            (Generating, None, false, "Generating", Tone::Busy),
            (Generating, Some(37), false, "Generating · ~37 tokens", Tone::Busy),
            (Generating, Some(37), true, "Generating · 37 tokens", Tone::Busy),
            (Generating, Some(1), false, "Generating · ~1 token", Tone::Busy),
            (Done, None, false, "Done", Tone::Normal),
            (Done, Some(52), true, "Done · 52 tokens", Tone::Normal),
            (Done, Some(37), false, "Done · ~37 tokens", Tone::Normal),
            (Done, Some(1), true, "Done · 1 token", Tone::Normal),
            (Done, Some(0), true, "Done · 0 tokens", Tone::Normal),
            (Cancelled, None, false, "Cancelled", Tone::Muted),
            (Cancelled, Some(9), false, "Cancelled", Tone::Muted),
            (Refused { status: 404 }, None, false, "Refused · 404", Tone::Danger),
            (Failed { status: 502 }, None, false, "Failed · 502", Tone::Danger),
            (CutOff, None, false, "Failed · cut off", Tone::Danger),
            (CutOff, Some(9), false, "Failed · cut off", Tone::Danger),
        ] {
            let row = RequestRow { tokens, tokens_exact: exact, ..request(state) };
            let cells = request_cells(&row);
            assert_eq!((cells.result.as_str(), cells.tone), (words, tone), "{row:?}");
        }
    }

    #[test]
    fn durations_read_naturally() {
        for (millis, text) in [
            (0, "0.0 s"),
            (12_400, "12.4 s"),
            (59_900, "59.9 s"),
            (59_949, "59.9 s"),
            (59_950, "1 min 00 s"), // never "60.0 s"
            (60_000, "1 min 00 s"),
            (119_600, "2 min 00 s"), // never "1 min 60 s"
            (125_000, "2 min 05 s"),
            (3_725_000, "62 min 05 s"),
        ] {
            let duration = Some(Duration::from_millis(millis));
            let row = RequestRow { duration, ..request(RequestState::Done) };
            assert_eq!(request_cells(&row).duration, text, "{millis} ms");
        }
        assert_eq!(request_cells(&request(RequestState::Generating)).duration, "—");
    }

    #[test]
    fn speeds_have_one_decimal_and_a_tilde_when_approximate() {
        for (speed, exact, text) in [
            (Some(4.52), true, "4.5 tok/s"),
            (Some(4.4), false, "~4.4 tok/s"),
            (Some(120.0), true, "120.0 tok/s"),
            (None, false, "—"),
            (None, true, "—"),
        ] {
            let row = RequestRow {
                tokens_per_sec: speed,
                tokens_exact: exact,
                ..request(RequestState::Done)
            };
            assert_eq!(request_cells(&row).speed, text);
        }
    }

    #[test]
    fn who_served_a_request_is_named_or_a_dash() {
        for (served_by, text) in [
            (None, "—"),
            (Some(ServedBy::ThisMachine), "This machine"),
            (Some(ServedBy::Machine("Anna".into())), "Anna"),
        ] {
            let row = RequestRow { served_by, ..request(RequestState::Done) };
            assert_eq!(request_cells(&row).served_by.name, text);
        }
    }

    #[test]
    fn whoever_else_got_a_request_is_named_beside_who_served_it() {
        let marked = |mark: &str| MachineName {
            name: format!("Anna · {mark}"),
            mark: Some(format!(" · {mark}")),
        };
        let marc = || Some(ServedBy::Machine("Marc".into()));
        for (served_by, also_sent_to, hint) in [
            (None, vec![], None),
            (marc(), vec![], None),
            (marc(), vec!["Anna".into()], Some("Also sent to Anna")),
            (
                Some(ServedBy::ThisMachine),
                vec!["Anna".into(), "Marc".into()],
                Some("Also sent to Anna, Marc"),
            ),
            (None, vec!["Anna".into(), "Marc".into()], Some("Sent to Anna, Marc")),
            (
                None,
                vec![marked("1a2b"), marked("9aZr")],
                Some("Sent to Anna · 1a2b, Anna · 9aZr"),
            ),
        ] {
            let row = RequestRow { served_by, also_sent_to, ..request(RequestState::Done) };
            assert_eq!(request_cells(&row).served_by_hint.as_deref(), hint, "{row:?}");
        }
    }

    #[test]
    fn who_asked_is_named_too() {
        for (asked_by, text) in [(AskedBy::You, "You"), (AskedBy::Machine("Anna".into()), "Anna")] {
            let row = RequestRow { asked_by, ..request(RequestState::Done) };
            assert_eq!(request_cells(&row).from.name, text);
        }
    }

    #[test]
    fn a_running_request_can_say_its_tokens_in_less_room() {
        for (state, tokens, short) in [
            (RequestState::Generating, Some(1234), "Generating · ~1234"),
            (RequestState::Generating, None, "Generating"),
            (RequestState::Done, Some(1234), "Done · ~1234 tokens"),
            (RequestState::CutOff, Some(1234), "Failed · cut off"),
        ] {
            let row = RequestRow { tokens, tokens_exact: false, ..request(state) };
            assert_eq!(request_cells(&row).result_short, short);
        }
    }

    /// The name stays when the request has ended, whatever became of it.
    #[test]
    fn a_request_sent_to_a_member_waits_and_keeps_its_name() {
        for (state, result) in [
            (RequestState::Waiting, "Waiting"),
            (RequestState::Done, "Done"),
            (RequestState::Cancelled, "Cancelled"),
            (RequestState::CutOff, "Failed · cut off"),
        ] {
            let served_by = Some(ServedBy::Machine("Anna".into()));
            let cells = request_cells(&RequestRow { served_by, ..request(state) });
            assert_eq!((cells.served_by.name.as_str(), cells.result.as_str()), ("Anna", result));
        }
    }

    #[test]
    fn a_row_without_a_model_shows_a_dash() {
        let row = request(RequestState::Refused { status: 400 });
        assert_eq!(request_cells(&row).model, "Qwen");
        assert_eq!(request_cells(&RequestRow { model: None, ..row }).model, "—");
    }

    #[test]
    fn time_is_two_digits_each() {
        let mut row = request(RequestState::Done);
        assert_eq!(request_cells(&row).time, "09:41:07");
        row.at = TimeOfDay { hour: 0, minute: 0, second: 0 };
        assert_eq!(request_cells(&row).time, "00:00:00");
        row.at = TimeOfDay { hour: 23, minute: 59, second: 58 };
        assert_eq!(request_cells(&row).time, "23:59:58");
    }
}
