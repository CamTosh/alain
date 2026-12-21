mod mcp;

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{anyhow, bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use ocell_core::{
    ChangedSummary, ContextRequest, ContextResponse, ExplainResponse, ImpactResponse, Index,
    IndexSummary, RefsResponse, RevisionSpec, SearchResponse,
};
use ocell_engine::Repo;
use serde::Serialize;

const MAX_INLINE_DIFF_BYTES: usize = 8 * 1024 * 1024;

#[derive(Parser)]
#[command(
    name = "ocell",
    version,
    about = "The local context engine for coding agents.",
    long_about = "Ocell answers one question for a coding agent: which code should it read for this task or change, why, and what was not covered? Local-first. No account, key, network, LLM or embedding service."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create .ocell.toml and ignore the index directory.
    Init(InitArgs),
    /// Build the index: files, declarations, references and coverage.
    Index(IndexArgs),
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
    /// Show the persisted index summary.
    Status(StatusArgs),
    /// Micro-benchmark index, search, refs and context.
    Bench(BenchArgs),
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

#[derive(Args)]
struct InitArgs {
    #[command(flatten)]
    repo: RepoArgs,
    /// Replace an existing .ocell.toml.
    #[arg(long)]
    force: bool,
}

#[derive(Args)]
struct IndexArgs {
    #[command(flatten)]
    repo: RepoArgs,
    /// Emit the index summary as compact JSON.
    #[arg(long)]
    json: bool,
    /// Print nothing on success.
    #[arg(long)]
    quiet: bool,
}

#[derive(Args)]
struct SearchArgs {
    query: String,
    #[command(flatten)]
    repo: RepoArgs,
    /// Maximum hits; 0 means unlimited.
    #[arg(long, default_value_t = 20)]
    limit: usize,
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct RefsArgs {
    symbol: String,
    #[command(flatten)]
    repo: RepoArgs,
    /// Maximum sites; 0 means unlimited.
    #[arg(long, default_value_t = 100)]
    limit: usize,
    #[arg(long)]
    json: bool,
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
    /// Estimated token budget (default: .ocell.toml).
    #[arg(long)]
    budget: Option<usize>,
    /// Maximum number of items (default: .ocell.toml).
    #[arg(long)]
    max_items: Option<usize>,
    /// Maximum lines from one declaration or snippet (default: .ocell.toml).
    #[arg(long)]
    max_lines: Option<usize>,
    /// Exclude test declarations.
    #[arg(long)]
    no_tests: bool,
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct ChangedArgs {
    /// Revision or range, e.g. HEAD, a commit, main...HEAD.
    revspec: Option<String>,
    #[command(flatten)]
    repo: RepoArgs,
    #[command(flatten)]
    revision: RevisionArgs,
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct SymbolArgs {
    symbol: String,
    #[command(flatten)]
    repo: RepoArgs,
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct StatusArgs {
    #[command(flatten)]
    repo: RepoArgs,
    #[arg(long)]
    json: bool,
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
    #[arg(long)]
    json: bool,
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
        Command::Search(args) => run_search(args),
        Command::Refs(args) => run_refs(args),
        Command::Context(args) => run_context(args),
        Command::Changed(args) => run_changed(args),
        Command::Impact(args) => run_impact(args),
        Command::Explain(args) => run_explain(args),
        Command::Status(args) => run_status(args),
        Command::Bench(args) => run_bench(args),
        Command::Mcp(args) => match args.command {
            McpCommand::Serve(args) => mcp::serve(&args.repo),
        },
    }
}

fn print_json<T: Serialize>(value: &T) -> Result<()> {
    println!("{}", serde_json::to_string(value)?);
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
    let config_path = outcome.root.join(ocell_engine::CONFIG_FILE);
    println!("ocell init · {}", outcome.root.display());
    if outcome.config_written {
        println!("wrote {}", config_path.display());
    } else {
        println!("kept {}", config_path.display());
    }
    if outcome.gitignore_updated {
        println!("added .ocell/ to .gitignore");
    } else {
        println!(".gitignore already ignores .ocell/");
    }
    println!("next: ocell index");
    Ok(())
}

fn run_index(args: IndexArgs) -> Result<()> {
    let repo = Repo::open(&args.repo.repo)?;
    let index = repo.index()?;
    let summary = index.summary();
    if args.json {
        return print_json(&summary);
    }
    if args.quiet {
        return Ok(());
    }
    print_index_summary(&summary);
    let by_kind = skip_kinds(&index);
    if !by_kind.is_empty() {
        let parts = by_kind
            .iter()
            .map(|(kind, count)| format!("{kind} {}", format_number(*count)))
            .collect::<Vec<_>>()
            .join(", ");
        println!(
            "skipped {} files ({})",
            format_number(index.skipped.len()),
            parts
        );
    }
    println!(
        "index: {}",
        repo.root().join(ocell_engine::INDEX_FILE).display()
    );
    Ok(())
}

fn print_index_summary(summary: &IndexSummary) {
    println!(
        "indexed {} files · {} parsed · {} degraded · {} symbols · {} refs in {} ms",
        format_number(summary.files_indexed),
        format_number(summary.files_parsed),
        format_number(summary.files_degraded),
        format_number(summary.symbols),
        format_number(summary.refs),
        summary.build_ms
    );
    println!(
        "coverage: {} unsupported · {} skipped total · head {}",
        format_number(summary.files_unsupported),
        format_number(summary.files_skipped_total),
        if summary.head.is_empty() {
            "(no commits)"
        } else {
            &summary.head[..summary.head.len().min(10)]
        }
    );
}

fn ensure_index(repo: &Repo) -> Result<Index> {
    repo.ensure_index()
}

fn run_search(args: SearchArgs) -> Result<()> {
    let repo = Repo::open(&args.repo.repo)?;
    let index = ensure_index(&repo)?;
    let response = repo.search(&index, &args.query, args.limit)?;
    if args.json {
        return print_json(&response);
    }
    print_search(&response);
    Ok(())
}

fn print_search(response: &SearchResponse) {
    println!(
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
            Some(symbol) => println!(
                "{:>5}  {:<8} {}:{}  {}  {}",
                hit.score, symbol.kind, hit.path, hit.line, symbol.name, symbol.signature
            ),
            None => println!("{:>5}  file     {}", hit.score, hit.path),
        }
    }
    if response.hits.is_empty() {
        println!("no indexed declaration or path matched.");
    }
}

fn run_refs(args: RefsArgs) -> Result<()> {
    let repo = Repo::open(&args.repo.repo)?;
    let index = ensure_index(&repo)?;
    let response = repo.refs(&index, &args.symbol, args.limit)?;
    if args.json {
        return print_json(&response);
    }
    print_refs(&response);
    Ok(())
}

fn print_refs(response: &RefsResponse) {
    println!(
        "refs {} · {} definition(s) · {} site(s) ({} code, {} comment, {} string, {} doc){}",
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
    for definition in &response.definitions {
        println!(
            "def  {}  {}  {}:{}-{}",
            definition.kind,
            definition.qualified_name,
            definition.path,
            definition.start_line,
            definition.end_line
        );
    }
    for site in &response.sites {
        println!(
            "{:<9} {}:{}:{}  {}",
            if site.is_definition {
                "def"
            } else {
                site.kind.as_str()
            },
            site.path,
            site.line,
            site.column,
            site.text.trim()
        );
    }
    if response.definitions.is_empty() {
        println!(
            "no indexed declaration named {}; use `ocell search {}` or check coverage.",
            response.symbol, response.symbol
        );
    }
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
    if args.json {
        return print_json(&response);
    }
    print_context(&response);
    Ok(())
}

fn print_context(response: &ContextResponse) {
    println!("{}", response.summary);
    if !response.task.is_empty() {
        println!("task: {}", response.task);
    }
    if let Some(revision) = &response.changed.revision {
        println!(
            "revision: {} · source {} · changed {} files / {} symbols",
            revision.label,
            response.changed.source,
            response.changed.file_count,
            response.changed.symbol_count
        );
    }
    println!(
        "coverage: {} parsed · {} degraded · {} unsupported · {} skipped · {} changed files unparsed",
        response.coverage.files_parsed,
        response.coverage.files_degraded,
        response.coverage.files_unsupported,
        response.coverage.files_skipped,
        response.coverage.changed_files_unparsed
    );
    for item in &response.items {
        println!();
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
        println!(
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
        println!("  why: {}", item.reasons.join(" · "));
        if let Some(symbol) = &item.symbol {
            println!("  signature: {}", symbol.signature);
        }
        for line in item.text.lines() {
            println!("  {line}");
        }
    }
    if !response.omitted.is_empty() {
        println!(
            "\nomitted {} candidate(s) (budget or item cap). Use --budget/--max-items or --json for detail.",
            response.omitted.len()
        );
    }
    if response.items.is_empty() {
        println!("\nno context item matched.");
    }
    if !response.coverage.unparsed_changed_files.is_empty() {
        println!(
            "unparsed changed files: {}",
            response.coverage.unparsed_changed_files.join(", ")
        );
    }
}

fn run_changed(args: ChangedArgs) -> Result<()> {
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
    if args.json {
        return print_json(&summary);
    }
    print_changed(&summary);
    Ok(())
}

fn print_changed(summary: &ChangedSummary) {
    println!(
        "changed · {} files · {} semantic symbols · source {}",
        summary.file_count, summary.symbol_count, summary.source
    );
    if let Some(revision) = &summary.revision {
        println!("revision: {} ({})", revision.label, revision.kind);
    }
    if !summary.by_type.is_empty() {
        let parts = summary
            .by_type
            .iter()
            .map(|(kind, count)| format!("{kind} {count}"))
            .collect::<Vec<_>>()
            .join(", ");
        println!("by type: {parts}");
    }
    for file in &summary.files {
        println!("file  {}  {}", file.change, file.path);
    }
    for symbol in &summary.symbols {
        println!(
            "sym   {}  {}  {}  confidence {:.2}",
            symbol.change, symbol.kind, symbol.name, symbol.confidence
        );
    }
    if summary.lists_truncated {
        println!("lists truncated; counts are exact.");
    }
}

fn run_impact(args: SymbolArgs) -> Result<()> {
    let repo = Repo::open(&args.repo.repo)?;
    let index = ensure_index(&repo)?;
    let response = repo.impact(&index, &args.symbol)?;
    if args.json {
        return print_json(&response);
    }
    print_impact(&response);
    Ok(())
}

fn print_impact(response: &ImpactResponse) {
    println!(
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
    for consumer in &response.consumers {
        println!(
            "consumer  {:>4} refs  {:<8} {}",
            consumer.refs,
            consumer.role.as_str(),
            consumer.path
        );
    }
    for test in &response.tests {
        println!(
            "test      {:>4} refs  {:<8} {}",
            test.refs,
            test.role.as_str(),
            test.path
        );
    }
    if response.definitions.is_empty() {
        println!("no indexed declaration matched this symbol.");
    }
}

fn run_explain(args: SymbolArgs) -> Result<()> {
    let repo = Repo::open(&args.repo.repo)?;
    let index = ensure_index(&repo)?;
    let response = repo.explain(&index, &args.symbol)?;
    if args.json {
        return print_json(&response);
    }
    print_explain(&response);
    Ok(())
}

fn print_explain(response: &ExplainResponse) {
    println!("explain {}", response.symbol);
    println!("{}", response.summary);
    for definition in &response.definitions {
        println!(
            "def  {}  {}  {}:{}-{}",
            definition.kind,
            definition.qualified_name,
            definition.path,
            definition.start_line,
            definition.end_line
        );
    }
    for consumer in &response.consumers {
        println!("consumer  {}  {} refs", consumer.path, consumer.refs);
    }
    for test in &response.tests {
        println!("test      {}  {} refs", test.path, test.refs);
    }
    for commit in &response.history {
        println!(
            "history   {}  {}  {}",
            commit.short, commit.date, commit.subject
        );
    }
}

fn run_status(args: StatusArgs) -> Result<()> {
    let repo = Repo::open(&args.repo.repo)?;
    let index = ensure_index(&repo)?;
    let summary = index.summary();
    if args.json {
        return print_json(&summary);
    }
    println!("repo: {}", summary.root);
    print_index_summary(&summary);
    Ok(())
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
    if args.json {
        return print_json(&report);
    }
    println!(
        "bench · {} files · {} symbols · {} refs · {} iterations",
        format_number(index.files.len()),
        format_number(index.symbols.len()),
        format_number(index.refs.len()),
        args.iterations
    );
    println!(
        "cold index   {:>8.2} ms  (build_ms reported by index: {})",
        cold_ms, index.build_ms
    );
    println!(
        "search       {:>8.3} ms p50  {:>8.3} ms p95",
        search.p50_ms, search.p95_ms
    );
    println!(
        "refs         {:>8.3} ms p50  {:>8.3} ms p95",
        refs.p50_ms, refs.p95_ms
    );
    println!(
        "context      {:>8.3} ms p50  {:>8.3} ms p95  (task-only, no git diff)",
        context.p50_ms, context.p95_ms
    );
    println!("query: {chosen} · task: {task}");
    Ok(())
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
