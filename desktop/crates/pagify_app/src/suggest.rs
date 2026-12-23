//! Tool suggestions over the command box, as AutoCAD's AutoComplete: while the
//! first word is typed, the ribbon tools it almost matches, best first, to be
//! picked with the arrows and Enter or a click.

use pagify_shell::command::{dispatch, Dispatch};
use pagify_shell::spelling::edit_distance;
use pagify_shell::tools::works_on_a_page;
use pagify_shell::verbs::{short_for, Verb, SHORT_NAMES};

use crate::ribbon::Tab;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Suggestion {
    pub(crate) glyph: &'static str,
    pub(crate) label: &'static str,
    pub(crate) command: &'static str,
    pub(crate) tab: &'static str,
}

impl Suggestion {
    /// The command, with its short name after it if it has one.
    pub(crate) fn shown_command(&self) -> String {
        match SHORT_NAMES.iter().find(|(_, command)| *command == self.command) {
            Some((short, _)) => format!("{}  {}", self.command, short.to_uppercase()),
            None => self.command.to_owned(),
        }
    }
}

/// At most this many rows.
pub(crate) const SHOWN: usize = 8;

/// The ribbon tools `typed` almost matches, best first: the command starts
/// with it; then the name does; then a later word of the name does; then
/// either contains it; then, for 3 letters or more, a near miss — one
/// letter wrong up to 5 letters, two for longer — against the command or a
/// word of the name, whole or its start. Among equals, tools that are built come
/// before those that are not, and the one with the fewest letters left to type
/// comes first. Nothing once a space is typed: the rest is arguments.
///
/// A short name for a tool (`hl`, `l`) puts that tool on top, whatever its
/// letters match.
pub(crate) fn suggest(typed: &str) -> Vec<Suggestion> {
    let typed = typed.trim().to_lowercase();
    if typed.is_empty() || typed.contains(char::is_whitespace) {
        return Vec::new();
    }
    let t: Vec<char> = typed.chars().collect();
    let allowed = if t.len() <= 5 { 1 } else { 2 };
    let near = |word: &str| {
        let w: Vec<char> = word.chars().collect();
        edit_distance(&t, &w) <= allowed || edit_distance(&t, &w[..w.len().min(t.len())]) <= allowed
    };

    let mut seen: Vec<&str> = Vec::new();
    let meant = meaning(&typed);
    let short = short_for(&typed);
    let mut ranked: Vec<((u8, bool, usize), Suggestion)> = Vec::new();
    for tab in Tab::ALL {
        for (glyph, label, command) in tab.leading().iter().chain(tab.buttons()) {
            let command = command.text().trim();
            if seen.contains(&command) {
                continue;
            }
            seen.push(command);
            let name = label.to_lowercase();
            let words: Vec<&str> =
                name.split(|c: char| c.is_whitespace() || "…&/()".contains(c)).filter(|w| !w.is_empty()).collect();
            let rank = if command == typed || short == Some(command) || (meant.is_some() && meaning(command) == meant) {
                0
            } else if command.starts_with(&typed) {
                1
            } else if name.starts_with(&typed) {
                2
            } else if words.iter().any(|w| w.starts_with(&typed)) {
                3
            } else if command.contains(&typed) || name.contains(&typed) {
                4
            } else if t.len() >= 3 && (near(command) || words.iter().any(|w| near(w))) {
                5
            } else {
                continue;
            };
            let unbuilt = matches!(dispatch(command), Some(Dispatch::Pagify(Verb::Planned { .. })));
            let length = if rank <= 1 { command.len() } else { label.len() };
            ranked.push(((rank, unbuilt, length), Suggestion { glyph, label, command, tab: tab.label() }));
        }
    }
    ranked.sort_by(|a, b| (a.0, a.1.label).cmp(&(b.0, b.1.label)));
    ranked.into_iter().take(SHOWN).map(|(_, s)| s).collect()
}

/// The ribbon's name for `command`.
pub(crate) fn label_of(command: &'static str) -> &'static str {
    Tab::ALL
        .into_iter()
        .flat_map(|tab| tab.leading().iter().chain(tab.buttons()))
        .find(|(_, _, c)| c.text().trim() == command)
        .map_or(command, |(_, label, _)| label)
}

/// What a line would do, in a form two lines can be compared by; `None` when it
/// would do nothing but say so: an unknown word, a usage line, a drawing command
/// with no use on a page.
fn meaning(line: &str) -> Option<String> {
    match dispatch(line)? {
        // Named apart: both have a `Scale`, and they are not the same thing.
        Dispatch::Pagify(verb) => Some(format!("pagify {verb:?}")),
        Dispatch::Kernel(command) if works_on_a_page(&command) => Some(format!("kernel {command:?}")),
        _ => None,
    }
}

/// The row of `list` Enter runs with no arrow pressed, as AutoCAD completes a
/// part of a name: the closest tool. `None` when what was typed is a command of
/// its own that no row stands for, which then runs as typed.
pub(crate) fn completion(typed: &str, list: &[Suggestion]) -> Option<usize> {
    let typed = typed.trim().to_lowercase();
    let first = list.first()?;
    let meant = meaning(&typed);
    let same = first.command == typed || short_for(&typed) == Some(first.command) || meaning(first.command) == meant;
    (meant.is_none() || same).then_some(0)
}

impl crate::PagifyApp {
    /// What the list over the command box shows this frame: nothing unless the
    /// box is `focused`, the box is not asking for a password or passcode, and Escape has not closed it.
    ///
    /// `focused` includes losing focus this frame: the box loses it to Enter
    /// or to a click on a row as it is drawn, and those have to see the list
    /// they act on.
    pub(crate) fn suggestions_showing(&self, focused: bool) -> Vec<Suggestion> {
        let open = focused
            && self.tab().secure_state.awaiting_password.is_none()
            && !self.ui_state.suggestions_closed;
        if open { suggest(self.cmd.input()) } else { Vec::new() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(typed: &str) -> Vec<&'static str> {
        suggest(typed).into_iter().map(|s| s.label).collect()
    }

    #[test]
    fn hig_lists_highlight_first() {
        assert_eq!(labels("hig").first(), Some(&"Highlight"), "{:?}", labels("hig"));
    }

    #[test]
    fn a_word_inside_the_name_matches() {
        let found = labels("light");
        assert!(found.contains(&"Highlight") && found.contains(&"Light Theme"), "{found:?}");
    }

    #[test]
    fn a_near_miss_still_finds_it() {
        assert!(labels("higlight").contains(&"Highlight"), "{:?}", labels("higlight"));
    }

    #[test]
    fn nothing_like_it_lists_nothing() {
        assert!(suggest("zzzz").is_empty(), "{:?}", labels("zzzz"));
    }

    #[test]
    fn a_start_outranks_a_middle() {
        let found = labels("line");
        let line = found.iter().position(|l| *l == "Line").expect("no Line");
        let polyline = found.iter().position(|l| *l == "Polyline").expect("no Polyline");
        assert!(line < polyline, "{found:?}");
    }

    #[test]
    fn at_most_eight_and_no_command_twice() {
        let found = suggest("e");
        assert!(!found.is_empty() && found.len() <= SHOWN, "{}", found.len());
        let mut commands: Vec<&str> = found.iter().map(|s| s.command).collect();
        commands.sort();
        commands.dedup();
        assert_eq!(commands.len(), found.len(), "a command listed twice");
    }

    fn completes(typed: &str) -> Option<&'static str> {
        let list = suggest(typed);
        completion(typed, &list).map(|i| list[i].command)
    }

    #[test]
    fn a_part_of_a_name_completes_to_the_closest_tool() {
        for (typed, command) in [("hig", "highlight"), ("circ", "circle"), ("rect", "rectangle"), ("higlight", "highlight"), ("i", "insertpage"), ("L", "line")] {
            assert_eq!(completes(typed), Some(command), "{typed}");
        }
    }

    #[test]
    fn a_command_of_its_own_is_left_as_typed() {
        for typed in ["undo", "m", "ro", "ex", "sc", "find", "zzzz"] {
            assert_eq!(completes(typed), None, "{typed}");
        }
    }

    #[test]
    fn a_tool_that_is_built_comes_before_one_that_is_not() {
        assert_eq!(completes("re"), Some("redact"), "not Reflow, which comes later in the ribbon");
        assert_eq!(completes("autos"), Some("autoscroll"), "still offered when nothing built starts that way");
    }

    #[test]
    fn every_short_name_picks_its_own_ribbon_tool() {
        for (short, command) in pagify_shell::verbs::SHORT_NAMES {
            assert_eq!(completes(short), Some(*command), "{short}");
        }
    }

    #[test]
    fn arguments_turn_the_list_off() {
        assert!(suggest("find two").is_empty());
    }
}
