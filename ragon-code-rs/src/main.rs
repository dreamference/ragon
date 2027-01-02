//! `ragon-code`: the command the agent runs to ask about code (spec §7.1).

use std::io::{self, Write};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};

use ragon_code::config::Settings;
use ragon_code::output::{self, Page};
use ragon_code::paths::Repo;
use ragon_code::router::Context;

#[derive(Parser)]
#[command(
    name = "ragon-code",
    about = "Answers questions about this repository's code from an index",
    disable_version_flag = true
)]
struct Cli {
    /// Print ragon-code's version and the tool versions it was built for.
    #[arg(long, short = 'V')]
    version: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Args, Clone, Default)]
struct PageArgs {
    /// Rows to print (default 40, at most 200).
    #[arg(long)]
    limit: Option<usize>,
    /// Skip this many rows (the next page).
    #[arg(long, default_value_t = 0)]
    offset: usize,
    /// The cursor printed with the previous page; the command fails if the index changed since.
    #[arg(long)]
    cursor: Option<String>,
    /// Keep only rows under this path prefix or matching this glob.
    #[arg(long)]
    path: Option<String>,
    /// Keep only compiler-exact rows.
    #[arg(long)]
    exact_only: bool,
    /// Keep only rows of this kind: def, read, write, import.
    #[arg(long)]
    kind: Option<String>,
    /// Print JSON instead of text.
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Where a name is defined.
    Def {
        name: String,
        #[command(flatten)]
        page: PageArgs,
    },
    /// Every reference to a definition.
    Refs {
        name: String,
        #[command(flatten)]
        page: PageArgs,
    },
    /// The definitions that refer to a definition.
    Callers {
        name: String,
        #[command(flatten)]
        page: PageArgs,
    },
    /// What a definition's body refers to.
    Callees {
        name: String,
        #[command(flatten)]
        page: PageArgs,
    },
    /// Implementations of a trait, interface or method.
    Impl {
        name: String,
        #[command(flatten)]
        page: PageArgs,
    },
    /// What breaks if a definition changes: its references, then theirs, to a depth.
    Impact {
        /// The definition; omit it with --diff.
        name: Option<String>,
        /// Start from every definition a diff touches: against HEAD, or the revision or range given.
        #[arg(long, num_args = 0..=1, default_missing_value = "HEAD")]
        diff: Option<String>,
        /// Levels to follow (default 3, at most 6).
        #[arg(long)]
        depth: Option<usize>,
        #[command(flatten)]
        page: PageArgs,
    },
    /// One definition's source, 100 lines at a time (`--offset` for the next).
    Show {
        name: String,
        #[command(flatten)]
        page: PageArgs,
    },
    /// The definitions of a file.
    Outline {
        file: String,
        #[command(flatten)]
        page: PageArgs,
    },
    /// Definitions whose name or body matches the words.
    Search {
        words: Vec<String>,
        #[command(flatten)]
        page: PageArgs,
    },
    /// Which layers exist, how fresh they are, and what is excluded.
    Status,
    /// Re-index the repository (outside the sandbox), or ask the session to (inside it).
    Index {
        /// Also run the executing exact indexers (Rust, Java, .NET) in a trusted repository.
        #[arg(long)]
        exact: bool,
        /// Removed: it lasted one run. Use `ragon-code submodules include <path>`.
        #[arg(long, hide = true)]
        include_submodules: bool,
        /// Run in the foreground and wait for the result.
        #[arg(long)]
        wait: bool,
    },
    /// A repository over 1 GB is indexed only after you say yes once: `include`, `exclude` or `auto`.
    Large {
        /// include, exclude or auto (ask again); omit to show the answer.
        verb: Option<String>,
    },
    /// Which submodules are indexed and why; `include`, `exclude` or `auto <path>` records your choice.
    Submodules {
        /// include, exclude or auto.
        verb: Option<String>,
        /// The submodule's path or name.
        path: Option<String>,
    },
    /// Delete this repository's indexes.
    Forget,
    /// Print the `# Code navigation` prompt block for this repository (used by the launcher).
    PromptBlock {
        /// The block that names the `code_*` tools, for a session the launcher gives them to.
        #[arg(long)]
        tools: bool,
    },
    /// Own indexing for one repository while a `ragon` session lives (started by the launcher).
    Session {
        #[arg(long)]
        parent_pid: Option<i32>,
    },
    /// Serve the same operations over MCP (stdio).
    Mcp,
    /// Supervise one index run (internal).
    #[command(hide = true)]
    Supervise,
    /// Add the SymbolInformation an indexer left out, so expt-convert accepts the index (internal).
    #[command(hide = true)]
    ScipRepair {
        input: std::path::PathBuf,
        output: std::path::PathBuf,
    },
}

fn main() -> ExitCode {
    // Before anything is read: this may be the program of another version.
    ragon_update_rollback::hand_over_at_start("ragon-code");
    let mut out = io::stdout();
    match run_cli(Cli::parse(), &mut out).and_then(|code| {
        out.flush()?;
        Ok(code)
    }) {
        Ok(code) => code,
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|err| err.kind() == io::ErrorKind::BrokenPipe) =>
        {
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("ragon-code: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run_cli(cli: Cli, out: &mut impl Write) -> anyhow::Result<ExitCode> {
    if cli.version {
        writeln!(out, "ragon-code {}", env!("CARGO_PKG_VERSION"))?;
        for (tool, version) in ragon_code::PINNED_TOOLS {
            writeln!(out, "  {tool} {version}")?;
        }
        return Ok(ExitCode::SUCCESS);
    }
    let Some(command) = cli.command else {
        eprintln!("ragon-code: a command is required; see `ragon-code --help`");
        return Ok(ExitCode::from(2));
    };
    run(command, out)
}

fn run(command: Command, out: &mut impl Write) -> anyhow::Result<ExitCode> {
    if let Command::ScipRepair { input, output } = &command {
        let (fixed, added) =
            ragon_code::scip_store::repair_missing_symbol_information(&std::fs::read(input)?)?;
        std::fs::write(output, fixed)?;
        if added > 0 {
            eprintln!("scip-repair: added {added} missing SymbolInformation entries");
        }
        return Ok(ExitCode::SUCCESS);
    }
    let cwd = std::env::current_dir()?;
    let repo = Repo::discover(&cwd)?;
    let settings = Settings::load(&repo.root);
    match command {
        Command::PromptBlock { tools } => {
            if let Some(block) = ragon_code::prompt::block(&repo, &settings, tools) {
                writeln!(out, "{block}")?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Session { parent_pid } => {
            ragon_code::paths::indexing_supported()?;
            ragon_code::session::run(repo, settings, parent_pid).map(|_| ExitCode::SUCCESS)
        }
        Command::Index {
            exact,
            include_submodules,
            wait,
        } => {
            ragon_code::paths::indexing_supported()?;
            if include_submodules {
                anyhow::bail!("--include-submodules is gone (it lasted one run): choose per submodule with `ragon-code submodules include <path>`");
            }
            ragon_code::index::request_or_run(&repo, &settings, exact, wait)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Large { verb } => {
            let choice = match verb.as_deref() {
                None => {
                    let held = ragon_code::submodules::large_repo_hold(
                        &repo,
                        ragon_code::submodules::LARGE_REPO_BYTES,
                    );
                    writeln!(
                        out,
                        "{}",
                        held.unwrap_or_else(|| "repository: eligible for indexing".into())
                    )?;
                    return Ok(ExitCode::SUCCESS);
                }
                Some("include") => Some(ragon_code::submodules::Choice::Include),
                Some("exclude") => Some(ragon_code::submodules::Choice::Exclude),
                Some("auto") => None,
                Some(other) => {
                    anyhow::bail!("`ragon-code large {other}`: use include, exclude or auto")
                }
            };
            ragon_code::submodules::set_repo_choice(&repo, choice)?;
            writeln!(
                out,
                "recorded in {}",
                ragon_code::submodules::choices_file().display()
            )?;
            match ragon_code::file_limit::held(&repo, &settings) {
                Some(why) => writeln!(out, "{why}")?,
                None => {
                    let _ = ragon_code::requests::append(
                        &repo.state_dir(),
                        ragon_code::requests::Request::Index,
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Submodules { verb, path } => {
            let lines = match (verb, path) {
                (None, _) => ragon_code::submodules::listing(
                    &repo,
                    &ragon_code::submodules::evaluate(&repo, &settings),
                ),
                (Some(verb), Some(path)) => {
                    let lines = ragon_code::submodules::change(&repo, &settings, &verb, &path)?;
                    // A change adds or drops the submodule's files: ask for a re-index, as a
                    // query that found changed files does. Without a session, the next launch or
                    // `ragon-code index` picks it up.
                    if ragon_code::file_limit::held(&repo, &settings).is_none() {
                        let _ = ragon_code::requests::append(
                            &repo.state_dir(),
                            ragon_code::requests::Request::Index,
                        );
                    }
                    lines
                }
                (Some(verb), None) => {
                    anyhow::bail!("`ragon-code submodules {verb}` needs the submodule's path")
                }
            };
            writeln!(out, "{}", lines.join("\n"))?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Supervise => ragon_code::index::supervise().map(|_| ExitCode::SUCCESS),
        Command::Forget => {
            ragon_code::index::forget(&repo)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Mcp => ragon_code::mcp::serve(repo, settings).map(|_| ExitCode::SUCCESS),
        Command::Status => {
            let context = Context::load(repo, settings)?;
            writeln!(out, "{}", context.status().join("\n"))?;
            Ok(ExitCode::SUCCESS)
        }
        query => answer(repo, settings, query, out),
    }
}

fn answer(
    repo: Repo,
    settings: Settings,
    command: Command,
    out: &mut impl Write,
) -> anyhow::Result<ExitCode> {
    let limit_default = settings.row_limit;
    let context = Context::load(repo, settings)?;
    if !context.has_index() {
        if let Some(error) = &context.graph_error {
            writeln!(out, "universal layer unavailable: {error}")?;
        } else if context
            .repo
            .state_dir()
            .join("code_index.building")
            .exists()
        {
            writeln!(out, "index not ready yet: it is being built; use rg until `ragon-code status` reports it ready")?;
        } else {
            writeln!(
                out,
                "{}",
                ragon_code::paths::no_index_yet(ragon_code::paths::indexing_here(), true)
            )?;
        }
        return Ok(ExitCode::from(3));
    }
    // One retry if codebase-memory committed a re-index while this answer was read (§7.5).
    let (context, (mut answer, body, page)) =
        context.answer_with(|context| compute(context, &command))?;
    let page_options = Page {
        limit: page.limit.unwrap_or(if body.is_some() {
            output::SHOW_LINES
        } else {
            limit_default
        }),
        offset: page.offset,
        cursor: page.cursor.clone(),
        path: page
            .path
            .as_deref()
            .map(|path| output::repository_relative(path, &context.repo.root)),
        exact_only: page.exact_only,
        kind: page.kind.clone(),
    };
    output::narrow(&mut answer, &page_options)?;
    if page.json {
        writeln!(out, "{}", serde_json::to_string_pretty(&answer)?)?;
    } else {
        writeln!(
            out,
            "{}",
            output::render(&answer, &page_options, body.as_ref())
        )?;
    }
    Ok(ExitCode::SUCCESS)
}

type Computed = (
    ragon_code::router::Answer,
    Option<output::ShowBody>,
    PageArgs,
);

fn compute(context: &Context, command: &Command) -> anyhow::Result<Computed> {
    Ok(match command {
        Command::Def { name, page } => (context.def(name)?, None, page.clone()),
        Command::Refs { name, page } => (context.refs(name)?, None, page.clone()),
        Command::Callers { name, page } => (context.callers(name)?, None, page.clone()),
        Command::Callees { name, page } => (context.callees(name)?, None, page.clone()),
        Command::Impl { name, page } => (context.implementations(name)?, None, page.clone()),
        Command::Impact {
            name,
            diff,
            depth,
            page,
        } => {
            let depth = depth.unwrap_or(ragon_code::router::IMPACT_DEPTH);
            let answer = match (name, diff) {
                (Some(name), None) => context.impact(name, depth)?,
                (None, Some(rev)) => context.impact_of_diff(rev, depth)?,
                _ => anyhow::bail!(
                    "`ragon-code impact` takes a name or --diff, not both and not neither"
                ),
            };
            (answer, None, page.clone())
        }
        Command::Outline { file, page } => (context.outline(file)?, None, page.clone()),
        Command::Search { words, page } => (context.search(&words.join(" "))?, None, page.clone()),
        Command::Show { name, page } => {
            let (answer, body) = context.show(name)?;
            (answer, body, page.clone())
        }
        _ => unreachable!("handled in run"),
    })
}
