//! `ragon skill add ~/folder`: which folder `~` is.

use ragon_skills::install::{Source, parse_source};

/// #2973: where `HOME` and the profile folder differ, `~` is the one that every part of Ragon takes: the profile on
/// Windows (Git Bash sets a `HOME` of its own), `HOME` elsewhere. Without it, or with it empty, the other.
/// The only test of this file: it changes the environment of its process.
#[test]
fn a_tilde_is_the_one_home_folder() {
    let root = std::env::temp_dir().join(format!("ragon-skills-one-home-{}", std::process::id()));
    let folder = |home: &str| root.join(home).join("skill");
    for home in ["first", "second"] {
        std::fs::create_dir_all(folder(home)).unwrap();
    }
    let (first, second) = if cfg!(windows) { ("USERPROFILE", "HOME") } else { ("HOME", "USERPROFILE") };
    // SAFETY: no other thread of this process reads the environment.
    unsafe { std::env::set_var(second, root.join("second")) };
    for (value, home) in [(Some(root.join("first")), "first"), (Some("".into()), "second"), (None, "second")] {
        match &value {
            // SAFETY: as above.
            Some(value) => unsafe { std::env::set_var(first, value) },
            // SAFETY: as above.
            None => unsafe { std::env::remove_var(first) },
        }
        let Ok(Source::Local(found)) = parse_source("~/skill", &root) else { panic!("{first}={value:?}: no local folder") };
        assert_eq!(found, folder(home), "{first}={value:?}");
    }
    let _ = std::fs::remove_dir_all(&root);
}
