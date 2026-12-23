mod mcp;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use alain_core::{
    ChangedLineRange, ChangedSummary, ContextRequest, ContextResponse, ExplainResponse,
    HistorySearchResponse, HistorySummary, ImpactResponse, Index, IndexSummary, OwnersResponse,
    ProjectIndexSummary, RefsResponse, RevisionSpec, SearchResponse, WhenResponse, WhyResponse,
};
use alain_engine::{ProgressEvent, ProgressSink, Repo};
use anyhow::{anyhow, bail, Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use notify::Watcher;
use serde::Serialize;

const MAX_INLINE_DIFF_BYTES: usize = 8 * 1024 * 1024;

#[derive(Parser)]
#[command(
    name = "alain",
    version,
    about = "Local codebase memory for coding agents.",
    long_about = "Alain is a local codebase memory for coding agents: why code exists, who has touched it, what changed, and what a change will touch. Local-first. No Alain account or API key, no LLM or embedding service. The explicit --fetch-prs history path uses the network and authenticated GitHub CLI."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    /// Worker threads for parsing, scanning, ranking and history search
    /// (default: available cores).
    #[arg(long, global = true, value_name = "N")]
    threads: Option<usize>,
}

#[derive(Subcommand)]
enum Command {
    /// Create .alain.toml and ignore the index directory.
    Init(InitArgs),
    /// Build the index: files, declarations, references and coverage.
    Index(IndexArgs),
    /// Watch the worktree and incrementally refresh the index.
    Watch(WatchArgs),
    /// Search declaration names and file paths.
    Search(SearchArgs),
    /// Find indexed references to a declaration.
    Refs(RefsArgs),
    /// Build a minimal, ranked, token-budgeted context pack.
    Context(ContextArgs),
    /// Semantic changes for a revision, range, branch, PR or date window.
    Changed(ChangedArgs),
    /// Blast radius: consumers and tests for a declaration.
    Impact(SymbolArgs),
    /// Explain why a declaration is indexed, referenced and recently touched.
    Explain(SymbolArgs),
    /// Explain why a path or declaration exists, with commits, PRs and owners.
    Why(WhyArgs),
    /// When did a condition or field change? Follows semantic condition/field deltas.
    When(WhenArgs),
    /// Resolve CODEOWNERS and historical authors for a path.
    Owners(OwnersArgs),
    /// Show the persisted index summary.
    Status(StatusArgs),
    /// Micro-benchmark index, search, refs and context.
    Bench(BenchArgs),
    /// Index and search the full commit/PR history.
    History(HistoryArgs),
    /// Start a harness integration (stdio MCP).
    Mcp(McpArgs),
}

#[derive(Args, Clone)]
struct RepoArgs {
    /// Repository path (default: current directory).
    #[arg(long, default_value = ".")]
    repo: PathBuf,
}

#[derive(Args, Clone, Default)]
struct RevisionArgs {
    /// Revision, or a range such as main...HEAD / main..HEAD.
    #[arg(long)]
    rev: Option<String>,
    /// Old revision of an explicit range.
    #[arg(long)]
    from: Option<String>,
    /// New revision of an explicit range (WORKTREE and INDEX are valid).
    #[arg(long)]
    to: Option<String>,
    /// Use the merge base of --from and --to.
    #[arg(long)]
    merge_base: bool,
    /// Branch to compare against its base branch.
    #[arg(long)]
    branch: Option<String>,
    /// Local pull-request number (refs/pull/N/head or origin/pr/N).
    #[arg(long)]
    pr: Option<u32>,
    /// Base branch for --branch / --pr, or a merge-base base for the worktree.
    #[arg(long)]
    base: Option<String>,
    /// Start of a date window, passed to git rev-list --since.
    #[arg(long)]
    since: Option<String>,
    /// End of a date window, passed to git rev-list --until.
    #[arg(long)]
    until: Option<String>,
}

impl RevisionArgs {
    fn spec(&self) -> Result<Option<RevisionSpec>> {
        revision_from_parts(
            self.rev.as_deref(),
            self.from.as_deref(),
            self.to.as_deref(),
            self.merge_base,
            self.branch.as_deref(),
            self.pr,
            self.base.as_deref(),
            self.since.as_deref(),
            self.until.as_deref(),
        )
    }
}

/// Output format for every data command. Text is the human default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum OutputFormat {
    /// Human-readable text.
    #[value(alias = "human")]
    Text,
    /// Compact JSON.
    Json,
    /// Token-Oriented Object Notation.
    #[value(alias = "agent")]
    Toon,
}

impl OutputFormat {
    /// Parse the format names accepted by CLI and MCP arguments.
    pub(crate) fn parse(value: &str) -> Result<Self> {
        match value.to_ascii_lowercase().as_str() {
            "text" | "human" => Ok(Self::Text),
            "json" => Ok(Self::Json),
            "toon" | "agent" => Ok(Self::Toon),
            other => bail!("unsupported format `{other}` (expected text, json or toon)"),
        }
    }
}

/// Shared output flags. `--json` remains as a shorthand for `--format json`.
#[derive(Args, Clone, Copy)]
struct OutputArgs {
    /// Output format: text, json or toon.
    #[arg(long, value_enum, value_name = "FORMAT")]
    format: Option<OutputFormat>,
    /// Shorthand for --format json.
    #[arg(long)]
    json: bool,
}

impl OutputArgs {
    fn resolve(self) -> Result<OutputFormat> {
        if self.json && self.format.is_some() {
            bail!("use either --json or --format, not both");
        }
        Ok(if self.json {
            OutputFormat::Json
        } else {
            self.format.unwrap_or(OutputFormat::Text)
        })
    }
}

#[derive(Args)]
struct InitArgs {
    #[command(flatten)]
    repo: RepoArgs,
    /// Replace an existing .alain.toml.
    #[arg(long)]
    force: bool,
}

#[derive(Args)]
struct IndexArgs {
    #[command(flatten)]
    repo: RepoArgs,
    /// Also build the full history index and print one combined project summary.
    /// PRs are inferred from merge/squash commit messages.
    #[arg(long)]
    full: bool,
    /// Fetch authoritative GitHub PR metadata and missing PR heads (network).
    /// Implies --full.
    #[arg(long)]
    fetch_prs: bool,
    /// Print nothing on success (text output only).
    #[arg(long)]
    quiet: bool,
    /// Do not print step, progress or ETA lines to stderr.
    #[arg(long)]
    no_progress: bool,
    #[command(flatten)]
    output: OutputArgs,
}

#[derive(Args)]
struct SearchArgs {
    query: String,
    #[command(flatten)]
    repo: RepoArgs,
    /// Maximum hits; 0 means unlimited.
    #[arg(long, default_value_t = 20)]
    limit: usize,
    #[command(flatten)]
    output: OutputArgs,
}

#[derive(Args)]
struct RefsArgs {
    symbol: String,
    #[command(flatten)]
    repo: RepoArgs,
    /// Maximum sites; 0 means unlimited.
    #[arg(long, default_value_t = 100)]
    limit: usize,
    #[command(flatten)]
    output: OutputArgs,
}

#[derive(Args)]
struct ContextArgs {
    /// Task description, e.g. "fix retry billing".
    task: Option<String>,
    #[command(flatten)]
    repo: RepoArgs,
    #[command(flatten)]
    revision: RevisionArgs,
    /// Unified diff file to use as change evidence; "-" reads stdin.
    #[arg(long)]
    diff: Option<PathBuf>,
    /// Disable the default HEAD..worktree comparison.
    #[arg(long)]
    no_diff: bool,
    /// Estimated token budget (default: .alain.toml).
    #[arg(long)]
    budget: Option<usize>,
    /// Maximum number of items (default: .alain.toml).
    #[arg(long)]
    max_items: Option<usize>,
    /// Maximum lines from one declaration or snippet (default: .alain.toml).
    #[arg(long)]
    max_lines: Option<usize>,
    /// Exclude test declarations.
    #[arg(long)]
    no_tests: bool,
    #[command(flatten)]
    output: OutputArgs,
}

#[derive(Args)]
struct ChangedArgs {
    /// Revision or range, e.g. HEAD, a commit, main...HEAD.
    revspec: Option<String>,
    #[command(flatten)]
    repo: RepoArgs,
    #[command(flatten)]
    revision: RevisionArgs,
    #[command(flatten)]
    output: OutputArgs,
}

#[derive(Args)]
struct SymbolArgs {
    symbol: String,
    #[command(flatten)]
    repo: RepoArgs,
    #[command(flatten)]
    output: OutputArgs,
}

#[derive(Args)]
struct WhyArgs {
    /// File, directory or declaration name.
    target: String,
    #[command(flatten)]
    repo: RepoArgs,
    /// Recent commits per resolved path.
    #[arg(long, default_value_t = 10)]
    limit: usize,
    #[command(flatten)]
    output: OutputArgs,
}

#[derive(Args)]
struct OwnersArgs {
    /// File or directory path.
    path: String,
    #[command(flatten)]
    repo: RepoArgs,
    #[command(flatten)]
    output: OutputArgs,
}

#[derive(Args)]
struct WhenArgs {
    /// Condition expression or declaration/field name.
    query: String,
    #[command(flatten)]
    repo: RepoArgs,
    /// File whose condition/field history is followed. Missing semantic deltas
    /// are computed for commits touching this file.
    #[arg(long)]
    path: Option<String>,
    /// Index every commit in the history index (can be slow on large histories).
    #[arg(long)]
    all: bool,
    /// Maximum events returned; 0 means unlimited.
    #[arg(long, default_value_t = 100)]
    limit: usize,
    /// Do not print progress or ETA lines to stderr.
    #[arg(long)]
    no_progress: bool,
    #[command(flatten)]
    output: OutputArgs,
}

#[derive(Args)]
struct WatchArgs {
    #[command(flatten)]
    repo: RepoArgs,
    /// Quiet period before an incremental refresh.
    #[arg(long, default_value_t = 300)]
    debounce_ms: u64,
}

#[derive(Args)]
struct StatusArgs {
    #[command(flatten)]
    repo: RepoArgs,
    #[command(flatten)]
    output: OutputArgs,
}

#[derive(Args)]
struct BenchArgs {
    #[command(flatten)]
    repo: RepoArgs,
    /// Timed iterations per operation.
    #[arg(long, default_value_t = 30)]
    iterations: usize,
    /// Search/refs query (default: an indexed declaration with references).
    #[arg(long)]
    query: Option<String>,
    /// Context task (default: "update <symbol>").
    #[arg(long)]
    task: Option<String>,
    #[command(flatten)]
    output: OutputArgs,
}

#[derive(Args)]
struct HistoryArgs {
    #[command(subcommand)]
    command: HistoryCommand,
}

#[derive(Subcommand)]
enum HistoryCommand {
    /// Index every commit reachable from all refs, down to the roots, plus local
    /// PR refs. With --fetch-prs, enrich PR metadata through GitHub CLI.
    Index(HistoryIndexArgs),
    /// Show the persisted history index summary.
    Status(HistoryStatusArgs),
    /// Search commit messages, authors, files, refs and pull requests.
    Search(HistorySearchArgs),
}

#[derive(Args)]
struct HistoryIndexArgs {
    #[command(flatten)]
    repo: RepoArgs,
    /// Fetch authoritative PR metadata via gh and missing PR head objects
    /// (network access). Without it, PRs are inferred from merge/squash commits.
    #[arg(long)]
    fetch_prs: bool,
    /// Do not print step, progress or ETA lines to stderr.
    #[arg(long)]
    no_progress: bool,
    #[command(flatten)]
    output: OutputArgs,
}

#[derive(Args)]
struct HistoryStatusArgs {
    #[command(flatten)]
    repo: RepoArgs,
    #[command(flatten)]
    output: OutputArgs,
}

#[derive(Args)]
struct HistorySearchArgs {
    /// Search terms; empty lists the latest commits and PRs.
    query: Option<String>,
    #[command(flatten)]
    repo: RepoArgs,
    /// Maximum commits and maximum pull requests; 0 means unlimited.
    #[arg(long, default_value_t = 20)]
    limit: usize,
    #[command(flatten)]
    output: OutputArgs,
}

#[derive(Args)]
struct McpArgs {
    #[command(subcommand)]
    command: McpCommand,
}

#[derive(Subcommand)]
enum McpCommand {
    /// Serve the MCP protocol over stdio.
    Serve(RepoArgs),
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Some(threads) = cli.threads {
        if threads == 0 {
            eprintln!("error: --threads must be at least 1");
            return ExitCode::FAILURE;
        }
        if let Err(error) = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build_global()
        {
            eprintln!("error: could not configure {threads} worker threads: {error}");
            return ExitCode::FAILURE;
        }
    }
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Init(args) => run_init(args),
        Command::Index(args) => run_index(args),
        Command::Watch(args) => run_watch(args),
        Command::Search(args) => run_search(args),
        Command::Refs(args) => run_refs(args),
        Command::Context(args) => run_context(args),
        Command::Changed(args) => run_changed(args),
        Command::Impact(args) => run_impact(args),
        Command::Explain(args) => run_explain(args),
        Command::Why(args) => run_why(args),
        Command::When(args) => run_when(args),
        Command::Owners(args) => run_owners(args),
        Command::Status(args) => run_status(args),
        Command::Bench(args) => run_bench(args),
        Command::History(args) => run_history(args),
        Command::Mcp(args) => match args.command {
            McpCommand::Serve(args) => mcp::serve(&args.repo),
        },
    }
}

/// Render a structured response as JSON or TOON. Text is rendered by the
/// command's human formatter and is never passed here.
pub(crate) fn render_structured<T: Serialize>(format: OutputFormat, value: &T) -> Result<String> {
    match format {
        OutputFormat::Json => Ok(serde_json::to_string(value)?),
        OutputFormat::Toon => toon_format::encode_default(value)
            .map_err(|error| anyhow!("TOON encoding failed: {error}")),
        OutputFormat::Text => bail!("text output is rendered by the command formatter"),
    }
}

fn emit<T: Serialize>(format: OutputFormat, value: &T, text: &str) -> Result<()> {
    match format {
        OutputFormat::Text => print!("{text}"),
        _ => println!("{}", render_structured(format, value)?),
    }
    Ok(())
}

fn format_number(value: usize) -> String {
    let text = value.to_string();
    let mut out = String::new();
    for (index, ch) in text.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn run_init(args: InitArgs) -> Result<()> {
    let repo = Repo::open(&args.repo.repo)?;
    let outcome = repo.init(args.force)?;
    let config_path = outcome.root.join(alain_engine::CONFIG_FILE);
    println!("alain init · {}", outcome.root.display());
    if outcome.config_written {
        println!("wrote {}", config_path.display());
    } else {
        println!("kept {}", config_path.display());
    }
    if outcome.gitignore_updated {
        println!("added .alain/ to .gitignore");
    } else {
        println!(".gitignore already ignores .alain/");
    }
    println!("next: alain index");
    Ok(())
}

struct PhaseProgress {
    total: usize,
    done: usize,
    started: Instant,
    last_time: Instant,
    last_print: Instant,
    rate: f64,
    cumulative: bool,
}

impl PhaseProgress {
    fn new(total: usize, cumulative: bool) -> Self {
        let now = Instant::now();
        Self {
            total,
            done: 0,
            started: now,
            last_time: now,
            last_print: now,
            rate: 0.0,
            cumulative,
        }
    }
}

#[derive(Default)]
struct ProgressState {
    tree: Option<PhaseProgress>,
    references: Option<PhaseProgress>,
    commits: Option<PhaseProgress>,
    semantic_commits: Option<PhaseProgress>,
}

struct ProgressPrinter {
    total_steps: usize,
    tree_step: Option<usize>,
    history_step: Option<usize>,
    state: Mutex<ProgressState>,
}

impl ProgressPrinter {
    fn new(total_steps: usize, tree_step: Option<usize>, history_step: Option<usize>) -> Self {
        Self {
            total_steps,
            tree_step,
            history_step,
            state: Mutex::new(ProgressState::default()),
        }
    }

    fn step(&self, step: usize) -> String {
        format!("[step {step}/{}]", self.total_steps)
    }

    fn print_phase(
        &self,
        step: Option<usize>,
        label: &str,
        phase: &mut PhaseProgress,
        done: usize,
    ) {
        if done < phase.done {
            return;
        }
        let now = Instant::now();
        if phase.cumulative {
            let elapsed = now.duration_since(phase.started).as_secs_f64();
            if elapsed > 0.0 && done > 0 {
                phase.rate = done as f64 / elapsed;
            }
        } else {
            let delta_time = now.duration_since(phase.last_time).as_secs_f64();
            let delta_done = done.saturating_sub(phase.done) as f64;
            if delta_time > 0.0 && delta_done > 0.0 {
                let instant_rate = delta_done / delta_time;
                phase.rate = if phase.rate > 0.0 {
                    phase.rate * 0.7 + instant_rate * 0.3
                } else {
                    instant_rate
                };
            }
            if phase.rate <= 0.0 && done > 0 {
                let elapsed = now.duration_since(phase.started).as_secs_f64();
                if elapsed > 0.0 {
                    phase.rate = done as f64 / elapsed;
                }
            }
        }
        phase.done = done;
        phase.last_time = now;
        let elapsed = now.duration_since(phase.started).as_secs_f64();
        let remaining = phase.total.saturating_sub(done);
        let eta = if phase.rate > 0.0 {
            remaining as f64 / phase.rate
        } else {
            0.0
        };
        let percent = if phase.total == 0 {
            100
        } else {
            (done as f64 * 100.0 / phase.total as f64).round() as usize
        };
        let is_final = done >= phase.total;
        if !is_final && now.duration_since(phase.last_print).as_millis() < 250 {
            return;
        }
        phase.last_print = now;
        let Some(step) = step else {
            return;
        };
        let enough_data = !phase.cumulative || done * 100 >= phase.total * 5;
        eprintln!(
            "{} {label} {done}/{} · {percent}% · {}/s · elapsed {} · ETA {}",
            self.step(step),
            phase.total,
            format_rate(phase.rate),
            format_duration(elapsed),
            if phase.rate > 0.0 && enough_data {
                format_duration(eta)
            } else {
                "…".to_string()
            }
        );
    }
}

impl ProgressSink for ProgressPrinter {
    fn emit(&self, event: ProgressEvent) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match event {
            ProgressEvent::FilesDiscovered { total } => {
                state.tree = Some(PhaseProgress::new(total, false));
                if let Some(step) = self.tree_step {
                    eprintln!("{} files found: {}", self.step(step), format_number(total));
                }
            }
            ProgressEvent::FilesProcessed { done, total } => {
                let phase = state
                    .tree
                    .get_or_insert_with(|| PhaseProgress::new(total, false));
                self.print_phase(self.tree_step, "files", phase, done);
            }
            ProgressEvent::ReferencesStarted { total } => {
                state.references = Some(PhaseProgress::new(total, false));
                if let Some(step) = self.tree_step {
                    eprintln!(
                        "{} scanning references: {} files",
                        self.step(step),
                        format_number(total)
                    );
                }
            }
            ProgressEvent::ReferencesProcessed { done, total } => {
                let phase = state
                    .references
                    .get_or_insert_with(|| PhaseProgress::new(total, false));
                self.print_phase(self.tree_step, "reference files", phase, done);
            }
            ProgressEvent::HistoryRefs { count } => {
                if let Some(step) = self.history_step {
                    eprintln!(
                        "{} git refs found: {}",
                        self.step(step),
                        format_number(count)
                    );
                }
            }
            ProgressEvent::PullRequestsFinding => {
                if let Some(step) = self.history_step {
                    eprintln!("{} grabbing GitHub pull requests…", self.step(step));
                }
            }
            ProgressEvent::PullRequestsFound { count } => {
                if let Some(step) = self.history_step {
                    eprintln!(
                        "{} pull requests found: {}",
                        self.step(step),
                        format_number(count)
                    );
                }
            }
            ProgressEvent::CommitsCounting => {
                if let Some(step) = self.history_step {
                    eprintln!("{} counting commits…", self.step(step));
                }
            }
            ProgressEvent::CommitsFound { count } => {
                state.commits = Some(PhaseProgress::new(count, true));
                if let Some(step) = self.history_step {
                    eprintln!(
                        "{} commits found: {}",
                        self.step(step),
                        format_number(count)
                    );
                }
            }
            ProgressEvent::CommitsProcessed { done, total } => {
                let phase = state
                    .commits
                    .get_or_insert_with(|| PhaseProgress::new(total, true));
                self.print_phase(self.history_step, "commits", phase, done);
            }
            ProgressEvent::SemanticCommitsFound { count } => {
                state.semantic_commits = Some(PhaseProgress::new(count, true));
                if let Some(step) = self.history_step {
                    eprintln!(
                        "{} semantic commits to index: {}",
                        self.step(step),
                        format_number(count)
                    );
                }
            }
            ProgressEvent::SemanticCommitsProcessed { done, total } => {
                let phase = state
                    .semantic_commits
                    .get_or_insert_with(|| PhaseProgress::new(total, true));
                self.print_phase(self.history_step, "semantic commits", phase, done);
            }
        }
    }
}

fn format_duration(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return "0s".to_string();
    }
    if seconds < 0.1 {
        return "<0.1s".to_string();
    }
    if seconds < 10.0 {
        return format!("{seconds:.1}s");
    }
    let seconds = seconds.round() as u64;
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3_600 {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    } else if seconds < 86_400 {
        format!("{}h {:02}m", seconds / 3_600, (seconds % 3_600) / 60)
    } else {
        format!("{}d {:02}h", seconds / 86_400, (seconds % 86_400) / 3_600)
    }
}

fn print_step(step: usize, total: usize, label: &str) {
    eprintln!("step {step}/{total} · {label}");
}

fn print_analysis(repo: &Repo) {
    eprintln!("  repo {}", repo.root().display());
    eprintln!("  workers {}", rayon::current_num_threads());
}

fn run_index(args: IndexArgs) -> Result<()> {
    let format = args.output.resolve()?;
    let repo = Repo::open(&args.repo.repo)?;
    let show_progress = !args.no_progress && !args.quiet;

    if args.full || args.fetch_prs {
        if show_progress {
            print_step(1, 4, "analyzing repository");
            print_analysis(&repo);
            print_step(2, 4, "indexing working tree (parallel)");
            print_step(3, 4, "indexing history (parallel)");
        }
        let printer = ProgressPrinter::new(4, Some(2), Some(3));
        let summary = repo.index_project_with_progress(
            args.fetch_prs,
            if show_progress { Some(&printer) } else { None },
        )?;
        if show_progress {
            print_step(4, 4, "writing summary");
        }
        if args.quiet && format == OutputFormat::Text {
            return Ok(());
        }
        return emit(format, &summary, &render_project_summary(&summary));
    }

    if show_progress {
        print_step(1, 3, "analyzing repository");
        print_analysis(&repo);
        print_step(2, 3, "indexing working tree");
    }
    let printer = ProgressPrinter::new(3, Some(2), None);
    let index = repo.index_with_progress(if show_progress { Some(&printer) } else { None })?;
    if show_progress {
        print_step(3, 3, "writing summary");
    }
    let summary = index.summary();
    if format != OutputFormat::Text {
        return emit(format, &summary, "");
    }
    if args.quiet {
        return Ok(());
    }
    let mut text = render_index_summary(&summary);
    let by_kind = skip_kinds(&index);
    if !by_kind.is_empty() {
        let parts = by_kind
            .iter()
            .map(|(kind, count)| format!("{kind} {}", format_number(*count)))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            text,
            "skipped {} files ({})",
            format_number(index.skipped.len()),
            parts
        );
    }
    let _ = writeln!(
        text,
        "index: {}",
        repo.root().join(alain_engine::INDEX_FILE).display()
    );
    print!("{text}");
    Ok(())
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let value = bytes as f64;
    if value >= GB {
        format!("{:.1} GB", value / GB)
    } else if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.1} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_rate(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    format_number(value.round().max(0.0) as usize)
}

fn pull_request_source_text(summary: &HistorySummary) -> String {
    let mut parts = Vec::new();
    if summary.github_pull_requests > 0 {
        parts.push(format!(
            "{} GitHub",
            format_number(summary.github_pull_requests)
        ));
    }
    if summary.inferred_pull_requests > 0 {
        parts.push(format!(
            "{} inferred",
            format_number(summary.inferred_pull_requests)
        ));
    }
    if summary.local_ref_pull_requests > 0 {
        parts.push(format!(
            "{} local ref",
            format_number(summary.local_ref_pull_requests)
        ));
    }
    if parts.is_empty() {
        "0".to_string()
    } else {
        parts.join(" · ")
    }
}

fn render_project_summary(summary: &ProjectIndexSummary) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "indexed project {}", summary.root);
    let _ = writeln!(out, "head    {}", summary.head);
    let _ = writeln!(
        out,
        "tree    {} files · {} parsed · {} degraded · {} unsupported · {} symbols · {} refs",
        format_number(summary.current.files_indexed),
        format_number(summary.current.files_parsed),
        format_number(summary.current.files_degraded),
        format_number(summary.current.files_unsupported),
        format_number(summary.current.symbols),
        format_number(summary.current.refs)
    );
    let _ = writeln!(
        out,
        "        {} lines indexed · {} skipped files",
        format_number(summary.lines_indexed as usize),
        format_number(summary.current.files_skipped_total)
    );
    let _ = writeln!(
        out,
        "history {} commits · {} pull requests · {} refs · {} changed files",
        format_number(summary.history.commits),
        format_number(summary.history.pull_requests),
        format_number(summary.history.refs),
        format_number(summary.history.unique_files)
    );
    let _ = writeln!(
        out,
        "        {} roots · {} merges · {} branches · {} remotes · {} tags · {} PR refs",
        summary.history.roots,
        summary.history.merges,
        summary.history.branches,
        summary.history.remotes,
        summary.history.tags,
        summary.history.pull_refs
    );
    let _ = writeln!(
        out,
        "prs     {}",
        pull_request_source_text(&summary.history)
    );
    if let (Some(first), Some(last)) = (
        &summary.history.earliest_commit,
        &summary.history.latest_commit,
    ) {
        let _ = writeln!(out, "        span {first} → {last}");
    }
    let _ = writeln!(
        out,
        "time    tree {} ms · history {} ms · total {} ms · {} threads",
        summary.current_index_ms, summary.history_index_ms, summary.elapsed_ms, summary.threads
    );
    let _ = writeln!(
        out,
        "perf    {} files/s · {} symbols/s · {} refs/s · {} commits/s",
        format_rate(summary.files_per_second),
        format_rate(summary.symbols_per_second),
        format_rate(summary.refs_per_second),
        format_rate(summary.commits_per_second)
    );
    let _ = writeln!(
        out,
        "disk    {} tree index · {} history index",
        format_bytes(summary.index_bytes),
        format_bytes(summary.history_bytes)
    );
    for warning in &summary.warnings {
        let _ = writeln!(out, "warning {warning}");
    }
    out
}

/// Human-readable index summary, shared by the CLI and MCP `status`/`refresh`.
pub(crate) fn render_index_summary(summary: &IndexSummary) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "indexed {} files · {} parsed · {} degraded · {} symbols · {} refs in {} ms",
        format_number(summary.files_indexed),
        format_number(summary.files_parsed),
        format_number(summary.files_degraded),
        format_number(summary.symbols),
        format_number(summary.refs),
        summary.build_ms
    );
    let _ = writeln!(
        out,
        "coverage: {} unsupported · {} skipped total · head {}",
        format_number(summary.files_unsupported),
        format_number(summary.files_skipped_total),
        if summary.head.is_empty() {
            "(no commits)"
        } else {
            &summary.head[..summary.head.len().min(10)]
        }
    );
    out
}

fn ensure_index(repo: &Repo) -> Result<Index> {
    repo.ensure_index()
}

fn run_search(args: SearchArgs) -> Result<()> {
    let format = args.output.resolve()?;
    let repo = Repo::open(&args.repo.repo)?;
    let index = ensure_index(&repo)?;
    let response = repo.search(&index, &args.query, args.limit)?;
    emit(format, &response, &render_search(&response))
}

/// Human-readable search result, shared by the CLI and MCP.
pub(crate) fn render_search(response: &SearchResponse) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "search \"{}\" · {} · {} hit(s){}",
        response.query,
        response.mode,
        response.total,
        if response.hits_truncated {
            " (truncated)"
        } else {
            ""
        }
    );
    for hit in &response.hits {
        match &hit.symbol {
            Some(symbol) => {
                let _ = writeln!(
                    out,
                    "{:>5}  {:<8} {}:{}  {}  {}",
                    hit.score, symbol.kind, hit.path, hit.line, symbol.name, symbol.signature
                );
            }
            None => {
                let _ = writeln!(out, "{:>5}  file     {}", hit.score, hit.path);
            }
        }
    }
    if response.hits.is_empty() {
        let _ = writeln!(out, "no indexed declaration or path matched.");
    }
    out
}

fn run_refs(args: RefsArgs) -> Result<()> {
    let format = args.output.resolve()?;
    let repo = Repo::open(&args.repo.repo)?;
    let index = ensure_index(&repo)?;
    let response = repo.refs(&index, &args.symbol, args.limit)?;
    emit(format, &response, &render_refs(&response))
}

/// Human-readable reference result, shared by the CLI and MCP.
fn evidence_text(evidence: &alain_core::EvidenceSummary) -> String {
    format!(
        "confirmed {} · lexical {} · inferred {} · unknown {}",
        evidence.confirmed, evidence.lexical, evidence.inferred, evidence.unknown
    )
}

pub(crate) fn render_refs(response: &RefsResponse) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "refs {} · {} definition(s) · {} reference(s) ({} code, {} comment, {} string, {} doc){}",
        response.symbol,
        response.definitions.len(),
        response.counts.total,
        response.counts.code,
        response.counts.comment,
        response.counts.string,
        response.counts.doc,
        if response.sites_truncated {
            " · list truncated"
        } else {
            ""
        }
    );
    let _ = writeln!(out, "evidence {}", evidence_text(&response.evidence));
    for definition in &response.definitions {
        let _ = writeln!(
            out,
            "def  {}  {}  {}:{}-{}",
            definition.kind,
            definition.qualified_name,
            definition.path,
            definition.start_line,
            definition.end_line
        );
    }
    for site in &response.sites {
        let _ = writeln!(
            out,
            "{:<9} [{}] {}:{}:{}  {}",
            if site.is_definition {
                "def"
            } else {
                site.kind.as_str()
            },
            site.evidence.as_str(),
            site.path,
            site.line,
            site.column,
            site.text.trim()
        );
    }
    if response.definitions.is_empty() {
        let _ = writeln!(
            out,
            "no indexed declaration named {}; use `alain search {}` or check coverage.",
            response.symbol, response.symbol
        );
    }
    out
}

fn read_diff(path: &Path) -> Result<String> {
    let diff = if path == Path::new("-") {
        let mut diff = String::new();
        std::io::stdin()
            .read_to_string(&mut diff)
            .context("failed to read diff from stdin")?;
        diff
    } else {
        fs::read_to_string(path)
            .with_context(|| format!("failed to read diff {}", path.display()))?
    };
    if diff.len() > MAX_INLINE_DIFF_BYTES {
        bail!(
            "diff is {} bytes; the inline limit is {} bytes. Use --rev for larger changes.",
            diff.len(),
            MAX_INLINE_DIFF_BYTES
        );
    }
    Ok(diff)
}

fn run_context(args: ContextArgs) -> Result<()> {
    let format = args.output.resolve()?;
    let repo = Repo::open(&args.repo.repo)?;
    let explicit = args.revision.spec()?;
    if args.no_diff && (explicit.is_some() || args.diff.is_some()) {
        bail!("--no-diff cannot be combined with a revision or --diff");
    }
    let diff = match &args.diff {
        Some(path) => Some(read_diff(path)?),
        None => None,
    };
    let revision = match explicit {
        Some(spec) => Some(spec),
        None if args.no_diff || diff.is_some() => None,
        None => repo.default_revision(),
    };
    let config = &repo.config().context;
    let request = ContextRequest {
        task: args.task.unwrap_or_default(),
        budget: args.budget.unwrap_or(config.budget),
        max_items: args.max_items.unwrap_or(config.max_items),
        include_tests: !args.no_tests && config.include_tests,
        max_snippet_lines: args.max_lines.unwrap_or(config.max_snippet_lines),
        revision,
        diff,
    };
    let index = ensure_index(&repo)?;
    let response = repo.context(&index, &request)?;
    emit(format, &response, &render_context(&response))
}

/// Human-readable context pack, shared by the CLI and MCP.
pub(crate) fn render_context(response: &ContextResponse) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{}", response.summary);
    if !response.task.is_empty() {
        let _ = writeln!(out, "task: {}", response.task);
    }
    if let Some(revision) = &response.changed.revision {
        let _ = writeln!(
            out,
            "revision: {} · source {} · changed {} files / {} symbols",
            revision.label,
            response.changed.source,
            response.changed.file_count,
            response.changed.symbol_count
        );
    }
    let _ = writeln!(
        out,
        "coverage: {} parsed · {} degraded · {} unsupported · {} skipped · {} changed files unparsed",
        response.coverage.files_parsed,
        response.coverage.files_degraded,
        response.coverage.files_unsupported,
        response.coverage.files_skipped,
        response.coverage.changed_files_unparsed
    );
    let _ = writeln!(out, "evidence {}", evidence_text(&response.evidence));
    for item in &response.items {
        let _ = writeln!(out);
        let label = item
            .symbol
            .as_ref()
            .map(|symbol| format!("{} ({})", symbol.qualified_name, symbol.kind))
            .unwrap_or_else(|| "file snippet".to_string());
        let flags = [
            item.is_changed.then_some("changed"),
            item.is_test.then_some("test"),
            item.truncated.then_some("truncated"),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ");
        let _ = writeln!(
            out,
            "{}:{}-{}  {}{}  [{}]",
            item.path,
            item.start_line,
            item.end_line,
            label,
            if flags.is_empty() {
                String::new()
            } else {
                format!("  [{flags}]")
            },
            item.tokens
        );
        let reasons = item
            .reasons
            .iter()
            .zip(item.reason_evidence.iter())
            .map(|(reason, evidence)| format!("{reason} [{}]", evidence.as_str()))
            .collect::<Vec<_>>()
            .join(" · ");
        let _ = writeln!(out, "  why: {reasons}");
        if let Some(symbol) = &item.symbol {
            let _ = writeln!(out, "  signature: {}", symbol.signature);
        }
        for line in item.text.lines() {
            let _ = writeln!(out, "  {line}");
        }
    }
    if !response.omitted.is_empty() {
        let _ = writeln!(
            out,
            "\nomitted {} candidate(s) (budget or item cap). Use --budget/--max-items or --json for detail.",
            response.omitted.len()
        );
    }
    if response.items.is_empty() {
        let _ = writeln!(out, "\nno context item matched.");
    }
    if !response.coverage.unparsed_changed_files.is_empty() {
        let _ = writeln!(
            out,
            "unparsed changed files: {}",
            response.coverage.unparsed_changed_files.join(", ")
        );
    }
    out
}

fn run_changed(args: ChangedArgs) -> Result<()> {
    let format = args.output.resolve()?;
    let repo = Repo::open(&args.repo.repo)?;
    if args.revspec.is_some() && (args.revision.rev.is_some()) {
        bail!("use either the positional revision or --rev, not both");
    }
    let mut revision_args = args.revision;
    if let Some(spec) = args.revspec {
        revision_args.rev = Some(spec);
    }
    let explicit = revision_args.spec()?;
    let Some(spec) = explicit.or_else(|| repo.default_revision()) else {
        bail!("no commits yet; nothing to compare");
    };
    let summary = repo.changed(&spec)?;
    emit(format, &summary, &render_changed(&summary))
}

fn render_line_range(range: ChangedLineRange) -> String {
    if range.start_line == range.end_line {
        range.start_line.to_string()
    } else {
        format!("{}-{}", range.start_line, range.end_line)
    }
}

/// Human-readable change summary, shared by the CLI and MCP.
pub(crate) fn render_changed(summary: &ChangedSummary) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "changed · {} files · {} semantic symbols · source {}",
        summary.file_count, summary.symbol_count, summary.source
    );
    if let Some(revision) = &summary.revision {
        let _ = writeln!(out, "revision: {} ({})", revision.label, revision.kind);
    }
    if !summary.by_type.is_empty() {
        let parts = summary
            .by_type
            .iter()
            .map(|(kind, count)| format!("{kind} {count}"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "by type: {parts}");
    }
    for file in &summary.files {
        let _ = writeln!(out, "file  {}  {}", file.change, file.path);
    }
    for symbol in &summary.symbols {
        let path = symbol
            .path
            .as_deref()
            .map(|path| format!("  {path}"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "sym   {}  {}  {}{}  match confidence {:.2}",
            symbol.change, symbol.kind, symbol.name, path, symbol.confidence
        );
        if !symbol.aspects.is_empty() {
            let _ = writeln!(out, "      aspects: {}", symbol.aspects.join(", "));
        }
        if symbol.signature_before.is_some() || symbol.signature_after.is_some() {
            let before = symbol.signature_before.as_deref().unwrap_or("(none)");
            let after = symbol.signature_after.as_deref().unwrap_or("(none)");
            let _ = writeln!(out, "      signature: {before} -> {after}");
        }
        if !symbol.match_evidence.is_empty() {
            let _ = writeln!(
                out,
                "      match evidence: {}",
                symbol.match_evidence.join(", ")
            );
        }
        if let Some(breaking) = symbol.breaking {
            let _ = writeln!(out, "      breaking: {breaking}");
        }
        if let Some(renamed_from) = &symbol.renamed_from {
            let _ = writeln!(out, "      renamed from: {renamed_from}");
        }
        if symbol.ambiguous == Some(true) {
            let _ = writeln!(out, "      ambiguous match");
        }
        for hunk in &symbol.hunks {
            let old = hunk
                .old
                .map(render_line_range)
                .unwrap_or_else(|| "(none)".to_string());
            let new = hunk
                .new
                .map(render_line_range)
                .unwrap_or_else(|| "(none)".to_string());
            let _ = writeln!(out, "      hunk old {old} new {new}");
            for line in &hunk.removed {
                let _ = writeln!(out, "        -{line}");
            }
            for line in &hunk.added {
                let _ = writeln!(out, "        +{line}");
            }
            if hunk.truncated {
                let _ = writeln!(out, "        (hunk snippet truncated)");
            }
        }
        if symbol.hunks_truncated {
            let _ = writeln!(out, "      more hunks omitted");
        }
    }
    for condition in &summary.conditions {
        let _ = writeln!(
            out,
            "cond  {}  {}  {}  (match confidence {:.2}, {})",
            condition.change,
            condition.condition_kind,
            condition.expression,
            condition.confidence,
            condition.evidence.as_str()
        );
        if let Some(old) = &condition.old {
            let branch = if old.branch_path.is_empty() {
                String::new()
            } else {
                format!("  branch {}", old.branch_path.join("/"))
            };
            let label = old
                .label
                .as_deref()
                .map(|label| format!("  label {label}"))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "      old {}:{}  {}{}{}",
                old.file, old.range.start_line, old.expression, branch, label
            );
        }
        if let Some(new) = &condition.new {
            let branch = if new.branch_path.is_empty() {
                String::new()
            } else {
                format!("  branch {}", new.branch_path.join("/"))
            };
            let label = new
                .label
                .as_deref()
                .map(|label| format!("  label {label}"))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "      new {}:{}  {}{}{}",
                new.file, new.range.start_line, new.expression, branch, label
            );
        }
        if !condition.match_evidence.is_empty() {
            let _ = writeln!(
                out,
                "      match evidence: {}",
                condition.match_evidence.join(", ")
            );
        }
        if condition.ambiguous {
            let reason = condition.ambiguous_reason.as_deref().unwrap_or("ambiguous");
            let _ = writeln!(out, "      ambiguous: {reason}");
        }
    }
    if let Some(coverage) = &summary.condition_coverage {
        if coverage.files_unsupported > 0 {
            let _ = writeln!(
                out,
                "condition coverage: {} changed parsed file(s) in languages without a condition extractor",
                coverage.files_unsupported
            );
        }
    }
    if summary.lists_truncated {
        let _ = writeln!(out, "lists truncated; counts are exact.");
    }
    out
}

fn run_impact(args: SymbolArgs) -> Result<()> {
    let format = args.output.resolve()?;
    let repo = Repo::open(&args.repo.repo)?;
    let index = ensure_index(&repo)?;
    let response = repo.impact(&index, &args.symbol)?;
    emit(format, &response, &render_impact(&response))
}

/// Human-readable impact result, shared by the CLI and MCP.
pub(crate) fn render_impact(response: &ImpactResponse) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "impact {} · {} definition(s) · {} code sites · {} consumers · {} test files{}",
        response.symbol,
        response.definitions.len(),
        response.counts.code,
        response.consumers.len(),
        response.tests.len(),
        if response.no_references {
            " · no code references found"
        } else {
            ""
        }
    );
    let _ = writeln!(out, "evidence {}", evidence_text(&response.evidence));
    for consumer in &response.consumers {
        let _ = writeln!(
            out,
            "consumer  {:>4} refs  {:<8} [{}] {}",
            consumer.refs,
            consumer.role.as_str(),
            consumer.evidence.as_str(),
            consumer.path
        );
    }
    for test in &response.tests {
        let _ = writeln!(
            out,
            "test      {:>4} refs  {:<8} [{}] {}",
            test.refs,
            test.role.as_str(),
            test.evidence.as_str(),
            test.path
        );
    }
    if response.definitions.is_empty() {
        let _ = writeln!(out, "no indexed declaration matched this symbol.");
    }
    out
}

fn run_explain(args: SymbolArgs) -> Result<()> {
    let format = args.output.resolve()?;
    let repo = Repo::open(&args.repo.repo)?;
    let index = ensure_index(&repo)?;
    let response = repo.explain(&index, &args.symbol)?;
    emit(format, &response, &render_explain(&response))
}

/// Human-readable explanation, shared by the CLI and MCP.
pub(crate) fn render_explain(response: &ExplainResponse) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "explain {}", response.symbol);
    let _ = writeln!(out, "{}", response.summary);
    let _ = writeln!(out, "evidence {}", evidence_text(&response.evidence));
    for definition in &response.definitions {
        let _ = writeln!(
            out,
            "def  {}  {}  {}:{}-{}",
            definition.kind,
            definition.qualified_name,
            definition.path,
            definition.start_line,
            definition.end_line
        );
    }
    for consumer in &response.consumers {
        let _ = writeln!(out, "consumer  {}  {} refs", consumer.path, consumer.refs);
    }
    for test in &response.tests {
        let _ = writeln!(out, "test      {}  {} refs", test.path, test.refs);
    }
    for commit in &response.history {
        let _ = writeln!(
            out,
            "history   {}  {}  {}",
            commit.short, commit.date, commit.subject
        );
    }
    out
}

fn run_why(args: WhyArgs) -> Result<()> {
    let format = args.output.resolve()?;
    let repo = Repo::open(&args.repo.repo)?;
    let index = ensure_index(&repo)?;
    let response = repo.why(&index, &args.target, args.limit)?;
    emit(format, &response, &render_why(&response))
}

fn run_when(args: WhenArgs) -> Result<()> {
    let format = args.output.resolve()?;
    let repo = Repo::open(&args.repo.repo)?;
    let show_progress = !args.no_progress;
    let printer = ProgressPrinter::new(1, None, Some(1));
    let response = repo.when_with_progress(
        &args.query,
        args.path.as_deref(),
        args.limit,
        args.all,
        if show_progress { Some(&printer) } else { None },
    )?;
    emit(format, &response, &render_when(&response))
}

fn run_owners(args: OwnersArgs) -> Result<()> {
    let format = args.output.resolve()?;
    let repo = Repo::open(&args.repo.repo)?;
    let response = repo.owners(&args.path)?;
    emit(format, &response, &render_owners(&response))
}

/// Human-readable ownership evidence, shared by the CLI and MCP.
pub(crate) fn render_owners(response: &OwnersResponse) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "owners {}", response.path);
    let _ = writeln!(out, "{}", response.summary);
    let _ = writeln!(out, "evidence {}", evidence_text(&response.evidence));
    if let Some(file) = &response.codeowners_file {
        let _ = writeln!(out, "codeowners {file}");
    }
    for matched in &response.codeowners_matches {
        let _ = writeln!(
            out,
            "rule   line {} {} -> {} {}",
            matched.line,
            matched.pattern,
            matched.owners.join(", "),
            if matched.selected { "[selected]" } else { "" }
        );
    }
    for author in &response.authors {
        let _ = writeln!(
            out,
            "author {} <{}>  {} commit(s), last {}",
            author.name, author.email, author.commits, author.last_date
        );
    }
    for note in &response.coverage.notes {
        let _ = writeln!(out, "note   {note}");
    }
    out
}

/// Human-readable memory evidence, shared by the CLI and MCP.
pub(crate) fn render_when(response: &WhenResponse) -> String {
    let mut out = String::new();
    let path = response
        .path
        .as_deref()
        .map(|path| format!(" · {path}"))
        .unwrap_or_default();
    let _ = writeln!(
        out,
        "when \"{}\" · {}{} · match {} · {} introduction(s) · {} event(s)",
        response.query,
        response.kind,
        path,
        response.match_mode,
        response.introductions.len(),
        response.events.len()
    );
    if response.paths.len() > 1 {
        let _ = writeln!(out, "paths  {}", response.paths.join(", "));
    }
    let _ = writeln!(out, "evidence {}", evidence_text(&response.evidence));
    if response.events.is_empty() {
        let _ = writeln!(out, "no matching condition or symbol history.");
    }
    for event in &response.events {
        let _ = writeln!(
            out,
            "commit {}  {}  {}  {}",
            event.commit.short, event.commit.date, event.commit.author_name, event.commit.subject
        );
        let what = if event.entity == "condition" {
            let kind = event.condition_kind.as_deref().unwrap_or("condition");
            match event.change.as_str() {
                "add" => format!(
                    "condition {kind} `{}`",
                    event.new_expression.as_deref().unwrap_or("")
                ),
                "remove" => format!(
                    "condition {kind} `{}`",
                    event.old_expression.as_deref().unwrap_or("")
                ),
                "move" => format!(
                    "condition {kind} `{}` moved",
                    event.expression.as_deref().unwrap_or("")
                ),
                _ => format!(
                    "condition {kind} `{}` -> `{}`",
                    event.old_expression.as_deref().unwrap_or(""),
                    event.new_expression.as_deref().unwrap_or("")
                ),
            }
        } else {
            let kind = event.symbol_kind.as_deref().unwrap_or("symbol");
            let name = event
                .qualified_name
                .as_deref()
                .or(event.name.as_deref())
                .unwrap_or("");
            format!("{kind} {name}")
        };
        let _ = writeln!(
            out,
            "       {}  {}  [{}]{}",
            event.event,
            what,
            event.evidence.as_str(),
            if event.introduced {
                "  introduction"
            } else {
                ""
            }
        );
        if event.old_path.is_some() || event.new_path.is_some() {
            let old = event
                .old_path
                .as_deref()
                .map(|path| {
                    format!(
                        "{path}:{}",
                        event.old_range.map(|range| range.start_line).unwrap_or(0)
                    )
                })
                .unwrap_or_default();
            let new = event
                .new_path
                .as_deref()
                .map(|path| {
                    format!(
                        "{path}:{}",
                        event.new_range.map(|range| range.start_line).unwrap_or(0)
                    )
                })
                .unwrap_or_default();
            let _ = writeln!(out, "       path {old} -> {new}");
        }
        if !event.new_branch_path.is_empty() {
            let _ = writeln!(out, "       branch {}", event.new_branch_path.join("/"));
        }
        if event.old_enclosing.is_some() || event.new_enclosing.is_some() {
            let old = event.old_enclosing.as_deref().unwrap_or("");
            let new = event.new_enclosing.as_deref().unwrap_or("");
            let _ = writeln!(out, "       enclosing {old} -> {new}");
        }
        for hunk in &event.hunks {
            let old = hunk
                .old
                .map(|range| format!("{}-{}", range.start_line, range.end_line))
                .unwrap_or_default();
            let new = hunk
                .new
                .map(|range| format!("{}-{}", range.start_line, range.end_line))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "       hunk old {old} new {new} ({})",
                event.hunk_source
            );
            for line in &hunk.removed {
                let _ = writeln!(out, "         -{line}");
            }
            for line in &hunk.added {
                let _ = writeln!(out, "         +{line}");
            }
            if hunk.truncated {
                let _ = writeln!(out, "         [hunk truncated]");
            }
        }
        if event.ambiguous {
            let _ = writeln!(
                out,
                "       ambiguous: {}",
                event.ambiguous_reason.as_deref().unwrap_or("ambiguous")
            );
        }
        if let Some(pr) = &event.pull_request {
            let _ = writeln!(
                out,
                "       PR #{}  {}  {}",
                pr.number,
                pr.title.as_deref().unwrap_or("(title unknown)"),
                pr.url.as_deref().unwrap_or("")
            );
            if let Some(body) = &pr.body {
                for line in body.lines() {
                    let _ = writeln!(out, "       {line}");
                }
                if pr.body_truncated {
                    let _ = writeln!(out, "       [description truncated]");
                }
            }
            for comment in &pr.discussions {
                let location = match (&comment.path, comment.line) {
                    (Some(path), Some(line)) => format!(" {path}:{line}"),
                    (Some(path), None) => format!(" {path}"),
                    _ => String::new(),
                };
                let _ = writeln!(
                    out,
                    "       {} {}{} [{}]",
                    comment.kind,
                    comment.author.as_deref().unwrap_or("unknown"),
                    location,
                    comment.evidence.as_str()
                );
                for line in comment.body.lines() {
                    let _ = writeln!(out, "         {line}");
                }
                if comment.body_truncated {
                    let _ = writeln!(out, "         [comment truncated]");
                }
            }
            if pr.discussions_truncated {
                let _ = writeln!(out, "       [discussions truncated]");
            }
        }
    }
    for owner in &response.owners {
        let _ = writeln!(out, "owner  {}", owner.summary);
    }
    for note in &response.coverage.notes {
        let _ = writeln!(out, "note   {note}");
    }
    out
}

pub(crate) fn render_why(response: &WhyResponse) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "why {}", response.target);
    let _ = writeln!(out, "{}", response.summary);
    let _ = writeln!(out, "evidence {}", evidence_text(&response.evidence));
    let _ = writeln!(out, "kind   {}", response.kind);
    for definition in &response.definitions {
        let _ = writeln!(
            out,
            "def   {}  {}  {}:{}-{}",
            definition.kind,
            definition.qualified_name,
            definition.path,
            definition.start_line,
            definition.end_line
        );
    }
    for commit in &response.commits {
        let _ = writeln!(
            out,
            "commit {}  {}  {}  {}",
            commit.short, commit.date, commit.author_name, commit.subject
        );
        if let Some(pr) = &commit.pull_request {
            let _ = writeln!(
                out,
                "       PR #{}  {}  {}",
                pr.number,
                pr.title.as_deref().unwrap_or("(title unknown)"),
                pr.url.as_deref().unwrap_or("")
            );
            if let Some(body) = &pr.body {
                for line in body.lines() {
                    let _ = writeln!(out, "       {line}");
                }
                if pr.body_truncated {
                    let _ = writeln!(out, "       [description truncated]");
                }
            }
            for comment in &pr.discussions {
                let location = match (&comment.path, comment.line) {
                    (Some(path), Some(line)) => format!(" {path}:{line}"),
                    (Some(path), None) => format!(" {path}"),
                    _ => String::new(),
                };
                let _ = writeln!(
                    out,
                    "       {} {}{} [{}]",
                    comment.kind,
                    comment.author.as_deref().unwrap_or("unknown"),
                    location,
                    comment.evidence.as_str()
                );
                for line in comment.body.lines() {
                    let _ = writeln!(out, "         {line}");
                }
                if comment.body_truncated {
                    let _ = writeln!(out, "         [comment truncated]");
                }
            }
            if pr.discussions_truncated {
                let _ = writeln!(out, "       [discussions truncated]");
            }
        }
    }
    for owner in &response.owners {
        let _ = writeln!(out, "owner  {}", owner.summary);
        for author in &owner.authors {
            let _ = writeln!(
                out,
                "       author {} <{}>  {} commit(s), last {}",
                author.name, author.email, author.commits, author.last_date
            );
        }
    }
    for note in &response.coverage.notes {
        let _ = writeln!(out, "note   {note}");
    }
    out
}

fn watch_dirty(
    event: &notify::Event,
    root: &Path,
    dirty: &mut BTreeSet<String>,
    force_full: &mut bool,
) {
    if matches!(event.kind, notify::EventKind::Access(_)) {
        return;
    }
    if event.paths.is_empty() {
        *force_full = true;
        return;
    }
    for path in &event.paths {
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        if relative.is_empty() {
            *force_full = true;
            continue;
        }
        if relative.starts_with(".alain/")
            || relative == ".alain"
            || relative.starts_with(".git/")
            || relative == ".git"
            || relative.starts_with("target/")
            || relative == "target"
            || relative == ".DS_Store"
        {
            continue;
        }
        if relative == ".alain.toml" {
            *force_full = true;
        }
        dirty.insert(relative);
    }
}

fn run_watch(args: WatchArgs) -> Result<()> {
    let repo = Repo::open(&args.repo.repo)?;
    let root = repo
        .root()
        .canonicalize()
        .unwrap_or_else(|_| repo.root().to_path_buf());
    let (sender, receiver) = std::sync::mpsc::channel::<notify::Event>();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event {
            let _ = sender.send(event);
        }
    })
    .context("failed to create filesystem watcher")?;
    watcher
        .watch(&root, notify::RecursiveMode::Recursive)
        .with_context(|| format!("failed to watch {}", root.display()))?;

    let mut index = repo.ensure_index()?;
    eprintln!(
        "alain watch · {} · {} files, {} symbols; Ctrl-C to stop",
        root.display(),
        format_number(index.files.len()),
        format_number(index.symbols.len())
    );

    let debounce = Duration::from_millis(args.debounce_ms.max(1));
    loop {
        let first = receiver.recv().context("watch channel closed")?;
        let mut dirty = BTreeSet::new();
        let mut force_full = false;
        watch_dirty(&first, &root, &mut dirty, &mut force_full);
        let mut deadline = Instant::now() + debounce;
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            match receiver.recv_timeout(deadline - now) {
                Ok(event) => {
                    watch_dirty(&event, &root, &mut dirty, &mut force_full);
                    deadline = Instant::now() + debounce;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
        if dirty.is_empty() && !force_full {
            continue;
        }
        let started = Instant::now();
        let next = if force_full {
            repo.index_with_progress(None)?
        } else {
            repo.update_index_with_changes(&index, &dirty, None)?
        };
        let summary = next.summary();
        eprintln!(
            "alain watch: {} changed path(s) · {} files · {} symbols · {} refs · {} ms",
            format_number(dirty.len()),
            format_number(summary.files_indexed),
            format_number(summary.symbols),
            format_number(summary.refs),
            started.elapsed().as_millis()
        );
        index = next;
    }
}

fn run_status(args: StatusArgs) -> Result<()> {
    let format = args.output.resolve()?;
    let repo = Repo::open(&args.repo.repo)?;
    let index = ensure_index(&repo)?;
    let summary = index.summary();
    let text = format!("repo: {}\n{}", summary.root, render_index_summary(&summary));
    emit(format, &summary, &text)
}

#[derive(Clone, Copy, Serialize)]
struct BenchStats {
    min_ms: f64,
    p50_ms: f64,
    p95_ms: f64,
    max_ms: f64,
    mean_ms: f64,
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f64 * fraction).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

fn measure<T, F>(iterations: usize, mut operation: F) -> Result<BenchStats>
where
    F: FnMut() -> Result<T>,
{
    for _ in 0..2.min(iterations.max(1)) {
        operation()?;
    }
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let started = Instant::now();
        operation()?;
        samples.push(started.elapsed().as_secs_f64() * 1_000.0);
    }
    samples.sort_by(|left, right| left.total_cmp(right));
    Ok(BenchStats {
        min_ms: samples.first().copied().unwrap_or(0.0),
        p50_ms: percentile(&samples, 0.50),
        p95_ms: percentile(&samples, 0.95),
        max_ms: samples.last().copied().unwrap_or(0.0),
        mean_ms: samples.iter().sum::<f64>() / samples.len().max(1) as f64,
    })
}

fn run_bench(args: BenchArgs) -> Result<()> {
    let format = args.output.resolve()?;
    if args.iterations == 0 {
        bail!("--iterations must be at least 1");
    }
    let repo = Repo::open(&args.repo.repo)?;
    let started = Instant::now();
    let index = repo.build_index()?;
    let cold_ms = started.elapsed().as_secs_f64() * 1_000.0;
    if index.symbols.is_empty() {
        bail!("the index has no declarations to benchmark");
    }
    let chosen = args
        .query
        .clone()
        .or_else(|| {
            index
                .symbols
                .iter()
                .find(|symbol| {
                    symbol.is_public
                        && index
                            .name_id(&symbol.name)
                            .map(|id| index.refs_for_name_id(id).count() > 0)
                            .unwrap_or(false)
                })
                .map(|symbol| symbol.name.clone())
        })
        .or_else(|| index.symbols.first().map(|symbol| symbol.name.clone()))
        .ok_or_else(|| anyhow!("cannot choose a benchmark query"))?;
    let task = args
        .task
        .clone()
        .unwrap_or_else(|| format!("update {chosen}"));
    let context_request = ContextRequest {
        task: task.clone(),
        ..ContextRequest::default()
    };
    let search = measure(args.iterations, || repo.search(&index, &chosen, 20))?;
    let refs = measure(args.iterations, || repo.refs(&index, &chosen, 100))?;
    let context = measure(args.iterations, || repo.context(&index, &context_request))?;
    let report = serde_json::json!({
        "repo": repo.root_string(),
        "iterations": args.iterations,
        "cold_index_ms": cold_ms,
        "index": index.summary(),
        "query": chosen,
        "task": task,
        "search_ms": search,
        "refs_ms": refs,
        "context_ms": context,
    });
    let mut text = String::new();
    let _ = writeln!(
        text,
        "bench · {} files · {} symbols · {} refs · {} iterations",
        format_number(index.files.len()),
        format_number(index.symbols.len()),
        format_number(index.refs.len()),
        args.iterations
    );
    let _ = writeln!(
        text,
        "cold index   {:>8.2} ms  (build_ms reported by index: {})",
        cold_ms, index.build_ms
    );
    let _ = writeln!(
        text,
        "search       {:>8.3} ms p50  {:>8.3} ms p95",
        search.p50_ms, search.p95_ms
    );
    let _ = writeln!(
        text,
        "refs         {:>8.3} ms p50  {:>8.3} ms p95",
        refs.p50_ms, refs.p95_ms
    );
    let _ = writeln!(
        text,
        "context      {:>8.3} ms p50  {:>8.3} ms p95  (task-only, no git diff)",
        context.p50_ms, context.p95_ms
    );
    let _ = writeln!(text, "query: {chosen} · task: {task}");
    emit(format, &report, &text)
}

fn run_history(args: HistoryArgs) -> Result<()> {
    match args.command {
        HistoryCommand::Index(args) => {
            let format = args.output.resolve()?;
            let repo = Repo::open(&args.repo.repo)?;
            let show_progress = !args.no_progress;
            if show_progress {
                print_step(1, 3, "analyzing repository");
                print_analysis(&repo);
                print_step(2, 3, "indexing history");
            }
            let printer = ProgressPrinter::new(3, None, Some(2));
            let index = repo.build_history_index_with_progress(
                args.fetch_prs,
                if show_progress { Some(&printer) } else { None },
            )?;
            if show_progress {
                print_step(3, 3, "writing summary");
            }
            let summary = index.summary();
            let text = format!(
                "{}\nhistory: {}",
                render_history_summary(&summary),
                repo.root().join(alain_engine::HISTORY_FILE).display()
            );
            emit(format, &summary, &text)
        }
        HistoryCommand::Status(args) => {
            let format = args.output.resolve()?;
            let repo = Repo::open(&args.repo.repo)?;
            let summary = repo.history_summary()?;
            emit(format, &summary, &render_history_summary(&summary))
        }
        HistoryCommand::Search(args) => {
            let format = args.output.resolve()?;
            let repo = Repo::open(&args.repo.repo)?;
            let query = args.query.unwrap_or_default();
            let response = repo.history_search(&query, args.limit)?;
            emit(format, &response, &render_history_search(&response))
        }
    }
}

pub(crate) fn render_history_summary(summary: &HistorySummary) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "history · {} commits · {} refs · {} pull requests · {} unique files",
        format_number(summary.commits),
        format_number(summary.refs),
        format_number(summary.pull_requests),
        format_number(summary.unique_files)
    );
    let _ = writeln!(
        out,
        "refs: {} branches · {} remotes · {} tags · {} PR refs · roots {} · merges {}",
        summary.branches,
        summary.remotes,
        summary.tags,
        summary.pull_refs,
        summary.roots,
        summary.merges
    );
    let _ = writeln!(out, "prs: {}", pull_request_source_text(summary));
    if let (Some(first), Some(last)) = (&summary.earliest_commit, &summary.latest_commit) {
        let _ = writeln!(out, "span: {first} → {last}");
    }
    let _ = writeln!(
        out,
        "head: {} · build {} ms",
        if summary.head.is_empty() {
            "(no commits)"
        } else {
            &summary.head[..summary.head.len().min(10)]
        },
        summary.build_ms
    );
    out
}

pub(crate) fn render_history_search(response: &HistorySearchResponse) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "history search \"{}\" · {} commits · {} pull requests{}",
        response.query,
        response.total_commits,
        response.total_prs,
        if response.hits_truncated {
            " (truncated)"
        } else {
            ""
        }
    );
    for hit in &response.commits {
        let commit = &hit.commit;
        let _ = writeln!(
            out,
            "commit  {}  {}  {}",
            commit.short, commit.committed_at, commit.subject
        );
        if !commit.files.is_empty() {
            let files = commit
                .files
                .iter()
                .take(6)
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let more = commit.files.len().saturating_sub(6);
            let _ = writeln!(
                out,
                "  files: {}{}",
                files,
                if more > 0 {
                    format!(" (+{more} more)")
                } else {
                    String::new()
                }
            );
        }
        if !commit.refs.is_empty() {
            let _ = writeln!(out, "  refs: {}", commit.refs.join(", "));
        }
        if !commit.author_name.is_empty() {
            let _ = writeln!(out, "  author: {}", commit.author_name);
        }
    }
    for hit in &response.prs {
        let pr = &hit.pr;
        let _ = writeln!(
            out,
            "PR      #{}{}  {}",
            pr.number,
            pr.state
                .as_ref()
                .map(|state| format!(" [{}]", state.to_ascii_uppercase()))
                .unwrap_or_default(),
            pr.title
                .clone()
                .unwrap_or_else(|| "(local ref; title unavailable)".to_string())
        );
        if let Some(branch) = &pr.head_ref {
            let _ = writeln!(out, "  head: {branch}");
        }
        if let Some(url) = &pr.url {
            let _ = writeln!(out, "  {url}");
        }
    }
    if response.commits.is_empty() && response.prs.is_empty() {
        let _ = writeln!(out, "no history matches.");
    }
    out
}

/// Reusable JSON-Schema properties for revision selectors.
pub(crate) fn revision_property_map() -> serde_json::Map<String, serde_json::Value> {
    serde_json::Map::from_iter([
        (
            "rev".into(),
            serde_json::json!({"type": "string", "description": "Revision or range such as main...HEAD."}),
        ),
        (
            "from".into(),
            serde_json::json!({"type": "string", "description": "Old revision of an explicit range."}),
        ),
        (
            "to".into(),
            serde_json::json!({"type": "string", "description": "New revision; WORKTREE and INDEX are valid."}),
        ),
        (
            "merge_base".into(),
            serde_json::json!({"type": "boolean", "description": "Compare from the merge base."}),
        ),
        (
            "branch".into(),
            serde_json::json!({"type": "string", "description": "Branch to compare against its base branch."}),
        ),
        (
            "pr".into(),
            serde_json::json!({"type": "integer", "minimum": 0, "description": "Local pull-request number."}),
        ),
        (
            "base".into(),
            serde_json::json!({"type": "string", "description": "Base branch for branch/PR, or merge-base base for the worktree."}),
        ),
        (
            "since".into(),
            serde_json::json!({"type": "string", "description": "git rev-list --since value."}),
        ),
        (
            "until".into(),
            serde_json::json!({"type": "string", "description": "git rev-list --until value."}),
        ),
    ])
}

/// Shared selector assembly for CLI flags and MCP arguments.
#[allow(clippy::too_many_arguments)]
pub(crate) fn revision_from_parts(
    rev: Option<&str>,
    from: Option<&str>,
    to: Option<&str>,
    merge_base: bool,
    branch: Option<&str>,
    pr: Option<u32>,
    base: Option<&str>,
    since: Option<&str>,
    until: Option<&str>,
) -> Result<Option<RevisionSpec>> {
    let has_rev = rev.is_some();
    let has_range = from.is_some() || to.is_some() || merge_base;
    let has_branch = branch.is_some();
    let has_pr = pr.is_some();
    let has_dates = since.is_some() || until.is_some();
    let group_count = [has_rev, has_range, has_branch, has_pr, has_dates]
        .into_iter()
        .filter(|present| *present)
        .count();
    if group_count > 1 {
        bail!("choose one revision form: --rev, --from/--to, --branch, --pr, or --since/--until");
    }
    if base.is_some() && (has_rev || has_range || has_dates) {
        bail!("--base only applies to --branch or --pr, or as a merge-base base for the worktree");
    }
    if merge_base && (has_branch || has_pr || has_dates) {
        bail!("--merge-base is implied by --branch/--pr and does not apply to dates");
    }
    if let Some(rev) = rev {
        if merge_base {
            bail!("write the range as A...B instead of combining --rev and --merge-base");
        }
        return Ok(Some(parse_revspec(rev)?));
    }
    if has_range {
        let from = from.unwrap_or("HEAD");
        let to = to.unwrap_or("WORKTREE");
        return Ok(Some(RevisionSpec::Range {
            from: from.to_string(),
            to: to.to_string(),
            merge_base,
        }));
    }
    if let Some(branch) = branch {
        return Ok(Some(RevisionSpec::Branch {
            branch: branch.to_string(),
            base: base.map(str::to_string),
        }));
    }
    if let Some(number) = pr {
        return Ok(Some(RevisionSpec::Pr {
            number,
            base: base.map(str::to_string),
        }));
    }
    if has_dates {
        return Ok(Some(RevisionSpec::Dates {
            since: since.map(str::to_string),
            until: until.map(str::to_string),
        }));
    }
    if let Some(base) = base {
        return Ok(Some(RevisionSpec::Range {
            from: base.to_string(),
            to: "WORKTREE".to_string(),
            merge_base: true,
        }));
    }
    Ok(None)
}

pub(crate) fn parse_revspec(spec: &str) -> Result<RevisionSpec> {
    let spec = spec.trim();
    if spec.is_empty() {
        bail!("empty revision spec");
    }
    if let Some((from, to)) = spec.split_once("...") {
        if from.is_empty() || to.is_empty() {
            bail!("a range needs both ends: {spec}");
        }
        return Ok(RevisionSpec::Range {
            from: from.to_string(),
            to: to.to_string(),
            merge_base: true,
        });
    }
    if let Some((from, to)) = spec.split_once("..") {
        if from.is_empty() || to.is_empty() {
            bail!("a range needs both ends: {spec}");
        }
        return Ok(RevisionSpec::Range {
            from: from.to_string(),
            to: to.to_string(),
            merge_base: false,
        });
    }
    Ok(RevisionSpec::Single {
        rev: spec.to_string(),
    })
}

/// Count skipped files by machine-readable reason.
pub(crate) fn skip_kinds(index: &Index) -> BTreeMap<String, usize> {
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for skip in &index.skipped {
        *kinds.entry(skip.kind.as_str().to_string()).or_insert(0) += 1;
    }
    kinds
}
