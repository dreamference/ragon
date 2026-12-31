//! The node's samples as metric instruments (specs/DREAMFERENCE_OBSERVABILITY.md O5): the one place
//! that says which column is which instrument of `ragon_log::telemetry::instrument`. The figures of
//! `crate::metrics` stay where they are; the three it does not keep are sampled in the same minute,
//! only while `[features] telemetry` is on, into a table of their own. They hold numbers and nothing else.

use crate::host::Host;
use crate::metrics::{self, Collector, INTERVAL_SECS, Sample};
use ragon_log::telemetry::{self, instrument as i, instrument::Instrument};
use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io;

/// The table, created by `Store::init` in the monitor's database.
pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS instruments(ts INTEGER PRIMARY KEY,
    queue_depth REAL, first_token_secs REAL, mem_pressure REAL);";

/// The longest period shown: as long as traces are kept.
pub const MAX_DAYS: i64 = 14;
const POINTS: i64 = 120;

/// What a minute's sample of `crate::metrics` lacks; a figure that could not be read is `None`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extra {
    pub queue_depth: Option<f64>,
    /// The mean over the requests that got their first token since the last sample.
    pub first_token_secs: Option<f64>,
    /// Percent of the last minute in which some task waited for memory.
    pub mem_pressure: Option<f64>,
}

impl Extra {
    /// Beside the sample `collector` has just taken, from the same answer of the engine.
    pub fn sample(collector: &Collector, host: &dyn Host) -> Extra {
        let pressure = host.read_file("/proc/pressure/memory").ok();
        Extra {
            queue_depth: collector.engine_value("num_queue_reqs"),
            first_token_secs: collector.first_token_secs(),
            mem_pressure: pressure
                .and_then(|text| crate::memory::parse_psi(&text))
                .map(|[_, some60, _, _]| some60),
        }
    }
}

/// `[features] telemetry` in the configuration file of the user, as every sender of telemetry reads it.
pub fn switched_on(host: &dyn Host) -> bool {
    let home = host.env("CODEX_HOME").filter(|dir| !dir.is_empty());
    home.or_else(|| Some(format!("{}/.ragon", host.home()?)))
        .and_then(|home| host.read_file(&format!("{home}/config.toml")).ok())
        .is_some_and(|config| telemetry::enabled(&config))
}

fn err(e: rusqlite::Error) -> io::Error {
    io::Error::other(e.to_string())
}

pub fn record(conn: &Connection, ts: i64, x: &Extra) -> io::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO instruments VALUES(?1,?2,?3,?4)",
        params![ts, x.queue_depth, x.first_token_secs, x.mem_pressure],
    )
    .map(|_| ())
    .map_err(err)
}

/// Drops what is older than the traces it is shown beside.
pub fn prune(conn: &Connection, now: i64) -> io::Result<()> {
    conn.execute(
        "DELETE FROM instruments WHERE ts < ?1",
        params![now - MAX_DAYS * 86400],
    )
    .map(|_| ())
    .map_err(err)
}

/// Every sampled figure with its instrument.
fn readings(s: &Sample, x: &Extra) -> [(Instrument, Option<f64>); 10] {
    let bytes = |n: Option<i64>| n.map(|n| n as f64);
    let free = s.mem_total_bytes.zip(s.mem_used_bytes);
    [
        (i::ENGINE_SESSIONS, s.sessions),
        (i::ENGINE_OUTPUT_SPEED, s.tokens_per_sec),
        (i::ENGINE_QUEUE_DEPTH, x.queue_depth),
        (i::ENGINE_FIRST_TOKEN, x.first_token_secs),
        (i::NODE_MEMORY_USED, bytes(s.mem_used_bytes)),
        (i::NODE_MEMORY_FREE, bytes(free.map(|(all, used)| all - used))),
        (i::NODE_MEMORY_PRESSURE, x.mem_pressure),
        (i::NODE_DISK_USED, bytes(s.disk_used_bytes)),
        (i::NODE_TEMPERATURE, s.temp_c),
        (i::NODE_POWER, s.watts),
    ]
}

/// The charts of the last `days`: per instrument its unit, its kind and at most about 120 points of
/// UTC milliseconds and the mean. A span without a reading has no point.
pub fn document(conn: &Connection, now: i64, days: i64) -> io::Result<Value> {
    let span = days.clamp(1, MAX_DAYS) * 86400;
    let bucket = (span / POINTS).max(INTERVAL_SECS);
    let mut stmt = conn
        .prepare(
            "SELECT (ts/?3)*?3, AVG(queue_depth), AVG(first_token_secs), AVG(mem_pressure)
             FROM instruments WHERE ts>=?1 AND ts<=?2 GROUP BY ts/?3",
        )
        .map_err(err)?;
    let extras = stmt
        .query_map(params![now - span, now, bucket], |r| {
            let extra = Extra {
                queue_depth: r.get(1)?,
                first_token_secs: r.get(2)?,
                mem_pressure: r.get(3)?,
            };
            Ok((r.get::<_, i64>(0)?, extra))
        })
        .map_err(err)?
        .collect::<Result<BTreeMap<_, _>, _>>()
        .map_err(err)?;
    let mut charts = Map::new();
    for (instrument, _) in readings(&Sample::default(), &Extra::default()) {
        charts.insert(
            instrument.name.into(),
            json!({ "unit": instrument.unit, "kind": instrument.kind.word(), "points": [] }),
        );
    }
    // The extras are sampled with the metrics, so each of their spans has metrics too.
    let none = Extra::default();
    for sample in metrics::series(conn, now - span, now + 1, bucket)? {
        let extra = extras.get(&sample.ts).unwrap_or(&none);
        for (instrument, value) in readings(&sample, extra) {
            if let (Some(value), Some(points)) =
                (value, charts[instrument.name]["points"].as_array_mut())
            {
                points.push(json!([sample.ts * 1000, value]));
            }
        }
    }
    Ok(Value::Object(charts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    use crate::fake::FakeHost;
    use crate::sampler::Sampler;
    use crate::store::Store;

    fn body(queue: f64, sum: f64, count: f64, tokens: f64) -> String {
        format!(
            "ragon:num_queue_reqs {queue}\nragon:generation_tokens_total {tokens}\n\
             ragon:time_to_first_token_seconds_sum {sum}\nragon:time_to_first_token_seconds_count {count}\n"
        )
    }

    fn host(config: &str, metrics: &str) -> FakeHost {
        let mut host = FakeHost::default()
            .file("/home/user/.ragon/config.toml", config)
            .file("/proc/meminfo", "MemTotal: 1000 kB\nMemAvailable: 250 kB\n")
            .file(
                "/proc/pressure/memory",
                "some avg10=9.00 avg60=2.50 avg300=0.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n",
            )
            .answer(18000, "/metrics", 200, 1, metrics);
        host.home = Some("/home/user".into());
        host
    }

    const ON: &str = "[features]\ntelemetry = true\n";

    fn points(doc: &Value, name: &str) -> Value {
        doc[name]["points"].clone()
    }

    #[test]
    fn every_sample_is_a_registered_instrument_once() {
        let mut names: Vec<_> = readings(&Sample::default(), &Extra::default())
            .map(|(instrument, _)| {
                assert!(i::ALL.contains(&instrument), "{instrument:?}");
                instrument.name
            })
            .to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 10);
    }

    #[test]
    fn queue_first_token_and_memory_follow_the_clock_and_a_restart_makes_no_false_figure() {
        let config = Config::default();
        let mut store = Store::in_memory().unwrap();
        let t0 = 1_800_000_000 / 720 * 720;
        let mut sampler = Sampler::new(t0);
        for (minute, metrics) in [
            body(0.0, 10.0, 4.0, 100.0),
            // Two requests took three seconds together since.
            body(6.0, 13.0, 6.0, 700.0),
            // No request got a token.
            body(6.0, 13.0, 6.0, 700.0),
            // The engine was restarted.
            body(0.0, 1.0, 1.0, 5.0),
        ]
        .iter()
        .enumerate()
        {
            let now = t0 + 60 * minute as i64;
            let host = host(ON, metrics);
            sampler.tick(now, &host, &config, &mut store).unwrap();
            // Once a minute, not at every tick.
            sampler.tick(now + 1, &host, &config, &mut store).unwrap();
        }
        assert_eq!(store.count("instruments"), 4);
        let doc = document(store.conn(), t0 + 200, 1).unwrap();
        let at = t0 * 1000;
        assert_eq!(points(&doc, "ragon.engine.queue_depth"), json!([[at, 3.0]]));
        assert_eq!(points(&doc, "ragon.engine.first_token"), json!([[at, 1.5]]));
        assert_eq!(points(&doc, "ragon.engine.output_speed"), json!([[at, 5.0]]));
        assert_eq!(points(&doc, "ragon.node.memory_free"), json!([[at, 256000.0]]));
        assert_eq!(points(&doc, "ragon.node.memory_pressure"), json!([[at, 2.5]]));
        assert_eq!(points(&doc, "ragon.node.power"), json!([]));
        assert_eq!(doc["ragon.engine.first_token"]["unit"], "s");
        // A day later it is out of the period, and after fourteen the row is gone.
        let later = document(store.conn(), t0 + 2 * 86400, 1).unwrap();
        assert_eq!(points(&later, "ragon.engine.queue_depth"), json!([]));
        store.maintain(t0 + 14 * 86400 + 61).unwrap();
        assert_eq!(store.count("instruments"), 2);
    }

    #[test]
    fn with_telemetry_off_nothing_more_is_sampled_and_the_metrics_are_as_before() {
        for config in ["", "[features]\ntelemetry = false\n", "[features]\nother = true\n"] {
            let mut store = Store::in_memory().unwrap();
            let host = host(config, &body(6.0, 1.0, 1.0, 5.0));
            let mut sampler = Sampler::new(0);
            for now in 0..180 {
                sampler
                    .tick(now, &host, &Config::default(), &mut store)
                    .unwrap();
            }
            assert_eq!(store.count("instruments"), 0, "{config}");
            assert_eq!(store.count("metrics"), 3, "{config}");
        }
    }
}
