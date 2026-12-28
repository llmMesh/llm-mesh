//! The command line.
//!
//! No error repeats what was typed: any of it may be an invite code in the wrong place.

use std::ffi::OsString;
use std::fmt;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::time::Duration;

use mesh_net::{InviteCode, InviteError, TestSwitches, wire};

use crate::answer::Answer;
use crate::ask::{Ask, Prompt};

#[derive(Debug)]
pub enum Command {
    Help,
    New,
    Run(Box<Run>),
    Ask(Box<Run>, Ask),
    Answer(Box<Run>, Answer),
}

/// How a node is run, for whatever purpose.
#[derive(Debug)]
pub struct Run {
    pub code: InviteCode,
    pub dir: PathBuf,
    /// Until told to stop if there is none.
    pub hold: Option<Duration>,
    pub label: Option<String>,
    pub port_mapping: bool,
    pub switches: TestSwitches,
    pub expect_none: bool,
}

/// Positions count the arguments from 1.
#[derive(Debug, PartialEq)]
pub enum UsageError {
    NoCommand,
    Unknown {
        position: usize,
    },
    Missing(&'static str),
    NoValue(&'static str),
    Repeated(&'static str),
    HoldSecs,
    WaitSecs,
    AnswerSecs,
    MaxTokens,
    /// What is given for the option holds an invite code.
    HoldsCode(&'static str),
    Model,
    NotText(&'static str),
    Label,
    LabelIsCode,
    Code(InviteError),
}

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCommand => f.write_str("say `new`, `run`, `ask` or `answer`"),
            Self::Unknown { position } => write!(f, "argument {position} is not known here"),
            Self::Missing(option) => write!(f, "{option} is missing"),
            Self::NoValue(option) => write!(f, "{option} needs a value"),
            Self::Repeated(option) => write!(f, "{option} is given twice"),
            Self::HoldSecs => f.write_str("--hold-secs needs a whole number of seconds"),
            Self::WaitSecs => f.write_str("--wait-secs needs a whole number of seconds"),
            Self::AnswerSecs => f.write_str("--answer-secs needs a whole number of seconds"),
            Self::MaxTokens => f.write_str("--max-tokens needs a whole number from 1"),
            Self::HoldsCode(option) => write!(f, "{option} has an invite code in it"),
            Self::Model => write!(
                f,
                "--model needs a name of 1 to {} characters without control characters",
                wire::MAX_MODEL_NAME
            ),
            Self::NotText(option) => write!(f, "{option} is not Unicode text"),
            Self::Label => f.write_str("--label takes letters, digits, '-' and '_' only"),
            Self::LabelIsCode => f.write_str("--label is an invite code, and a label is printed"),
            Self::Code(error) => write!(f, "--code: {error}"),
        }
    }
}

/// How long a member that has the model is waited for if nothing else is said.
const WAIT: Duration = Duration::from_secs(120);
/// How long its answer is waited for if nothing else is said.
const ANSWER: Duration = Duration::from_secs(300);

/// Of `run`. The other two commands have all but the last.
const FLAGS: [&str; 5] = [
    "--no-port-mapping",
    "--ipv4-only",
    "--relay-first",
    "--no-lan",
    "--expect-none",
];

/// `args` without the name of the program.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, UsageError> {
    let mut args = args.into_iter().enumerate().map(|(i, arg)| (i + 1, arg));
    let Some((position, command)) = args.next() else {
        return Err(UsageError::NoCommand);
    };
    match command.to_str() {
        Some("--help" | "-h") => Ok(Command::Help),
        Some("new") => match args.next() {
            None => Ok(Command::New),
            Some((position, _)) => Err(UsageError::Unknown { position }),
        },
        Some("run") => {
            let values = ["--code", "--dir", "--hold-secs", "--label"];
            let Some(mut given) = Given::read(args, &values, &FLAGS)? else {
                return Ok(Command::Help);
            };
            Ok(Command::Run(run(&mut given)?))
        }
        Some("ask") => {
            let values = [
                "--code",
                "--dir",
                "--label",
                "--model",
                "--prompt",
                "--wait-secs",
                "--answer-secs",
                "--max-tokens",
            ];
            let Some(mut given) = Given::read(args, &values, &FLAGS[..4])? else {
                return Ok(Command::Help);
            };
            let run = run(&mut given)?;
            let ask = Ask {
                model: model(&mut given)?,
                prompt: prompt(&mut given)?,
                wait: secs(&mut given, "--wait-secs", UsageError::WaitSecs)?.unwrap_or(WAIT),
                answer: secs(&mut given, "--answer-secs", UsageError::AnswerSecs)?
                    .unwrap_or(ANSWER),
                max_tokens: max_tokens(&mut given)?,
            };
            Ok(Command::Ask(run, ask))
        }
        Some("answer") => {
            let values = ["--code", "--dir", "--hold-secs", "--label", "--model"];
            let flags = [&FLAGS[..4], &["--slow"]].concat();
            let Some(mut given) = Given::read(args, &values, &flags)? else {
                return Ok(Command::Help);
            };
            let run = run(&mut given)?;
            let answer = Answer {
                model: model(&mut given)?,
                slow: given.has("--slow"),
            };
            Ok(Command::Answer(run, answer))
        }
        _ => Err(UsageError::Unknown { position }),
    }
}

/// The options of a command, as they were typed.
struct Given {
    values: Vec<(&'static str, OsString)>,
    flags: Vec<&'static str>,
}

impl Given {
    /// `values` and `flags`: what the command knows. `None` if help is asked for.
    fn read(
        mut args: impl Iterator<Item = (usize, OsString)>,
        values: &[&'static str],
        flags: &[&'static str],
    ) -> Result<Option<Self>, UsageError> {
        let mut given = Self {
            values: Vec::new(),
            flags: Vec::new(),
        };
        while let Some((position, arg)) = args.next() {
            let named = |name: &&&'static str| arg.to_str() == Some(**name);
            if arg
                .to_str()
                .is_some_and(|arg| matches!(arg, "--help" | "-h"))
            {
                return Ok(None);
            } else if let Some(&option) = values.iter().find(named) {
                let (_, value) = args.next().ok_or(UsageError::NoValue(option))?;
                if given.values.iter().any(|(other, _)| *other == option) {
                    return Err(UsageError::Repeated(option));
                }
                given.values.push((option, value));
            } else if let Some(&flag) = flags.iter().find(named) {
                given.flags.push(flag);
            } else {
                return Err(UsageError::Unknown { position });
            }
        }
        Ok(Some(given))
    }

    fn take(&mut self, option: &str) -> Option<OsString> {
        let at = self.values.iter().position(|(other, _)| *other == option)?;
        Some(self.values.swap_remove(at).1)
    }

    fn has(&self, flag: &str) -> bool {
        self.flags.contains(&flag)
    }
}

/// What every command that runs a node takes.
fn run(given: &mut Given) -> Result<Box<Run>, UsageError> {
    let code = given.take("--code").ok_or(UsageError::Missing("--code"))?;
    // What is not Unicode becomes a character that no code has.
    let code = InviteCode::parse(&code.to_string_lossy()).map_err(UsageError::Code)?;
    let dir = given.take("--dir").ok_or(UsageError::Missing("--dir"))?;
    if dir.is_empty() {
        return Err(UsageError::NoValue("--dir"));
    }
    let hold = secs(given, "--hold-secs", UsageError::HoldSecs)?;
    let label = given
        .take("--label")
        .map(|label| {
            let label = label.into_string().map_err(|_| UsageError::Label)?;
            let fits = |c: char| c.is_ascii_alphanumeric() || "-_".contains(c);
            let good = !label.is_empty() && label.chars().all(fits);
            if InviteCode::parse(&label).is_ok() {
                return Err(UsageError::LabelIsCode);
            }
            good.then_some(label).ok_or(UsageError::Label)
        })
        .transpose()?;
    let mut switches = TestSwitches::default();
    switches.ipv4_only = given.has("--ipv4-only");
    switches.relay_first = given.has("--relay-first");
    switches.no_lan = given.has("--no-lan");
    Ok(Box::new(Run {
        code,
        dir: dir.into(),
        hold,
        label,
        port_mapping: !given.has("--no-port-mapping"),
        switches,
        expect_none: given.has("--expect-none"),
    }))
}

fn secs(
    given: &mut Given,
    option: &str,
    error: UsageError,
) -> Result<Option<Duration>, UsageError> {
    let Some(secs) = given.take(option) else {
        return Ok(None);
    };
    let secs = secs.to_str().and_then(|secs| secs.parse::<u32>().ok());
    let secs = secs.ok_or(error)?;
    Ok(Some(Duration::from_secs(secs.into())))
}

fn max_tokens(given: &mut Given) -> Result<Option<NonZeroU32>, UsageError> {
    let Some(count) = given.take("--max-tokens") else {
        return Ok(None);
    };
    let count = count.to_str().and_then(|count| count.parse().ok());
    count.map(Some).ok_or(UsageError::MaxTokens)
}

/// Any text, as long as there is no code in it: it goes to another machine.
fn text(given: &mut Given, option: &'static str) -> Result<String, UsageError> {
    let text = given.take(option).ok_or(UsageError::Missing(option))?;
    let text = text
        .into_string()
        .map_err(|_| UsageError::NotText(option))?;
    if InviteCode::find_in(&text).is_some() {
        return Err(UsageError::HoldsCode(option));
    }
    Ok(text)
}

/// One that a status and a header can hold.
fn model(given: &mut Given) -> Result<String, UsageError> {
    let name = text(given, "--model")?;
    let name = name.trim();
    let is_good = (1..=wire::MAX_MODEL_NAME).contains(&name.chars().count())
        && !name.chars().any(char::is_control);
    is_good.then(|| name.into()).ok_or(UsageError::Model)
}

fn prompt(given: &mut Given) -> Result<Prompt, UsageError> {
    let prompt = text(given, "--prompt")?;
    if prompt.is_empty() {
        return Err(UsageError::NoValue("--prompt"));
    }
    Ok(Prompt(prompt))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fixed public example of the design.
    const CODE: &str = "0400-20G3-0G2G-C1R8-1450-P30D-1R7M-WRRP";

    fn of(args: &[&str]) -> Result<Command, UsageError> {
        parse(args.iter().map(OsString::from))
    }

    fn run_of(args: &[&str]) -> Run {
        let args = [&["run", "--code", CODE, "--dir", "folder"], args].concat();
        match of(&args) {
            Ok(Command::Run(run)) => *run,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn defaults() {
        let run = run_of(&[]);
        assert_eq!(run.code.to_string(), CODE);
        assert_eq!(run.dir, PathBuf::from("folder"));
        assert_eq!((run.hold, run.label), (None, None));
        assert!(run.port_mapping && !run.expect_none);
        let switches = run.switches;
        assert!(!switches.allow_loopback && !switches.ipv4_only);
        assert!(!switches.relay_first && !switches.no_lan);
    }

    #[test]
    fn each_option_sets_its_own_value() {
        let run = run_of(&["--hold-secs", "400", "--label", "pc-1"]);
        assert_eq!(run.hold, Some(Duration::from_secs(400)));
        assert_eq!(run.label.as_deref(), Some("pc-1"));
        for (index, flag) in FLAGS.iter().enumerate() {
            let run = run_of(&[flag]);
            let set = [
                !run.port_mapping,
                run.switches.ipv4_only,
                run.switches.relay_first,
                run.switches.no_lan,
                run.expect_none,
            ];
            let expected: [bool; 5] = std::array::from_fn(|other| other == index);
            assert_eq!(set, expected, "{flag}");
        }
    }

    #[test]
    fn a_code_is_taken_as_people_paste_it() {
        for typed in [
            CODE.to_lowercase(),
            CODE.replace('-', ""),
            CODE.replace('-', " "),
            format!("  {CODE}\r\n"),
            CODE.replace('0', "O").replace('1', "l"),
        ] {
            let command = of(&["run", "--dir", "folder", "--code", &typed]);
            let Ok(Command::Run(run)) = command else {
                panic!("{typed:?}: {command:?}");
            };
            assert_eq!(run.code.to_string(), CODE);
        }
        // A dash from a chat app.
        let typed = CODE.replacen('-', "\u{2014}", 1);
        let error = of(&["run", "--dir", "folder", "--code", &typed]).unwrap_err();
        let expected = InviteCode::parse(&typed).unwrap_err();
        assert_eq!(error, UsageError::Code(expected));
    }

    #[test]
    fn what_makes_no_sense_is_refused() {
        let with = |args: &[&str]| {
            let args = [&["run", "--code", CODE, "--dir", "folder"], args].concat();
            of(&args).unwrap_err()
        };
        assert_eq!(of(&[]).unwrap_err(), UsageError::NoCommand);
        let unknown = |position| UsageError::Unknown { position };
        assert_eq!(of(&["old"]).unwrap_err(), unknown(1));
        assert_eq!(of(&["new", "x"]).unwrap_err(), unknown(2));
        assert_eq!(with(&["--fast"]), unknown(6));
        assert_eq!(with(&["--label", "-", "x"]), unknown(8));
        assert_eq!(with(&["--dir", "x"]), UsageError::Repeated("--dir"));
        assert_eq!(with(&["--label"]), UsageError::NoValue("--label"));
        for label in ["", "a b", "a=b", "10.0.0.1"] {
            assert_eq!(with(&["--label", label]), UsageError::Label);
        }
        for secs in ["", "-1", "1.5", "soon"] {
            assert_eq!(with(&["--hold-secs", secs]), UsageError::HoldSecs);
        }
        let missing = |option| UsageError::Missing(option);
        assert_eq!(of(&["run", "--dir", "x"]).unwrap_err(), missing("--code"));
        assert_eq!(of(&["run", "--code", CODE]).unwrap_err(), missing("--dir"));
        let empty = of(&["run", "--code", CODE, "--dir", ""]).unwrap_err();
        assert_eq!(empty, UsageError::NoValue("--dir"));
    }

    /// It would be printed, and end up wherever the output is kept.
    #[test]
    fn a_label_that_is_a_code_is_refused_and_not_repeated() {
        let typed = [
            CODE.to_string(),
            CODE.to_lowercase(),
            CODE.replace('-', ""),
            CODE.replace('0', "O").replace('1', "l"),
        ];
        for label in &typed {
            let args = ["run", "--code", CODE, "--dir", "folder", "--label", label];
            // Not `unwrap_err` or `assert_eq!`, which would print the label.
            let Err(error) = of(&args) else {
                panic!("it is taken as a label");
            };
            assert_eq!(error, UsageError::LabelIsCode);
            assert!(!error.to_string().contains(label.as_str()));
        }
        // One that only looks like a code is a label.
        let label = "0400-20G3-0G2G-C1R8-1450-P30D-1R7M-WRR0";
        assert_eq!(run_of(&["--label", label]).label.as_deref(), Some(label));
    }

    const ASK: [&str; 5] = ["ask", "--code", CODE, "--dir", "folder"];
    const ANSWER: [&str; 5] = ["answer", "--code", CODE, "--dir", "folder"];

    fn ask_of(args: &[&str]) -> Result<(Run, Ask), UsageError> {
        match of(&[&ASK, args].concat())? {
            Command::Ask(run, ask) => Ok((*run, ask)),
            other => panic!("{other:?}"),
        }
    }

    fn answer_of(args: &[&str]) -> Result<(Run, Answer), UsageError> {
        match of(&[&ANSWER, args].concat())? {
            Command::Answer(run, answer) => Ok((*run, answer)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn what_is_asked() {
        let (run, ask) = ask_of(&["--model", " Qwen 2B ", "--prompt", "hello  you"]).unwrap();
        assert_eq!(run.code.to_string(), CODE);
        assert_eq!((run.dir, run.hold), (PathBuf::from("folder"), None));
        assert!(run.port_mapping && !run.expect_none);
        assert_eq!(ask.model, "Qwen 2B");
        assert_eq!(ask.prompt.0, "hello  you");
        assert_eq!(ask.wait, Duration::from_secs(120));
        assert_eq!(ask.answer, Duration::from_secs(300));
        assert_eq!(ask.max_tokens, None);
        let args = ["--max-tokens", "40", "--model", "x", "--prompt", "y"];
        assert_eq!(ask_of(&args).unwrap().1.max_tokens, NonZeroU32::new(40));
        let args = ["--answer-secs", "5", "--model", "x", "--prompt", "y"];
        assert_eq!(ask_of(&args).unwrap().1.answer, Duration::from_secs(5));
        let more = [
            "--model",
            "x",
            "--prompt",
            "y",
            "--wait-secs",
            "7",
            "--label",
            "pc",
        ];
        let (run, ask) = ask_of(&[&more[..], &FLAGS[..4]].concat()).unwrap();
        assert_eq!(ask.wait, Duration::from_secs(7));
        assert_eq!(run.label.as_deref(), Some("pc"));
        let test = run.switches;
        assert!(!run.port_mapping && test.ipv4_only && test.relay_first && test.no_lan);
    }

    #[test]
    fn what_answers() {
        let (run, answer) = answer_of(&["--model", "Qwen 2B"]).unwrap();
        assert_eq!((run.hold, run.label), (None, None));
        assert_eq!((answer.model.as_str(), answer.slow), ("Qwen 2B", false));
        let more = ["--slow", "--no-lan", "--hold-secs", "9", "--model", "x"];
        let (run, answer) = answer_of(&more).unwrap();
        assert_eq!(run.hold, Some(Duration::from_secs(9)));
        assert!(run.switches.no_lan && run.port_mapping && answer.slow);
    }

    #[test]
    fn what_makes_no_sense_to_ask_or_answer_is_refused() {
        let ask = |args: &[&str]| ask_of(args).map(drop).unwrap_err();
        let answer = |args: &[&str]| answer_of(args).map(drop).unwrap_err();
        let missing = |option| UsageError::Missing(option);
        assert_eq!(ask(&["--prompt", "x"]), missing("--model"));
        assert_eq!(ask(&["--model", "x"]), missing("--prompt"));
        assert_eq!(answer(&[]), missing("--model"));
        assert_eq!(of(&["ask", "--dir", "x"]).unwrap_err(), missing("--code"));
        assert_eq!(
            of(&["answer", "--code", CODE]).unwrap_err(),
            missing("--dir")
        );

        // What belongs to another command.
        let unknown = |position| UsageError::Unknown { position };
        let good = ["--model", "x", "--prompt", "y"];
        for other in ["--slow", "--expect-none", "--hold-secs"] {
            assert_eq!(ask(&[&good[..], &[other]].concat()), unknown(10), "{other}");
        }
        for other in [
            "--prompt",
            "--wait-secs",
            "--answer-secs",
            "--max-tokens",
            "--expect-none",
        ] {
            assert_eq!(
                answer(&[&good[..2], &[other]].concat()),
                unknown(8),
                "{other}"
            );
        }
        for other in [
            "--slow",
            "--model",
            "--prompt",
            "--wait-secs",
            "--answer-secs",
        ] {
            let args = ["run", "--code", CODE, "--dir", "folder", other];
            assert_eq!(of(&args).unwrap_err(), unknown(6), "{other}");
        }

        let twice = [&good[..], &["--prompt", "z"]].concat();
        assert_eq!(ask(&twice), UsageError::Repeated("--prompt"));
        assert_eq!(
            ask(&["--model", "x", "--prompt", ""]),
            UsageError::NoValue("--prompt")
        );
        for secs in ["", "-1", "1.5", "soon"] {
            let args = [&good[..], &["--wait-secs", secs]].concat();
            assert_eq!(ask(&args), UsageError::WaitSecs);
            let args = [&good[..], &["--answer-secs", secs]].concat();
            assert_eq!(ask(&args), UsageError::AnswerSecs);
        }
        for count in ["", "0", "-1", "1.5", "few"] {
            let args = [&good[..], &["--max-tokens", count]].concat();
            assert_eq!(ask(&args), UsageError::MaxTokens, "{count:?}");
        }
        // A status could not say it, nor a header.
        for name in ["", "  ", "a\nb", "a\u{7f}b", &"x".repeat(256)] {
            assert_eq!(answer(&["--model", name]), UsageError::Model, "{name:?}");
            assert_eq!(ask(&["--model", name, "--prompt", "y"]), UsageError::Model);
        }
        assert!(answer_of(&["--model", &"é".repeat(255)]).is_ok());
    }

    /// Both would go to another machine, and the name into the output.
    #[test]
    fn a_code_in_the_place_of_a_model_or_a_prompt_is_refused_and_not_repeated() {
        let spread = format!("join {} now", CODE.replace('-', " ").to_lowercase());
        for code in [CODE, &spread] {
            for (args, option) in [
                (vec!["ask", "--model", code, "--prompt", "x"], "--model"),
                (vec!["ask", "--model", "x", "--prompt", code], "--prompt"),
                (vec!["answer", "--model", code], "--model"),
            ] {
                let args = [&args[..], &["--code", CODE, "--dir", "folder"]].concat();
                // Not `unwrap_err` or `assert_eq!`, which would print it.
                let Err(error) = of(&args) else {
                    panic!("it is taken for a value of {option}");
                };
                assert_eq!(error, UsageError::HoldsCode(option));
                assert!(!error.to_string().contains(code));
            }
        }
    }

    #[test]
    fn debug_does_not_show_the_prompt() {
        let args = [&ASK[..], &["--model", "x", "--prompt", "marker"]].concat();
        let shown = format!("{:?}", of(&args).unwrap());
        assert!(shown.contains("Ask"), "{shown}");
        assert!(!shown.contains("marker"), "{shown}");
    }

    #[test]
    fn help_is_given_wherever_it_is_asked_for() {
        for args in [
            &["--help"][..],
            &["-h"],
            &["run", "--no-lan", "--help"],
            &["ask", "--help"],
            &["answer", "--slow", "-h"],
        ] {
            assert!(matches!(of(args), Ok(Command::Help)), "{args:?}");
        }
    }
}
