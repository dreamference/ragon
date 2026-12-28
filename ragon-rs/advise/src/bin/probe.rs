//! The session side of the platform gate (row AD9), without the launcher: reads the same
//! `RAGON_ADVISOR_*` environment as `ragon advise` and makes one consult.
//! `ragon-advise-probe ask "<question>"` asks once; `ragon-advise-probe hook <PostToolUse|Stop|SessionStart>` reads a
//! hook's JSON on stdin and prints its answer. Exit 0 with advice, 1 when no advice came.
use std::io::Read;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut env = ragon_advise::Env::from_process();
    env.set_up = true; // the gate names the advisor itself; there is no setup on its box
    match (args.first().map(String::as_str), args.get(1)) {
        (Some("ask"), Some(question)) => {
            let cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
            match ragon_advise::ask(&env, question, &cwd) {
                Ok(advice) => println!("{advice}"),
                Err(reason) => {
                    eprintln!("no advice: {reason}");
                    std::process::exit(1);
                }
            }
        }
        (Some("hook"), Some(name)) => {
            let Some(event) = ragon_advise::Event::parse(name) else { std::process::exit(2) };
            let mut input = String::new();
            let _ = std::io::stdin().read_to_string(&mut input);
            match ragon_advise::run_hook(event, &input, &env, &|_, _| String::new()) {
                Some(answer) => println!("{answer}"),
                None => std::process::exit(1),
            }
        }
        _ => {
            eprintln!("usage: ragon-advise-probe ask <question> | hook <PostToolUse|Stop|SessionStart>");
            std::process::exit(2);
        }
    }
}
