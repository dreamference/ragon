//! Tracker #1559: every `ragon` command that the texts of the pairing name on a Mac or a Windows node,
//! taken from the texts themselves and given to the parser that reads it there. The start of the node's
//! service is built from the installation: remote-node/src/node_account.rs has its test. The
//! `ragon-admin` commands in these files are for argparse: tests/test_pairing_commands.py reads [`FILES`].

use crate::node::Request;

const FILES: [(&str, &str); 8] = [
    ("remote-node/src/pairing_request.rs", include_str!("../remote-node/src/pairing_request.rs")),
    ("remote-node/src/node_account.rs", include_str!("../remote-node/src/node_account.rs")),
    ("remote-node/src/cluster_certificate.rs", include_str!("../remote-node/src/cluster_certificate.rs")),
    ("remote-node/src/primary_pin.rs", include_str!("../remote-node/src/primary_pin.rs")),
    ("remote-node/src/primary_only.rs", include_str!("../remote-node/src/primary_only.rs")),
    ("src/node_request.rs", include_str!("node_request.rs")),
    ("src/node_pairing.rs", include_str!("node_pairing.rs")),
    ("src/node_pair_ends.rs", include_str!("node_pair_ends.rs")),
];

/// Texts with a program's name that name no command of this kind for a person to type.
const NO_COMMAND: [&str; 3] = [
    // What ssh runs on the other machine.
    "uname | grep -q Darwin && test ! -x \"$HOME/.local/share/dreamference/venv/bin/ragon-admin\" && exec /usr/local/lib/ragon/bin/ragon node id; \"$HOME/.local/share/dreamference/venv/bin/ragon-admin\" node id && hostname",
    "uname | grep -q Darwin && test ! -x \"$HOME/.local/share/dreamference/venv/bin/ragon-admin\" && exec /usr/local/lib/ragon/bin/ragon node authorize; \"$HOME/.local/share/dreamference/venv/bin/ragon-admin\" node authorize",
    // The comment on a primary's key.
    "ragon-admin-primary-v1",
];

/// Night Shift's, in a text that node_pairing.rs has beside the pairing's.
const NIGHT: &str = "ragon night ";

/// The commands that the Python texts name for this program (tests/test_pairing_commands.py).
const FROM_PYTHON: [&str; 1] = ["ragon login"];

/// The string literals of a source file before its tests, as the compiler reads them.
fn literals(source: &str) -> Vec<String> {
    let source = source.replace("\r\n", "\n");
    let source = source.split("\n#[cfg(test)]\nmod tests").next().unwrap();
    let (mut found, mut chars) = (Vec::new(), source.chars().peekable());
    let mut before = ' ';
    while let Some(c) = chars.next() {
        let raw = before == 'r' || before == '#';
        match c {
            '/' if chars.peek() == Some(&'/') => while chars.next_if(|c| *c != '\n').is_some() {},
            // A quote as a character.
            '\'' if chars.next_if_eq(&'"').is_some() => {}
            '\'' if chars.next_if_eq(&'\\').is_some() => _ = chars.next(),
            '"' => {
                let mut text = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' if before != '#' || chars.peek() == Some(&'#') => break,
                        '\\' if !raw => match chars.next() {
                            Some('\n') => while chars.next_if(|c| c.is_whitespace()).is_some() {},
                            Some('n') => text.push('\n'),
                            Some(other) => text.push(other),
                            None => break,
                        },
                        c => text.push(c),
                    }
                }
                found.push(text);
            }
            _ => {}
        }
        before = c;
    }
    found
}

/// The commands in a text: each from its program's name to the mark that ends it.
fn commands(text: &str) -> Vec<String> {
    let starts = ["ragon ", "ragon-admin "].iter().flat_map(|program| text.match_indices(program)).map(|(at, _)| at);
    starts
        .filter(|at| !text[..*at].ends_with(|c: char| c.is_alphanumeric() || "-/_.".contains(c)))
        .map(|at| text[at..].split(['`', '"', '\n', ';', ':', '(']).next().unwrap().trim_end_matches([' ', '.']).to_string())
        .collect()
}

/// Whether the program takes the words; `{}` stands for a value of the message.
fn accepted(command: &str) -> bool {
    let words: Vec<String> = command.split(' ').skip(1).map(String::from).collect();
    match words[0].as_str() {
        "login" => crate::auth::commands::parse_login(&words[1..]).is_ok(),
        "server" => ragon_supervisor::cli::parse(&words[1..]).is_ok(),
        // The web server; it is named without a word behind it.
        "web" => words.len() == 1,
        "node" if words.get(1).is_some_and(|word| word == "request") => {
            // An installer pairs whatever the switch says, so a command without the flag may be none.
            super::Options::parse(&words[2..]).is_some_and(|options| options.switched_on)
        }
        "node" => Request::from_args_on(&words[1..], true, false) != Request::Usage,
        _ => false,
    }
}

#[test]
fn every_command_that_a_pairing_names_is_one() {
    let mut seen: Vec<String> = FROM_PYTHON.map(String::from).to_vec();
    let mut wrong = Vec::new();
    for (file, source) in FILES {
        for text in literals(source) {
            let named = commands(&text);
            // Quoted, but not by its whole name: nobody can type that.
            let part = text.split('`').skip(1).step_by(2).any(|quoted| quoted.starts_with("node ") || quoted.starts_with("server "));
            let mentions = text.contains("ragon-admin") || text.contains("runas ") || text.contains("sudo ");
            if part || (mentions && named.is_empty() && !NO_COMMAND.contains(&text.as_str())) {
                wrong.push(format!("{file}: no whole command in {text:?}"));
            }
            seen.extend(named);
        }
    }
    seen.sort();
    seen.dedup();
    let own: Vec<&String> = seen.iter().filter(|command| command.starts_with("ragon ") && !command.starts_with(NIGHT)).collect();
    println!("{own:#?}");
    wrong.extend(own.iter().filter(|command| !accepted(command)).map(|command| format!("not a command: {command}")));
    assert!(wrong.is_empty(), "{wrong:#?}");
    // The reader above finds what is there.
    for known in ["ragon node request --switched-on", "ragon server start", "ragon node unauthorize {}", "ragon node pair <user@host> [port]"] {
        assert!(own.iter().any(|command| *command == known), "{known}: {own:#?}");
    }
    assert!(seen.iter().any(|command| command == "ragon-admin node remove {} --local-only"), "{seen:#?}");
}
