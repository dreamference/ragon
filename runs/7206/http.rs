use std::io;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use reqwest::{blocking::Client, redirect::Policy, Certificate, Method};
use serde::Deserialize;

#[derive(Deserialize)]
struct Request {
    url: String,
    method: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
}

fn request() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let ip: IpAddr = args.next().ok_or("missing bridge address")?.parse()?;
    let ca = std::fs::read(args.next().ok_or("missing fixture CA")?)?;
    let input: Request = serde_json::from_reader(io::stdin().lock())?;
    let url = reqwest::Url::parse(&input.url)?;
    if url.scheme() != "https" || url.host_str() != Some("control.test") {
        return Err("request outside fixture".into());
    }
    let client = Client::builder()
        .no_proxy()
        .tls_built_in_root_certs(false)
        .redirect(Policy::none())
        .resolve("control.test", SocketAddr::new(ip, 443))
        .add_root_certificate(Certificate::from_pem(&ca)?)
        .timeout(Duration::from_secs(8))
        .build()?;
    let mut request = client.request(input.method.parse::<Method>()?, url);
    for (name, value) in input.headers {
        request = request.header(name, value);
    }
    if let Some(body) = input.body {
        request = request.body(body);
    }
    let response = request.send()?;
    let status = response.status().as_u16();
    let headers: Result<Vec<_>, _> = response
        .headers()
        .iter()
        .map(|(name, value)| Ok::<_, reqwest::header::ToStrError>((name.as_str(), value.to_str()?)))
        .collect();
    let headers = headers?
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect::<Vec<_>>();
    serde_json::to_writer(io::stdout().lock(), &(status, headers, response.text()?))?;
    Ok(())
}

fn main() {
    if request().is_err() {
        eprintln!("Rust HTTP transport failed");
        std::process::exit(1);
    }
}
