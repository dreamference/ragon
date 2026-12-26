//! The choices of a question as a messenger delivers them. A button that has no room for its choice
//! carries a number, and the text above it says what the number is, so nobody presses a part of a
//! name. The refusal, the last choice, is always among them.

/// What the buttons of `adapter`'s messenger hold: how much of a label is shown, and how many there
/// are. None where a request has no buttons and its choices are typed.
fn buttons(adapter: &str) -> Option<(usize, usize)> {
    match adapter {
        // A phone cuts a longer label off.
        "telegram" => Some((30, 100)),
        "discord" => Some((80, 25)),
        "kakao" => Some((14, 10)),
        _ => None,
    }
}

/// How much of a button `label` takes: UTF-16 units, and on Telegram, where the width of the screen
/// is the limit, two for a letter outside ASCII.
fn taken(adapter: &str, label: &str) -> usize {
    let wide = if adapter == "telegram" { label.chars().filter(|c| !c.is_ascii()).count() } else { 0 };
    label.encode_utf16().count() + wide
}

/// Whether every one of `options` can be offered: a messenger drops the buttons over its limit, and
/// a choice without a name says nothing.
pub fn can_be_offered(adapter: &str, options: &[String]) -> bool {
    let most = buttons(adapter).map_or(50, |(_, most)| most);
    !options.is_empty() && options.len() <= most && options.iter().all(|option| !option.trim().is_empty())
}

/// The choices as numbered lines.
pub fn listed(options: &[String]) -> String {
    options.iter().enumerate().map(|(n, option)| format!("{}. {}", n + 1, named_choice(option))).collect::<Vec<_>>().join("\n")
}

/// A choice in a line of text: written out already (`shown::field`), so only kept from being markup.
pub(crate) fn named_choice(option: &str) -> String {
    if option.contains(['*', '`', '[', '_']) || option.contains("~~") { format!("`{}`", option.replace('`', "\\u{60}")) } else { option.to_string() }
}

/// The text of a request and the labels of its buttons on `adapter`'s messenger: the choices
/// themselves when each fits its button, otherwise their numbers, with the list in the text.
pub fn on_buttons(adapter: &str, text: &str, options: &[String]) -> (String, Vec<String>) {
    let room = buttons(adapter).map_or(usize::MAX, |(room, _)| room);
    let fits = |label: &str| taken(adapter, label) <= room;
    if options.iter().all(|option| fits(option)) {
        return (text.to_string(), options.to_vec());
    }
    let numbered = options.iter().enumerate().map(|(n, option)| Some(format!("{}. {option}", n + 1)).filter(|label| fits(label)).unwrap_or_else(|| (n + 1).to_string()));
    (format!("{text}\n\n{}", listed(options)), numbered.collect())
}

/// What a typed yes and a typed no do, for a request of two choices. Nothing when the choices are
/// called Yes and No themselves.
pub fn yes_and_no(options: &[String]) -> String {
    match options {
        [yes, no] if yes != "Yes" || no != "No" => format!("\nYES: {}\nNO: {}", named_choice(yes), named_choice(no)),
        _ => String::new(),
    }
}

/// The choices of a list, none like another: two of the same name are told apart by what they stand for.
pub fn told_apart<'a>(choices: impl Iterator<Item = (&'a str, &'a str)> + Clone) -> Vec<String> {
    let twice = |name: &str| choices.clone().filter(|(_, other)| *other == name).count() > 1;
    let label = |(of, name): (&str, &str)| if twice(name) { format!("{} ({})", ragon_log::shown::field(name), ragon_log::shown::field(of)) } else { ragon_log::shown::field(name) };
    choices.clone().map(label).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(labels: &[&str]) -> Vec<String> {
        labels.iter().map(|label| label.to_string()).collect()
    }

    #[test]
    fn a_label_is_whole_or_it_is_a_number_that_the_text_explains() {
        let same = options(&["Keep the current settings", "Keep the current", "Decline"]);
        let (text, labels) = on_buttons("kakao", "Which?", &same);
        assert_eq!(text, "Which?\n\n1. Keep the current settings\n2. Keep the current\n3. Decline");
        assert_eq!(labels, options(&["1", "2", "3. Decline"]));
        assert_eq!(on_buttons("discord", "Which?", &same), ("Which?".to_string(), same.clone()));
        // Letters outside ASCII are wide on a phone.
        assert_eq!(on_buttons("telegram", "Q", &options(&[&"が".repeat(15), "No"])).1, options(&[&"が".repeat(15), "No"]));
        assert_eq!(on_buttons("telegram", "Q", &options(&[&"が".repeat(16), "No"])).1, options(&["1", "2. No"]));
        assert_eq!(on_buttons("telegram", "Q", &options(&[&"a".repeat(30), "No"])).1, options(&[&"a".repeat(30), "No"]));
    }

    #[test]
    fn a_question_whose_choices_can_not_all_be_shown_is_not_offered() {
        for (adapter, most) in [("discord", 25), ("kakao", 10), ("telegram", 100), ("matrix", 50)] {
            let many = |n: usize| (0..n).map(|n| format!("choice {n}")).collect::<Vec<_>>();
            assert!(can_be_offered(adapter, &many(most)), "{adapter}");
            assert!(!can_be_offered(adapter, &many(most + 1)), "{adapter}");
        }
        assert!(!can_be_offered("matrix", &[]));
        assert!(!can_be_offered("matrix", &options(&["", "Decline"])));
    }

    #[test]
    fn repositories_of_one_name_are_told_apart() {
        let repos = [("/a/site", "site"), ("/b/site", "site"), ("/c/docs", "docs")];
        assert_eq!(told_apart(repos.into_iter()), options(&["site (/a/site)", "site (/b/site)", "docs"]));
        assert_eq!(yes_and_no(&options(&["Yes", "No"])), "");
        assert_eq!(yes_and_no(&options(&["Queue it", "Cancel"])), "\nYES: Queue it\nNO: Cancel");
    }
}
