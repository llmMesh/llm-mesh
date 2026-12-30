//! How an update reads on screen: the line above the pages, and what Settings says of it.

use crate::core::state::{KnownRelease, UpdateLine, UpdateView};
use crate::update::{UpdateProblem, Version};

/// The page of a release's notes.
pub fn whats_new_url(version: Version) -> String {
    format!("https://github.com/llmMesh/llm-mesh/releases/tag/v{version}")
}

/// The page of the newest release.
pub const DOWNLOAD_PAGE: &str = "https://github.com/llmMesh/llm-mesh/releases/latest";

/// What the switch for `look_for_updates` does.
pub const LOOK_FOR_UPDATES_HINT: &str =
    "Asks GitHub once a day. GitHub sees your internet address.";

/// What one button of the line does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineButton {
    Update,
    WhatsNew(Version),
    NotNow,
    Cancel,
    TryAgain,
    OpenPage,
    Dismiss,
}

/// The words of the line, and its buttons, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineText {
    pub text: String,
    pub buttons: Vec<LineButton>,
}

/// What the line says, and what can be done about it.
pub fn line(line: &UpdateLine) -> LineText {
    match line {
        UpdateLine::Found { version } => LineText {
            text: format!("Version {version} is available."),
            buttons: vec![LineButton::Update, LineButton::WhatsNew(*version), LineButton::NotNow],
        },
        UpdateLine::Downloading { version, percent } => LineText {
            text: format!("Downloading version {version}… {percent} %"),
            buttons: vec![LineButton::Cancel],
        },
        UpdateLine::Waiting { version } => LineText {
            text: format!(
                "Version {version} is ready. The app restarts once the answers in progress are done."
            ),
            buttons: vec![LineButton::Cancel],
        },
        UpdateLine::Restarting => LineText { text: "Restarting…".into(), buttons: Vec::new() },
        UpdateLine::Failed { version, why } => failed(*version, *why),
        UpdateLine::Updated { version } => LineText {
            text: format!("Updated to version {version}."),
            buttons: vec![LineButton::WhatsNew(*version), LineButton::Dismiss],
        },
    }
}

fn failed(version: Version, why: UpdateProblem) -> LineText {
    use UpdateProblem::*;
    let (text, buttons) = match why {
        NoConnection => (
            "The new version couldn't be downloaded. Check your internet connection.".to_string(),
            vec![LineButton::TryAgain, LineButton::Dismiss],
        ),
        BadDownload => (
            "The download was damaged or isn't the real one, so it wasn't installed.".to_string(),
            vec![LineButton::TryAgain, LineButton::Dismiss],
        ),
        FolderNotWritable => (
            "The app can't write to its own folder. Download the new version and replace the \
             program yourself."
                .to_string(),
            vec![LineButton::OpenPage, LineButton::Dismiss],
        ),
        DiskFull => (
            "There isn't enough room on the disk for the new version.".to_string(),
            vec![LineButton::TryAgain, LineButton::Dismiss],
        ),
        SelfCheck => (
            "The new version doesn't run on this computer, so it wasn't installed.".to_string(),
            vec![LineButton::OpenPage, LineButton::Dismiss],
        ),
        OldInTheWay => (
            "Another copy of the app is still running from this folder. Close it and try again."
                .to_string(),
            vec![LineButton::TryAgain, LineButton::Dismiss],
        ),
        ReplaceRefused => (
            "The program couldn't be replaced. Download the new version and replace it yourself."
                .to_string(),
            vec![LineButton::OpenPage, LineButton::Dismiss],
        ),
        Busy => (
            format!("The app was busy for half an hour, so version {version} wasn't installed."),
            vec![LineButton::TryAgain, LineButton::Dismiss],
        ),
        DidNotStart { back_to } => (
            format!("Version {version} didn't start, so version {back_to} is back."),
            vec![LineButton::OpenPage, LineButton::Dismiss],
        ),
    };
    LineText { text, buttons }
}

/// What Settings says of the running version and of a known release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsUpdate {
    pub text: String,
    /// Whether *Check now* can be pressed.
    pub can_check: bool,
    /// Whether *Update* is offered.
    pub can_update: bool,
}

pub fn settings(update: &UpdateView) -> SettingsUpdate {
    let running = update.running;
    let text = match update.known {
        KnownRelease::NotAsked => format!("Version {running}."),
        KnownRelease::Asking => format!("Version {running}. Looking for a new version…"),
        KnownRelease::UpToDate => format!("Version {running}. Up to date."),
        KnownRelease::Available(version) => {
            format!("Version {running}. Version {version} is available.")
        }
        KnownRelease::CouldNotAsk => format!("Version {running}. GitHub couldn't be reached."),
    };
    let can_check = update.known != KnownRelease::Asking;
    SettingsUpdate { text, can_check, can_update: update.can_update }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(minor: u32) -> Version {
        Version { major: 99, minor, patch: 0 }
    }

    #[test]
    fn every_line_has_its_words_and_buttons() {
        use LineButton::*;
        for (shown, text, buttons) in [
            (
                UpdateLine::Found { version: version(1) },
                "Version 99.1.0 is available.".to_string(),
                vec![Update, WhatsNew(version(1)), NotNow],
            ),
            (
                UpdateLine::Downloading { version: version(1), percent: 42 },
                "Downloading version 99.1.0… 42 %".to_string(),
                vec![Cancel],
            ),
            (
                UpdateLine::Waiting { version: version(1) },
                "Version 99.1.0 is ready. The app restarts once the answers in progress are done."
                    .to_string(),
                vec![Cancel],
            ),
            (UpdateLine::Restarting, "Restarting…".to_string(), vec![]),
            (
                UpdateLine::Updated { version: version(1) },
                "Updated to version 99.1.0.".to_string(),
                vec![WhatsNew(version(1)), Dismiss],
            ),
        ] {
            assert_eq!(line(&shown), LineText { text, buttons }, "{shown:?}");
        }
    }

    #[test]
    fn every_failure_has_its_words_and_buttons() {
        use LineButton::*;
        let current = version(1);
        for (why, text, buttons) in [
            (
                UpdateProblem::NoConnection,
                "The new version couldn't be downloaded. Check your internet connection.",
                vec![TryAgain, Dismiss],
            ),
            (
                UpdateProblem::BadDownload,
                "The download was damaged or isn't the real one, so it wasn't installed.",
                vec![TryAgain, Dismiss],
            ),
            (
                UpdateProblem::FolderNotWritable,
                "The app can't write to its own folder. Download the new version and replace the \
                 program yourself.",
                vec![OpenPage, Dismiss],
            ),
            (
                UpdateProblem::DiskFull,
                "There isn't enough room on the disk for the new version.",
                vec![TryAgain, Dismiss],
            ),
            (
                UpdateProblem::SelfCheck,
                "The new version doesn't run on this computer, so it wasn't installed.",
                vec![OpenPage, Dismiss],
            ),
            (
                UpdateProblem::OldInTheWay,
                "Another copy of the app is still running from this folder. Close it and try again.",
                vec![TryAgain, Dismiss],
            ),
            (
                UpdateProblem::ReplaceRefused,
                "The program couldn't be replaced. Download the new version and replace it \
                 yourself.",
                vec![OpenPage, Dismiss],
            ),
            (
                UpdateProblem::Busy,
                "The app was busy for half an hour, so version 99.1.0 wasn't installed.",
                vec![TryAgain, Dismiss],
            ),
            (
                UpdateProblem::DidNotStart { back_to: version(0) },
                "Version 99.1.0 didn't start, so version 99.0.0 is back.",
                vec![OpenPage, Dismiss],
            ),
        ] {
            let failed_line = UpdateLine::Failed { version: current, why };
            let expected = LineText { text: text.to_string(), buttons };
            assert_eq!(line(&failed_line), expected, "{why:?}");
        }
    }

    #[test]
    fn settings_says_what_is_known_of_the_running_version() {
        let running = version(0);
        for (known, text, can_check) in [
            (KnownRelease::NotAsked, "Version 99.0.0.", true),
            (KnownRelease::Asking, "Version 99.0.0. Looking for a new version…", false),
            (KnownRelease::UpToDate, "Version 99.0.0. Up to date.", true),
            (
                KnownRelease::Available(version(1)),
                "Version 99.0.0. Version 99.1.0 is available.",
                true,
            ),
            (KnownRelease::CouldNotAsk, "Version 99.0.0. GitHub couldn't be reached.", true),
        ] {
            for can_update in [false, true] {
                let update =
                    UpdateView { running, known, line: None, can_update, not_offered: None };
                let got = settings(&update);
                assert_eq!(got.text, text, "{known:?}");
                assert_eq!(got.can_check, can_check, "{known:?}");
                assert_eq!(got.can_update, can_update, "{known:?}");
            }
        }
    }

    #[test]
    fn settings_takes_update_from_the_view_whatever_the_line_says() {
        let lines = [
            None,
            Some(UpdateLine::Downloading { version: version(1), percent: 0 }),
            Some(UpdateLine::Waiting { version: version(1) }),
            Some(UpdateLine::Restarting),
            Some(UpdateLine::Found { version: version(1) }),
            Some(UpdateLine::Failed { version: version(1), why: UpdateProblem::Busy }),
            Some(UpdateLine::Updated { version: version(0) }),
        ];
        for line in lines {
            for can_update in [false, true] {
                let update = UpdateView {
                    running: version(0),
                    known: KnownRelease::Available(version(1)),
                    line,
                    can_update,
                    not_offered: None,
                };
                assert_eq!(settings(&update).can_update, can_update, "{line:?}");
            }
        }
    }

    #[test]
    fn release_links_name_the_release_and_the_newest_one() {
        assert_eq!(
            whats_new_url(version(1)),
            "https://github.com/llmMesh/llm-mesh/releases/tag/v99.1.0"
        );
        assert_eq!(
            DOWNLOAD_PAGE,
            "https://github.com/llmMesh/llm-mesh/releases/latest"
        );
    }
}
