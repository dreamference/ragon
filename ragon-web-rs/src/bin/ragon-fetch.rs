//! `ragon-fetch "https://…" [--max-chars N] [--json]`: print a web page as readable text.
//! `ragon-fetch --download <file> [--max-bytes N] "https://…"`: save a PDF for `ragon-docs`.

use std::io::{self, Write};
use std::process::ExitCode;

use clap::Parser;
use ragon_web::fetch;
use ragon_web::public_only::{Domains, PublicOnly, Refused};

/// Fetch a URL and print its readable text.
#[derive(Parser)]
#[command(name = "ragon-fetch", version)]
struct Args {
    /// Absolute http(s) URL. A Google share link (share.google, maps.app.goo.gl, goo.gl/maps) is
    /// resolved to the search or place it opens, without loading Google's page
    url: String,

    /// Characters to return (at most 100000)
    #[arg(long, default_value_t = fetch::DEFAULT_MAX_CHARS, allow_negative_numbers = true)]
    max_chars: i64,

    /// Emit JSON (url, final_url, status, content_type, title, text, truncated) instead of text
    #[arg(long)]
    json: bool,

    /// Fetch from public addresses only, never from this machine or its networks nor through a
    /// proxy, redirects included; with --json a refusal has `"refused": "not_public"`, or
    /// `"not_allowed"` or `"proxied"`
    #[arg(long, conflicts_with = "download")]
    public_only: bool,

    /// With --public-only: ask only this domain and its subdomains, redirects included (repeatable)
    #[arg(long, value_name = "DOMAIN", requires = "public_only")]
    allow_domain: Vec<String>,

    /// With --public-only: never ask this domain or its subdomains (repeatable)
    #[arg(long, value_name = "DOMAIN", requires = "public_only")]
    block_domain: Vec<String>,

    /// Save the body to this new file instead, only if it is a PDF (pdf_search's download)
    #[arg(long, value_name = "FILE")]
    download: Option<std::path::PathBuf>,

    /// With --download: the largest body kept, in bytes
    #[arg(long, default_value_t = fetch::DOWNLOAD_DEFAULT_BYTES, requires = "download")]
    max_bytes: u64,
}

fn main() -> ExitCode {
    // Before anything is read: this may be the program of another version.
    ragon_update_rollback::hand_over_at_start("ragon-fetch");
    let args = Args::parse();
    ragon_web::with_stdout("ragon-fetch", |out| run(args, out))
}

fn run(args: Args, out: &mut impl Write) -> io::Result<ExitCode> {
    if let Some(message) = ragon_web::refusal_now() {
        // As `ragon-search --json`: the level, so a script can tell a refusal from a failure.
        if args.json && args.download.is_none() {
            let level = ragon_web::level().name();
            print_json(
                out,
                &serde_json::json!({"airgapped": level, "error": message}),
            )?;
        } else {
            writeln!(out, "❌ {message}")?;
        }
        return Ok(ExitCode::FAILURE);
    }
    if let Some(dest) = &args.download {
        return match fetch::download_pdf(&args.url, dest, args.max_bytes) {
            Ok(saved) => {
                writeln!(out, "{}", serde_json::to_string(&saved).unwrap_or_default())?;
                Ok(ExitCode::SUCCESS)
            }
            Err(error) => {
                writeln!(out, "❌ {error}")?;
                Ok(ExitCode::FAILURE)
            }
        };
    }
    let guard = PublicOnly::within(Domains {
        allowed: args.allow_domain.clone(),
        blocked: args.block_domain.clone(),
    });
    let fetched = if args.public_only {
        fetch::fetch_public(&args.url, args.max_chars, &guard)
    } else {
        fetch::fetch(&args.url, args.max_chars)
    };
    match fetched {
        Ok(page) => {
            if args.json {
                writeln!(
                    out,
                    "{}",
                    serde_json::to_string_pretty(&page).unwrap_or_default()
                )?;
            } else {
                write!(out, "{}", fetch::render_text(&page, args.max_chars))?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => {
            let refused = guard.refused().map(|why| match why {
                Refused::NotPublic => "not_public",
                Refused::NotAllowed => "not_allowed",
                Refused::Proxied => "proxied",
            });
            if args.json && refused.is_some() {
                print_json(
                    out,
                    &serde_json::json!({"error": error, "refused": refused}),
                )?;
            } else if args.json {
                print_json(out, &serde_json::json!({"error": error}))?;
            } else {
                writeln!(out, "❌ {error}")?;
            }
            Ok(ExitCode::FAILURE)
        }
    }
}

fn print_json(out: &mut impl Write, value: &serde_json::Value) -> io::Result<()> {
    writeln!(
        out,
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_default()
    )
}
