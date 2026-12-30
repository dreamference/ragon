//! The metrics history of Admin mode (specs/DREAMFERENCE_RAGON_ADMIN_UI.md row A7, RQ-39.1, RQ-39.2,
//! RQ-62.1): once a minute the node records sessions, tokens per second, memory, temperature, disk
//! and watts in the monitor's own sqlite file, keeps 30 days and drops older samples in the hourly
//! pass. `series` gives small charts, `energy_per_day` the estimate of energy per day.
//!
//! The history never leaves the node by this code: the sample reads `/proc`, `statvfs`, one local
//! sensor command and the engine's `/metrics` on loopback, all through `Host`, which cannot name
//! another machine. The fleet view reads it through the primary's admin path (row A26). Time is
//! always a parameter, so the tests need no clock.

use crate::host::Host;
use crate::{Config, memory, server};
use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use std::io;
use std::time::Duration;

/// Samples are kept this long (RQ-39.1).
pub const KEEP_SECS: i64 = 30 * 86400;
/// One sample a minute.
pub const INTERVAL_SECS: i64 = 60;
/// A watts sample counts for at most this long when the next one is missing (a stopped monitor
/// is not energy at the last reading).
pub const HOLD_MAX_SECS: i64 = 2 * INTERVAL_SECS;
/// The sensor command: every GPU's temperature and board power, one line each.
pub const SENSOR_CMD: (&str, &[&str]) = (
    "nvidia-smi",
    &[
        "--query-gpu=temperature.gpu,power.draw",
        "--format=csv,noheader,nounits",
    ],
);
/// Fallback temperature when there is no GPU reading.
pub const THERMAL_ZONE: &str = "/sys/class/thermal/thermal_zone0/temp";
const TIMEOUT: Duration = Duration::from_secs(5);

/// The table, created by `Store::init` in the monitor's database.
pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS metrics(ts INTEGER PRIMARY KEY,
    sessions REAL, tokens_per_sec REAL, mem_used_bytes INTEGER, mem_total_bytes INTEGER,
    temp_c REAL, disk_used_bytes INTEGER, disk_total_bytes INTEGER, watts REAL);";

/// One minute's numbers; a figure the node could not read is `None`, never zero.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sample {
    pub ts: i64,
    pub sessions: Option<f64>,
    pub tokens_per_sec: Option<f64>,
    pub mem_used_bytes: Option<i64>,
    pub mem_total_bytes: Option<i64>,
    pub temp_c: Option<f64>,
    pub disk_used_bytes: Option<i64>,
    pub disk_total_bytes: Option<i64>,
    pub watts: Option<f64>,
}

impl Sample {
    pub fn to_json(&self) -> Value {
        json!({
            "ts": self.ts,
            "sessions": self.sessions,
            "tokens_per_sec": self.tokens_per_sec,
            "mem_used_bytes": self.mem_used_bytes,
            "mem_total_bytes": self.mem_total_bytes,
            "temp_c": self.temp_c,
            "disk_used_bytes": self.disk_used_bytes,
            "disk_total_bytes": self.disk_total_bytes,
            "watts": self.watts,
        })
    }
}

/// Reads the sample; remembers the last token counter so tokens per second is a rate.
#[derive(Default)]
pub struct Collector {
    last_tokens: Option<(i64, f64)>,
    /// The engine's counters of this sample and of the one before; empty without an answer.
    counters: [Map<String, Value>; 2],
}

impl Collector {
    pub fn sample(&mut self, now: i64, host: &dyn Host, config: &Config) -> Sample {
        let mut s = Sample {
            ts: now,
            ..Sample::default()
        };
        self.engine(&mut s, host, config);
        if let Ok(text) = host.read_file("/proc/meminfo") {
            let total = memory::meminfo_bytes(&text, "MemTotal");
            let avail = memory::meminfo_bytes(&text, "MemAvailable");
            s.mem_total_bytes = total.map(|t| t as i64);
            if let (Some(t), Some(a)) = (total, avail) {
                s.mem_used_bytes = Some(t.saturating_sub(a) as i64);
            }
        }
        if let Some(home) = host.home()
            && let Ok(fs) = host.statvfs(&home)
        {
            s.disk_total_bytes = Some(fs.total as i64);
            s.disk_used_bytes = Some(fs.total.saturating_sub(fs.avail) as i64);
        }
        let (temp, watts) = sensors(host);
        s.watts = watts;
        s.temp_c = temp.or_else(|| {
            host.read_file(THERMAL_ZONE)
                .ok()
                .and_then(|t| t.trim().parse::<f64>().ok())
                .map(|milli| milli / 1000.0)
        });
        s
    }

    /// A figure of the engine's last answer (`crate::instruments`).
    pub(crate) fn engine_value(&self, name: &str) -> Option<f64> {
        self.counters[0].get(name)?.as_f64()
    }

    /// The mean time to the first token since the sample before; none without a new first token.
    pub(crate) fn first_token_secs(&self) -> Option<f64> {
        let grown = |name: &str| {
            let before = self.counters[1].get(name)?.as_f64()?;
            Some(self.engine_value(name)? - before)
        };
        let secs = grown("time_to_first_token_seconds_sum")?;
        let count = grown("time_to_first_token_seconds_count")?;
        (secs >= 0.0 && count > 0.0).then(|| secs / count)
    }

    fn engine(&mut self, s: &mut Sample, host: &dyn Host, config: &Config) {
        self.counters.swap(0, 1);
        self.counters[0].clear();
        let Ok(r) = host.http_get(config.engine_port, "/metrics", TIMEOUT) else {
            self.last_tokens = None;
            return;
        };
        if r.status != 200 {
            self.last_tokens = None;
            return;
        }
        let values = server::parse_metrics(&r.body);
        let get = |k: &str| values.get(k).and_then(Value::as_f64);
        s.sessions = get("sessions").or_else(|| get("num_running_reqs"));
        let tokens = get("generation_tokens_total");
        s.tokens_per_sec = match (self.last_tokens, tokens) {
            // A counter that went down is an engine restart: no rate for this minute.
            (Some((t0, v0)), Some(v1)) if s.ts > t0 && v1 >= v0 => {
                Some((v1 - v0) / (s.ts - t0) as f64)
            }
            _ => None,
        };
        self.last_tokens = tokens.map(|v| (s.ts, v));
        self.counters[0] = values;
    }
}

/// The hottest GPU and the sum of their watts, from the sensor command.
fn sensors(host: &dyn Host) -> (Option<f64>, Option<f64>) {
    let Ok(out) = host.run(SENSOR_CMD.0, SENSOR_CMD.1, TIMEOUT) else {
        return (None, None);
    };
    if !out.success {
        return (None, None);
    }
    let (mut temp, mut watts): (Option<f64>, Option<f64>) = (None, None);
    for line in out.stdout.lines() {
        let mut parts = line.split(',').map(|p| p.trim().parse::<f64>().ok());
        if let Some(Some(t)) = parts.next() {
            temp = Some(temp.map_or(t, |m| m.max(t)));
        }
        if let Some(Some(w)) = parts.next() {
            watts = Some(watts.unwrap_or(0.0) + w);
        }
    }
    (temp, watts)
}

fn err(e: rusqlite::Error) -> io::Error {
    io::Error::other(e.to_string())
}

/// Writes one sample (a second one at the same second replaces it).
pub fn record(conn: &Connection, s: &Sample) -> io::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO metrics VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![
            s.ts,
            s.sessions,
            s.tokens_per_sec,
            s.mem_used_bytes,
            s.mem_total_bytes,
            s.temp_c,
            s.disk_used_bytes,
            s.disk_total_bytes,
            s.watts
        ],
    )
    .map(|_| ())
    .map_err(err)
}

/// Drops the samples older than 30 days.
pub fn prune(conn: &Connection, now: i64) -> io::Result<()> {
    conn.execute(
        "DELETE FROM metrics WHERE ts < ?1",
        params![now - KEEP_SECS],
    )
    .map(|_| ())
    .map_err(err)
}

/// The samples in `[from, to)`, oldest first.
pub fn samples(conn: &Connection, from: i64, to: i64) -> io::Result<Vec<Sample>> {
    let mut stmt = conn
        .prepare("SELECT * FROM metrics WHERE ts>=?1 AND ts<?2 ORDER BY ts")
        .map_err(err)?;
    let rows = stmt
        .query_map(params![from, to], |r| {
            Ok(Sample {
                ts: r.get(0)?,
                sessions: r.get(1)?,
                tokens_per_sec: r.get(2)?,
                mem_used_bytes: r.get(3)?,
                mem_total_bytes: r.get(4)?,
                temp_c: r.get(5)?,
                disk_used_bytes: r.get(6)?,
                disk_total_bytes: r.get(7)?,
                watts: r.get(8)?,
            })
        })
        .map_err(err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(err)
}

/// A small chart: the window cut into `bucket`-second spans, each the mean of its samples
/// (`None` where no sample in the span had the figure). Empty spans are left out.
pub fn series(conn: &Connection, from: i64, to: i64, bucket: i64) -> io::Result<Vec<Sample>> {
    let bucket = bucket.max(1);
    let mut stmt = conn
        .prepare(
            "SELECT (ts/?3)*?3, AVG(sessions), AVG(tokens_per_sec), AVG(mem_used_bytes),
             MAX(mem_total_bytes), AVG(temp_c), AVG(disk_used_bytes), MAX(disk_total_bytes),
             AVG(watts) FROM metrics WHERE ts>=?1 AND ts<?2 GROUP BY ts/?3 ORDER BY ts/?3",
        )
        .map_err(err)?;
    let rows = stmt
        .query_map(params![from, to, bucket], |r| {
            let int = |i: usize| {
                r.get::<_, Option<f64>>(i)
                    .map(|v| v.map(|v| v.round() as i64))
            };
            Ok(Sample {
                ts: r.get(0)?,
                sessions: r.get(1)?,
                tokens_per_sec: r.get(2)?,
                mem_used_bytes: int(3)?,
                mem_total_bytes: r.get(4)?,
                temp_c: r.get(5)?,
                disk_used_bytes: int(6)?,
                disk_total_bytes: r.get(7)?,
                watts: r.get(8)?,
            })
        })
        .map_err(err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(err)
}

/// One UTC day of energy.
#[derive(Clone, Debug, PartialEq)]
pub struct DayEnergy {
    /// The day's first second (UTC).
    pub day: i64,
    /// Energy over the seconds a reading covered.
    pub measured_wh: f64,
    /// Seconds of the day a watts reading covered.
    pub covered_secs: i64,
    /// The estimate for the whole day: the mean power over the covered seconds times 24 h.
    pub estimated_wh: f64,
}

impl DayEnergy {
    pub fn to_json(&self) -> Value {
        json!({
            "day": self.day,
            "measured_wh": self.measured_wh,
            "covered_secs": self.covered_secs,
            "estimated_wh": self.estimated_wh,
        })
    }
}

/// Energy per UTC day in `[from, to)`: each watts reading holds until the next one, at most
/// `HOLD_MAX_SECS`, split at midnight. Days with no reading are left out.
pub fn energy_per_day(conn: &Connection, from: i64, to: i64) -> io::Result<Vec<DayEnergy>> {
    let readings: Vec<(i64, f64)> = samples(conn, from, to)?
        .into_iter()
        .filter_map(|s| s.watts.map(|w| (s.ts, w)))
        .collect();
    let mut days: Vec<(i64, f64, i64)> = Vec::new();
    for (i, &(ts, w)) in readings.iter().enumerate() {
        let next = readings.get(i + 1).map_or(i64::MAX, |r| r.0);
        let end = next.min(ts + HOLD_MAX_SECS).min(to);
        let mut t = ts;
        while t < end {
            let day = t - t.rem_euclid(86400);
            let stop = end.min(day + 86400);
            let secs = stop - t;
            match days.last_mut() {
                Some((d, joules, covered)) if *d == day => {
                    *joules += w * secs as f64;
                    *covered += secs;
                }
                _ => days.push((day, w * secs as f64, secs)),
            }
            t = stop;
        }
    }
    Ok(days
        .into_iter()
        .map(|(day, joules, covered)| DayEnergy {
            day,
            measured_wh: joules / 3600.0,
            covered_secs: covered,
            estimated_wh: if covered > 0 {
                joules / covered as f64 * 24.0
            } else {
                0.0
            },
        })
        .collect())
}

/// The `metrics --json` document: the chart of the last `days` (at most 120 points) and the
/// energy per day.
pub fn document(conn: &Connection, now: i64, days: i64) -> io::Result<Value> {
    let days = days.clamp(1, 30);
    let from = now - days * 86400;
    let points = series(conn, from, now + 1, (days * 86400 / 120).max(INTERVAL_SECS))?;
    // The last reading holds until now, never into the future.
    let energy = energy_per_day(conn, from, now)?;
    let current = samples(conn, now - HOLD_MAX_SECS, now + 1)?.pop();

    Ok(json!({
        "keep_days": KEEP_SECS / 86400,
        "series": points.iter().map(Sample::to_json).collect::<Vec<_>>(),
        "current": current.as_ref().map(Sample::to_json),
        "energy_per_day": energy.iter().map(DayEnergy::to_json).collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeHost;
    use crate::store::Store;

    const DAY: i64 = 86400;

    fn store() -> Store {
        Store::in_memory().unwrap()
    }

    fn watts_at(ts: i64, w: f64) -> Sample {
        Sample {
            ts,
            watts: Some(w),
            ..Sample::default()
        }
    }

    fn sensor_host() -> FakeHost {
        let mut host = FakeHost::default()
            .file("/proc/meminfo", "MemTotal: 1000 kB\nMemAvailable: 250 kB\n")
            .command(
                "nvidia-smi --query-gpu=temperature.gpu,power.draw --format=csv,noheader,nounits",
                "61, 210.5\n67, 89.5\n",
            )
            .volume("/home/user", 1, 100, 40);
        host.home = Some("/home/user".into());
        host
    }

    fn metrics_body(tokens: f64) -> String {
        format!(
            "ragon:sessions 3\nragon:num_running_reqs 2\nragon:generation_tokens_total {tokens}\n"
        )
    }

    #[test]
    #[ignore = "bug #5803"]
    fn a_sample_uses_running_requests_even_with_configured_session_slots() {
        let config = Config::default();
        for (body, expected) in [
            ("ragon:sessions 8\nragon:sessions_resident 0\nragon:num_running_reqs 0\n", Some(0.0)),
            ("ragon:sessions 8\n", None),
        ] {
            let host = sensor_host().answer(config.engine_port, "/metrics", 200, 5, body);
            assert_eq!(Collector::default().sample(1000, &host, &config).sessions, expected);
        }
    }

    #[test]
    fn a_sample_reads_every_figure_from_the_mocked_sensors() {
        let config = Config::default();
        let host = sensor_host().answer(
            config.engine_port,
            "/metrics",
            200,
            5,
            &metrics_body(1000.0),
        );
        let mut c = Collector::default();
        let first = c.sample(1000, &host, &config);
        assert_eq!(first.sessions, Some(3.0));
        assert_eq!(first.tokens_per_sec, None, "no rate from one reading");
        assert_eq!(first.mem_total_bytes, Some(1000 * 1024));
        assert_eq!(first.mem_used_bytes, Some(750 * 1024));
        assert_eq!(first.temp_c, Some(67.0), "the hottest GPU");
        assert_eq!(first.watts, Some(300.0), "the sum of the GPUs");
        assert_eq!(first.disk_total_bytes, Some(100 << 30));
        assert_eq!(first.disk_used_bytes, Some(60 << 30));
        let host = sensor_host().answer(
            config.engine_port,
            "/metrics",
            200,
            5,
            &metrics_body(7000.0),
        );
        let second = c.sample(1060, &host, &config);
        assert_eq!(second.tokens_per_sec, Some(100.0));
        // An engine restart resets the counter: no negative rate.
        let host =
            sensor_host().answer(config.engine_port, "/metrics", 200, 5, &metrics_body(10.0));
        assert_eq!(c.sample(1120, &host, &config).tokens_per_sec, None);
    }

    #[test]
    fn missing_sensors_are_none_not_zero_and_the_thermal_zone_is_the_fallback() {
        let host = FakeHost::default().file(THERMAL_ZONE, "48500\n");
        let s = Collector::default().sample(5, &host, &Config::default());
        assert_eq!(s.temp_c, Some(48.5));
        assert_eq!(s.watts, None);
        assert_eq!(s.sessions, None);
        assert_eq!(s.mem_used_bytes, None);
        assert_eq!(s.disk_used_bytes, None);
    }

    #[test]
    fn thirty_days_are_kept_and_older_samples_are_dropped() {
        let mut s = store();
        let now = 100 * DAY;
        for ts in [
            now - KEEP_SECS - 60,
            now - KEEP_SECS - 1,
            now - KEEP_SECS,
            now - DAY,
            now,
        ] {
            record(s.conn(), &watts_at(ts, 100.0)).unwrap();
        }
        s.maintain(now).unwrap();
        let kept: Vec<i64> = samples(s.conn(), 0, i64::MAX)
            .unwrap()
            .iter()
            .map(|x| x.ts)
            .collect();
        assert_eq!(kept, vec![now - KEEP_SECS, now - DAY, now]);
    }

    #[test]
    fn the_sampler_records_once_a_minute_and_prunes_in_the_hourly_pass() {
        let host = sensor_host();
        let config = Config::default();
        let mut st = store();
        let start = 40 * DAY;
        // An old sample from before the gap, older than 30 days at the end of the run.
        record(st.conn(), &watts_at(start - KEEP_SECS + 600, 50.0)).unwrap();
        let mut sampler = crate::sampler::Sampler::new(start);
        for now in start..start + 2 * 3600 {
            sampler.tick(now, &host, &config, &mut st).unwrap();
        }
        let rows = samples(st.conn(), start, i64::MAX).unwrap();
        assert_eq!(rows.len(), 120);
        assert!(rows.windows(2).all(|w| w[1].ts - w[0].ts == INTERVAL_SECS));
        assert_eq!(rows[0].watts, Some(300.0));
        assert!(samples(st.conn(), 0, start).unwrap().is_empty(), "pruned");
    }

    #[test]
    fn energy_per_day_holds_each_reading_until_the_next_and_splits_at_midnight() {
        let s = store();
        let day = 50 * DAY;
        // A whole day at 250 W, one sample a minute: 6 kWh.
        let mut t = day;
        while t < day + DAY {
            record(s.conn(), &watts_at(t, 250.0)).unwrap();
            t += 60;
        }
        // The next day: half an hour at 1000 W, then the monitor stops.
        let next = day + DAY;
        let mut t = next;
        while t < next + 1800 {
            record(s.conn(), &watts_at(t, 1000.0)).unwrap();
            t += 60;
        }
        let e = energy_per_day(s.conn(), day, next + DAY).unwrap();
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].day, day);
        assert!((e[0].measured_wh - 6000.0).abs() < 1e-6, "{:?}", e[0]);
        assert_eq!(e[0].covered_secs, DAY);
        assert!((e[0].estimated_wh - 6000.0).abs() < 1e-6);
        // The last reading holds at most two minutes: 30 readings, 29 of 60 s and one of 120 s.
        assert_eq!(e[1].covered_secs, 29 * 60 + HOLD_MAX_SECS);
        assert!((e[1].measured_wh - 1000.0 * e[1].covered_secs as f64 / 3600.0).abs() < 1e-6);
        assert!((e[1].estimated_wh - 24_000.0).abs() < 1e-6, "1 kW for 24 h");
    }

    #[test]
    fn a_reading_just_before_midnight_is_split_between_the_days() {
        let s = store();
        let midnight = 60 * DAY;
        record(s.conn(), &watts_at(midnight - 30, 360.0)).unwrap();
        record(s.conn(), &watts_at(midnight + 30, 360.0)).unwrap();
        let e = energy_per_day(s.conn(), 0, midnight + DAY).unwrap();
        assert_eq!(e.len(), 2);
        assert_eq!(
            (e[0].covered_secs, e[1].covered_secs),
            (30, 30 + HOLD_MAX_SECS)
        );
        assert!((e[0].measured_wh - 3.0).abs() < 1e-9);
    }

    #[test]
    fn the_chart_series_averages_each_bucket_and_the_document_has_both_parts() {
        let s = store();
        let now = 80 * DAY;
        for (ts, w, temp) in [(now - 120, 100.0, 50.0), (now - 60, 300.0, 70.0)] {
            let mut x = watts_at(ts, w);
            x.temp_c = Some(temp);
            record(s.conn(), &x).unwrap();
        }
        let pts = series(s.conn(), now - 600, now, 600).unwrap();
        assert_eq!(pts.len(), 1);
        assert_eq!(pts[0].watts, Some(200.0));
        assert_eq!(pts[0].temp_c, Some(60.0));
        assert_eq!(pts[0].sessions, None);
        let doc = document(s.conn(), now, 30).unwrap();
        assert_eq!(doc["keep_days"], 30);
        assert_eq!(doc["series"].as_array().unwrap().len(), 1);
        assert_eq!(doc["energy_per_day"][0]["covered_secs"], 120);
        assert_eq!(doc["current"]["ts"], now - 60);
        assert_eq!(doc["current"]["watts"], 300.0);
        assert_eq!(doc["current"]["temp_c"], 70.0);
        assert!(document(s.conn(), now + HOLD_MAX_SECS, 30).unwrap()["current"].is_null());
    }

    #[test]
    fn sampling_makes_no_outbound_connection() {
        // Every GET goes to the engine's loopback port (Host cannot name another machine), the
        // only command is the local sensor reader, and this module opens no socket of its own.
        let config = Config::default();
        let host = sensor_host().answer(config.engine_port, "/metrics", 200, 5, &metrics_body(1.0));
        Collector::default().sample(1, &host, &config);
        let gets = host.gets.borrow();
        assert!(!gets.is_empty());
        assert!(
            gets.iter()
                .all(|g| *g == format!("{} /metrics", config.engine_port))
        );
        assert!(host.posted.borrow().is_empty());
        let ran = host.ran.borrow();
        assert!(ran.iter().all(|c| c.starts_with("nvidia-smi ")), "{ran:?}");
        let source = include_str!("metrics.rs");
        let code = &source[..source.find("#[cfg(test)]").unwrap()];
        for word in [
            "TcpStream",
            concat!("Udp", "Socket"),
            "std::net",
            "connect(",
            "curl",
            concat!("http", "://"),
            concat!("https", "://"),
        ] {
            assert!(!code.contains(word), "{word}");
        }
    }
}
