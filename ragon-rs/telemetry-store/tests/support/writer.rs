//! A telemetry store in the test's own process, for the tests of the programs that send to one. It is the
//! whole store with a pipe of the test in the place of each standard stream.
#![allow(dead_code)] // Every test program uses a part of it.

use ragon_log::telemetry::otlp::decode_line;
use ragon_telemetry_store::{Config, Limits, READY, exit, run_on};
use serde_json::Value;
use std::io::{BufRead, BufReader, PipeWriter};
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::thread::JoinHandle;

/// Dropping it stops the store as its owner does, and returns when everything that had arrived is stored.
pub struct Store {
    leash: Option<PipeWriter>,
    /// What the store tells its owner that it has stored.
    pub lines: Receiver<String>,
    life: Option<JoinHandle<i32>>,
}

impl Store {
    /// Returns when every endpoint of the store in `dir` listens.
    pub fn start(dir: &Path) -> Store {
        Store::with_limits(dir, Limits::default())
    }

    pub fn with_limits(dir: &Path, limits: Limits) -> Store {
        let (hold, leash) = std::io::pipe().unwrap();
        let (told, owner) = std::io::pipe().unwrap();
        let config = Config {
            dir: dir.to_path_buf(),
            limits,
            engine_peer_root: false,
        };
        let life = std::thread::spawn(move || run_on(config, hold, owner));
        let (give, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(told).lines().map_while(Result::ok) {
                let _ = give.send(line);
            }
        });
        match lines.recv() {
            Ok(line) => assert_eq!(line, READY),
            Err(_) => panic!("the store ended with {:?}", life.join()),
        }
        Store {
            leash: Some(leash),
            lines,
            life: Some(life),
        }
    }

    /// Stops the store and gives what it told its owner that nobody took from `lines`.
    pub fn stop(mut self) -> Vec<String> {
        self.end();
        self.lines.iter().collect()
    }

    fn end(&mut self) {
        self.leash = None;
        if let Some(life) = self.life.take() {
            let end = life.join();
            if !std::thread::panicking() {
                assert_eq!(end.unwrap(), exit::STOPPED);
            }
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.end();
    }
}

/// Every record in the files of the store in `dir`, with the fields of a producer's record: the events
/// first, then the spans, and each kind in the order in which it arrived.
pub fn records(dir: &Path) -> Vec<Value> {
    let entries = std::fs::read_dir(dir.join("otlp")).into_iter().flatten();
    let mut files: Vec<_> = entries.map(|entry| entry.unwrap().path()).collect();
    files.sort();
    let mut records = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(file).unwrap();
        // The last line may still be being written.
        for line in text
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'))
        {
            let batch = decode_line(line.trim_end().as_bytes()).expect("a line of records");
            records.extend(
                batch
                    .iter()
                    .map(|one| serde_json::from_str::<Value>(&one.to_json()).unwrap()),
            );
        }
    }
    records
}
