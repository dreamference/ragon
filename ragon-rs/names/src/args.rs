//! The command line of `ragon-names-service`, parsed apart from `main` so it is testable. Every
//! flag needs its operand: a flag at the end of the line with no value is an error, never an
//! absent flag (a dangling `--tls-cert` must not start the service in plaintext on loopback).

pub const USAGE: &str = "usage: ragon-names-service --listen ADDR --zone SUFFIX --data DIR [--tls-cert PEM --tls-key PEM]";

const FLAGS: [&str; 5] = ["--listen", "--zone", "--data", "--tls-cert", "--tls-key"];

#[derive(Debug, PartialEq, Eq)]
pub struct ServiceArgs {
    pub listen: String,
    pub zone: String,
    pub data: String,
    pub tls: Option<(String, String)>,
}

/// Parses the arguments (without the program name). `Err` carries the message and exit code.
pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<ServiceArgs, (String, i32)> {
    let mut listen = "127.0.0.1:8053".to_string();
    let (mut zone, mut data, mut cert, mut key) = (None, None, None, None);
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let slot = match a.as_str() {
            f if FLAGS.contains(&f) => a.as_str(),
            _ => return Err((USAGE.to_string(), 2)),
        };
        let value = it.next().ok_or_else(|| (format!("{slot} needs a value"), 2))?;
        if FLAGS.contains(&value.as_str()) {
            // A recognized flag where an operand belongs means the operand is missing.
            return Err((format!("{slot} needs a value"), 2));
        }
        match slot {
            "--listen" => listen = value,
            "--zone" => zone = Some(value),
            "--data" => data = Some(value),
            "--tls-cert" => cert = Some(value),
            _ => key = Some(value),
        }
    }
    let (Some(zone), Some(data)) = (zone, data) else {
        return Err(("--zone and --data are required".to_string(), 2));
    };
    let tls = match (cert, key) {
        (None, None) => None,
        (Some(c), Some(k)) => Some((c, k)),
        _ => return Err(("--tls-cert and --tls-key go together".to_string(), 2)),
    };
    Ok(ServiceArgs { listen, zone, data, tls })
}
