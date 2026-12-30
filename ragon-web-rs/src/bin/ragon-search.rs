//! `ragon-search "query" [-n N] [--json]`: search the web through this machine's SearXNG.
//! `ragon-search --read "query" [--pages N]`: search, then read the top results and print extracts.

use std::io::{self, Write};
use std::process::ExitCode;

use clap::Parser;
use ragon_web::read;
use ragon_web::search;

/// Search the web through the SearXNG instance on this machine.
#[derive(Parser)]
#[command(name = "ragon-search", version)]
struct Args {
    /// Search terms
    #[arg(required = true, num_args = 1..)]
    query: Vec<String>,

    /// Results to return
    #[arg(
        short = 'n',
        long = "max-results",
        default_value_t = 5,
        allow_negative_numbers = true
    )]
    max_results: i64,

    /// Emit JSON instead of text
    #[arg(long)]
    json: bool,

    /// Also read the top results: print numbered sources and an extract of each page
    #[arg(long)]
    read: bool,

    /// With --read: pages to read (1 to 5)
    #[arg(long, default_value_t = read::DEFAULT_PAGES as i64, allow_negative_numbers = true, requires = "read")]
    pages: i64,

    /// What to search: general (the default), news, science, it, map, images, videos, music,
    /// files, social, books, dictionaries, wikimedia, movies, weather
    #[arg(long, short = 'c')]
    category: Option<String>,

    /// Only results from the last day, week, month or year (engines that cannot filter are skipped)
    #[arg(long, short = 't')]
    time: Option<String>,

    /// Result language: a code such as en, pt, uk, fr, de, es (default: detected from the query)
    #[arg(long, short = 'l')]
    lang: Option<String>,
}

fn main() -> ExitCode {
    // Before anything is read: this may be the program of another version.
    ragon_update_rollback::hand_over_at_start("ragon-search");
    let args = Args::parse();
    ragon_web::with_stdout("ragon-search", |out| run(args, out))
}

fn run(args: Args, out: &mut impl Write) -> io::Result<ExitCode> {
    // Before anything asks whom this machine follows (tracker #1821).
    ragon_web::node_locator::set_service_primary(
        ragon_supervisor::followed_primary::service_primary,
    );
    let level = ragon_web::level();
    if let Some(message) = ragon_web::refusal_now() {
        // Nothing is sent, and no hint: nothing is broken. `--json` says the level, so a script
        // can tell a refused search from an empty one.
        if args.json {
            let refused = serde_json::json!({"airgapped": level.name(), "error": message});
            writeln!(
                out,
                "{}",
                serde_json::to_string_pretty(&refused).unwrap_or_default()
            )?;
        } else {
            writeln!(out, "❌ {message}")?;
        }
        return Ok(ExitCode::FAILURE);
    }
    let options = match search::SearchOptions::new(
        args.category.as_deref(),
        args.time.as_deref(),
        args.lang.as_deref(),
    ) {
        Ok(options) => options,
        Err(message) => {
            print_error(out, args.json, &message, None)?;
            return Ok(ExitCode::from(2));
        }
    };
    if args.read {
        return match read::search_and_read_with(
            &search::searxng_url(),
            &args.query.join(" "),
            read::pages_wanted(args.pages),
            level,
            &options,
        ) {
            Ok(payload) => {
                if args.json {
                    writeln!(
                        out,
                        "{}",
                        serde_json::to_string_pretty(&payload).unwrap_or_default()
                    )?;
                } else {
                    write!(out, "{}", read::render_text(&payload))?;
                }
                Ok(ExitCode::SUCCESS)
            }
            Err(error) => {
                print_error(out, args.json, &error.error, error.hint.as_deref())?;
                Ok(ExitCode::FAILURE)
            }
        };
    }
    match search::search_with(
        &search::searxng_url(),
        &args.query.join(" "),
        args.max_results,
        level,
        ragon_web::node_locator::remote_node().as_ref(),
        &options,
    ) {
        Ok(payload) => {
            if args.json {
                writeln!(
                    out,
                    "{}",
                    serde_json::to_string_pretty(&payload).unwrap_or_default()
                )?;
            } else {
                write!(out, "{}", search::render_text(&payload))?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => {
            print_error(out, args.json, &error.error, error.hint.as_deref())?;
            Ok(ExitCode::FAILURE)
        }
    }
}

/// A failure, as JSON (`error`, and `hint` when there is one) under `--json`, so a script reads
/// every outcome the same way.
fn print_error(
    out: &mut impl Write,
    json: bool,
    error: &str,
    hint: Option<&str>,
) -> io::Result<()> {
    if json {
        let mut printed = serde_json::json!({"error": error});
        if let Some(hint) = hint {
            printed["hint"] = hint.into();
        }
        writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&printed).unwrap_or_default()
        )?;
    } else {
        writeln!(out, "❌ {error}")?;
        if let Some(hint) = hint {
            writeln!(out, "💡 {hint}")?;
        }
    }
    Ok(())
}
