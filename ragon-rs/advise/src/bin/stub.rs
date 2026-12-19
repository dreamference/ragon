//! A stand-in advisor for the platform gate boxes (row AD9) and by-hand checks:
//! `ragon-advise-stub [--mode normal|never|loading|busy|dead] [--answer FILE]...` prints its
//! address (`http://127.0.0.1:PORT`) and serves until killed.
use ragon_advise::stub::{Mode, Stub};

fn main() {
    let mut mode = Mode::Normal;
    let mut answers = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--mode", Some(value)) => mode = Mode::parse(&value).unwrap_or(Mode::Normal),
            ("--answer", Some(path)) => answers.push(std::fs::read_to_string(path).unwrap_or_default()),
            _ => {
                eprintln!("usage: ragon-advise-stub [--mode normal|never|loading|busy|dead] [--answer FILE]...");
                std::process::exit(2);
            }
        }
    }
    let stub = Stub::start(mode, answers);
    println!("{}", stub.url());
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}
