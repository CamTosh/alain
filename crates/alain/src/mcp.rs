//! Minimal stdio MCP server, newline-delimited JSON-RPC 2.0.
//!
//! The server holds a warm index in memory. It is the same engine the CLI
//! uses; there is no second implementation of context ranking or coverage.

use std::io::{self, BufRead, Write};
use std::path::Path;
use std::time::SystemTime;

use alain_core::{ContextRequest, Index, RevisionSpec};
use alain_engine::Repo;
use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::{
    render_changed, render_context, render_explain, render_history_search, render_history_summary,
    render_impact, render_index_summary, render_owners, render_refs, render_search,
    render_structured, render_when, render_why, revision_from_parts, revision_property_map,
    OutputFormat,
};

const PROTOCOL_VERSION: &str = "2024-11-05";

struct Server {
    repo: Repo,
    index: Option<Index>,
    index_mtime: Option<SystemTime>,
}

fn index_mtime(repo: &Repo) -> Option<SystemTime> {
    std::fs::metadata(repo.root().join(alain_engine::INDEX_FILE))
        .ok()
        .and_then(|metadata| metadata.modified().ok())
}

impl Server {
    fn ensure_index(&mut self) -> Result<()> {
        let disk_mtime = index_mtime(&self.repo);
        let changed = match (&self.index, self.index_mtime) {
            (Some(_), Some(previous)) => disk_mtime != Some(previous),
            (Some(_), None) => disk_mtime.is_some(),
            _ => true,
        };
        if changed {
            if self.index.is_none() {
                eprintln!(
                    "alain mcp: loading or building the index for {}",
                    self.repo.root().display()
                );
            }
            let index = self.repo.ensure_index()?;
            self.index = Some(index);
            self.index_mtime = index_mtime(&self.repo);
        }
        Ok(())
    }

    /// Run a query with disjoint borrows of the cached repo and index.
    fn with_index<T>(&mut self, operation: impl FnOnce(&Repo, &Index) -> Result<T>) -> Result<T> {
        self.ensure_index()?;
        let Server { repo, index, .. } = self;
        let index = index.as_ref().expect("index was just set");
        operation(repo, index)
    }

    fn refresh(&mut self) -> Result<alain_core::IndexSummary> {
        let index = self.repo.index()?;
        let summary = index.summary();
        self.index = Some(index);
        self.index_mtime = index_mtime(&self.repo);
        Ok(summary)
    }
}

/// Serve MCP over stdin/stdout until EOF.
pub fn serve(repo_path: &Path) -> Result<()> {
    let repo = Repo::open(repo_path)?;
    let mut server = Server {
        repo,
        index: None,
        index_mtime: None,
    };
    eprintln!(
        "alain mcp {} · repo {} · local stdio",
        env!("CARGO_PKG_VERSION"),
        server.repo.root().display()
    );
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line.context("failed to read stdin")?;
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(&line) {
            Ok(message) => message,
            Err(error) => {
                write_message(
                    &mut stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": null,
                        "error": {"code": -32700, "message": format!("parse error: {error}")}
                    }),
                )?;
                continue;
            }
        };
        if let Some(response) = handle(&mut server, message) {
            write_message(&mut stdout, &response)?;
        }
    }
    Ok(())
}

fn write_message(stdout: &mut impl Write, message: &Value) -> Result<()> {
    serde_json::to_writer(&mut *stdout, message)?;
    stdout.write_all(b"\n")?;
    stdout.flush()?;
    Ok(())
}

fn handle(server: &mut Server, message: Value) -> Option<Value> {
    let id = message.get("id").cloned();
    let method = message.get("method").and_then(Value::as_str);
    let params = message.get("params").cloned().unwrap_or(Value::Null);

    let Some(method) = method else {
        return id.map(|id| error_response(id, -32600, "invalid request"));
    };
    let Some(id) = id else {
        // Notifications, including notifications/initialized, never answer.
        return None;
    };

    let result: Result<Value, String> = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "alain", "version": env!("CARGO_PKG_VERSION")},
            "instructions": "Use context(task=...) before reading code. Use refs/impact before editing a declaration, but treat lexical name matches as unresolved: read the evidence labels. Relevance and evidence are independent: a high score is not confirmation. Use changed(...) for semantic diffs. Use why(target=...) for commits, PR descriptions, review comments and owners(path=...) for CODEOWNERS and git authors; PR memory requires `alain history index --fetch-prs`. Call refresh after editing files, or run `alain watch`, so the warm index is current. Use history_search for prior commits and pull requests after the history index is built. Tool output defaults to JSON; pass format=toon for token efficiency or format=text for human-readable text."
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools()})),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(error_response(
                    id,
                    -32602,
                    "tools/call requires a tool name",
                ));
            };
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            Ok(call_tool(server, name, &arguments))
        }
        _ => Err("method not found".to_string()),
    };

    Some(match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(message) => error_response(id, -32601, &message),
    })
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message}
    })
}

fn tool_error(message: impl Into<String>) -> Value {
    json!({
        "content": [{"type": "text", "text": message.into()}],
        "isError": true
    })
}

fn tool_text(text: String) -> Value {
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": false
    })
}

fn tool_format(arguments: &Value) -> Result<OutputFormat> {
    OutputFormat::parse(opt_str(arguments, "format")?.unwrap_or("json"))
}

fn tool_result<T: Serialize>(
    format: OutputFormat,
    response: &T,
    text: impl FnOnce() -> String,
) -> Result<Value> {
    let rendered = match format {
        OutputFormat::Text => text(),
        _ => render_structured(format, response)?,
    };
    Ok(tool_text(rendered))
}

fn call_tool(server: &mut Server, name: &str, arguments: &Value) -> Value {
    let format = match tool_format(arguments) {
        Ok(format) => format,
        Err(error) => return tool_error(format!("{error:#}")),
    };
    let result = match name {
        "context" => tool_context(server, arguments, format),
        "search" => tool_search(server, arguments, format),
        "refs" => tool_refs(server, arguments, format),
        "changed" => tool_changed(server, arguments, format),
        "impact" => tool_impact(server, arguments, format),
        "explain" => tool_explain(server, arguments, format),
        "why" => tool_why(server, arguments, format),
        "when" => tool_when(server, arguments, format),
        "owners" => tool_owners(server, arguments, format),
        "status" => tool_status(server, arguments, format),
        "refresh" => tool_refresh(server, arguments, format),
        "history_status" => tool_history_status(server, arguments, format),
        "history_search" => tool_history_search(server, arguments, format),
        _ => Err(anyhow!("unknown tool `{name}`")),
    };
    match result {
        Ok(value) => value,
        Err(error) => tool_error(format!("{error:#}")),
    }
}

fn opt_str<'a>(arguments: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.as_str())),
        Some(_) => bail!("`{key}` must be a string"),
    }
}

fn opt_usize(arguments: &Value, key: &str) -> Result<Option<usize>> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(|value| Some(value as usize))
            .ok_or_else(|| anyhow!("`{key}` must be a non-negative integer")),
    }
}

fn opt_bool(arguments: &Value, key: &str) -> Result<Option<bool>> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_bool()
            .map(Some)
            .ok_or_else(|| anyhow!("`{key}` must be a boolean")),
    }
}

fn revision_from_args(arguments: &Value) -> Result<Option<RevisionSpec>> {
    let pr = match arguments.get("pr") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let number = value
                .as_u64()
                .ok_or_else(|| anyhow!("`pr` must be a non-negative integer"))?;
            Some(u32::try_from(number).context("`pr` is too large")?)
        }
    };
    revision_from_parts(
        opt_str(arguments, "rev")?,
        opt_str(arguments, "from")?,
        opt_str(arguments, "to")?,
        opt_bool(arguments, "merge_base")?.unwrap_or(false),
        opt_str(arguments, "branch")?,
        pr,
        opt_str(arguments, "base")?,
        opt_str(arguments, "since")?,
        opt_str(arguments, "until")?,
    )
}

fn tool_context(server: &mut Server, arguments: &Value, format: OutputFormat) -> Result<Value> {
    let task = opt_str(arguments, "task")?.unwrap_or("").to_string();
    let diff = opt_str(arguments, "diff")?.map(str::to_string);
    let no_diff = opt_bool(arguments, "no_diff")?.unwrap_or(false);
    let explicit = revision_from_args(arguments)?;
    if no_diff && (explicit.is_some() || diff.is_some()) {
        bail!("`no_diff` cannot be combined with revision fields or `diff`");
    }
    let revision = match explicit {
        Some(spec) => Some(spec),
        None if no_diff || diff.is_some() => None,
        None => server.repo.default_revision(),
    };
    let config = server.repo.config().context.clone();
    let request = ContextRequest {
        task,
        budget: opt_usize(arguments, "budget")?.unwrap_or(config.budget),
        max_items: opt_usize(arguments, "max_items")?.unwrap_or(config.max_items),
        include_tests: opt_bool(arguments, "include_tests")?.unwrap_or(config.include_tests),
        max_snippet_lines: opt_usize(arguments, "max_snippet_lines")?
            .unwrap_or(config.max_snippet_lines),
        revision,
        diff,
    };
    server.with_index(|repo, index| {
        let response = repo.context(index, &request)?;
        tool_result(format, &response, || render_context(&response))
    })
}

fn tool_search(server: &mut Server, arguments: &Value, format: OutputFormat) -> Result<Value> {
    let query = opt_str(arguments, "query")?.ok_or_else(|| anyhow!("`query` is required"))?;
    let limit = opt_usize(arguments, "limit")?.unwrap_or(20);
    server.with_index(|repo, index| {
        let response = repo.search(index, query, limit)?;
        tool_result(format, &response, || render_search(&response))
    })
}

fn tool_refs(server: &mut Server, arguments: &Value, format: OutputFormat) -> Result<Value> {
    let symbol = opt_str(arguments, "symbol")?.ok_or_else(|| anyhow!("`symbol` is required"))?;
    let limit = opt_usize(arguments, "limit")?.unwrap_or(100);
    server.with_index(|repo, index| {
        let response = repo.refs(index, symbol, limit)?;
        tool_result(format, &response, || render_refs(&response))
    })
}

fn tool_changed(server: &mut Server, arguments: &Value, format: OutputFormat) -> Result<Value> {
    let explicit = revision_from_args(arguments)?;
    let Some(spec) = explicit.or_else(|| server.repo.default_revision()) else {
        bail!("no commits yet; nothing to compare");
    };
    let summary = server.repo.changed(&spec)?;
    tool_result(format, &summary, || render_changed(&summary))
}

fn tool_impact(server: &mut Server, arguments: &Value, format: OutputFormat) -> Result<Value> {
    let symbol = opt_str(arguments, "symbol")?.ok_or_else(|| anyhow!("`symbol` is required"))?;
    server.with_index(|repo, index| {
        let response = repo.impact(index, symbol)?;
        tool_result(format, &response, || render_impact(&response))
    })
}

fn tool_explain(server: &mut Server, arguments: &Value, format: OutputFormat) -> Result<Value> {
    let symbol = opt_str(arguments, "symbol")?.ok_or_else(|| anyhow!("`symbol` is required"))?;
    server.with_index(|repo, index| {
        let response = repo.explain(index, symbol)?;
        tool_result(format, &response, || render_explain(&response))
    })
}

fn tool_why(server: &mut Server, arguments: &Value, format: OutputFormat) -> Result<Value> {
    let target = opt_str(arguments, "target")?
        .ok_or_else(|| anyhow!("`target` is required"))?
        .to_string();
    let limit = opt_usize(arguments, "limit")?.unwrap_or(10);
    server.with_index(|repo, index| {
        let response = repo.why(index, &target, limit)?;
        tool_result(format, &response, || render_why(&response))
    })
}

fn tool_when(server: &mut Server, arguments: &Value, format: OutputFormat) -> Result<Value> {
    let query = opt_str(arguments, "query")?
        .ok_or_else(|| anyhow!("`query` is required"))?
        .to_string();
    let path = opt_str(arguments, "path")?.map(str::to_string);
    let limit = opt_usize(arguments, "limit")?.unwrap_or(100);
    let response = server.repo.when(&query, path.as_deref(), limit, false)?;
    tool_result(format, &response, || render_when(&response))
}

fn tool_owners(server: &mut Server, arguments: &Value, format: OutputFormat) -> Result<Value> {
    let path = opt_str(arguments, "path")?
        .ok_or_else(|| anyhow!("`path` is required"))?
        .to_string();
    let response = server.repo.owners(&path)?;
    tool_result(format, &response, || render_owners(&response))
}

fn tool_history_status(
    server: &mut Server,
    _arguments: &Value,
    format: OutputFormat,
) -> Result<Value> {
    let summary = server.repo.history_summary()?;
    tool_result(format, &summary, || render_history_summary(&summary))
}

fn tool_history_search(
    server: &mut Server,
    arguments: &Value,
    format: OutputFormat,
) -> Result<Value> {
    let query = opt_str(arguments, "query")?.unwrap_or("");
    let limit = opt_usize(arguments, "limit")?.unwrap_or(20);
    let response = server.repo.history_search(query, limit)?;
    tool_result(format, &response, || render_history_search(&response))
}

fn tool_status(server: &mut Server, _arguments: &Value, format: OutputFormat) -> Result<Value> {
    server.with_index(|_, index| {
        let summary = index.summary();
        tool_result(format, &summary, || render_index_summary(&summary))
    })
}

fn tool_refresh(server: &mut Server, _arguments: &Value, format: OutputFormat) -> Result<Value> {
    let summary = server.refresh()?;
    tool_result(format, &summary, || render_index_summary(&summary))
}

fn revision_props() -> Map<String, Value> {
    revision_property_map()
}

fn format_props() -> Map<String, Value> {
    Map::from_iter([(
        "format".to_string(),
        json!({
            "type": "string",
            "enum": ["text", "json", "toon"],
            "default": "json",
            "description": "Output format. Default json. Use toon for token efficiency or text for human-readable output."
        }),
    )])
}

fn tool_with_properties(mut tool: Value, extra: Map<String, Value>) -> Value {
    if let Some(properties) = tool
        .get_mut("inputSchema")
        .and_then(|schema| schema.get_mut("properties"))
        .and_then(Value::as_object_mut)
    {
        properties.extend(extra);
    }
    tool
}

fn tools() -> Vec<Value> {
    let mut context = json!({
        "name": "context",
        "description": "Build the minimal, ranked, token-budgeted context pack for a task or change. Defaults to HEAD..worktree when no revision or diff is given. Returns files, declarations, tests, reasons and an honest coverage ledger.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "task": {"type": "string", "description": "Task description, for example `fix retry billing`."},
                "budget": {"type": "integer", "minimum": 0, "description": "Estimated token ceiling; defaults to .alain.toml."},
                "max_items": {"type": "integer", "minimum": 0, "description": "Maximum items in the pack."},
                "max_snippet_lines": {"type": "integer", "minimum": 1, "description": "Maximum lines per item."},
                "include_tests": {"type": "boolean", "description": "Include tests that reference changed or matched symbols."},
                "diff": {"type": "string", "description": "Unified diff to use as lexical change evidence."},
                "no_diff": {"type": "boolean", "description": "Disable the default worktree comparison; task-only context."}
            }
        }
    });
    context = tool_with_properties(context, revision_props());
    context = tool_with_properties(context, format_props());
    let mut changed = json!({
        "name": "changed",
        "description": "Semantic changes for a commit, range, branch, PR or date window. Uses cdiff's index-backed semantic diff. Defaults to HEAD..worktree.",
        "inputSchema": {"type": "object", "properties": {}}
    });
    changed = tool_with_properties(changed, revision_props());
    changed = tool_with_properties(changed, format_props());
    let search = tool_with_properties(
        json!({
            "name": "search",
            "description": "Search indexed declaration names, qualified names and file paths. Fast symbol lookup, not semantic search.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Identifier or phrase, for example retryPayment."},
                    "limit": {"type": "integer", "minimum": 0, "default": 20, "description": "Maximum hits; 0 means unlimited."}
                },
                "required": ["query"]
            }
        }),
        format_props(),
    );
    let refs = tool_with_properties(
        json!({
            "name": "refs",
            "description": "Find references to a declaration. Sites are classified code, comment, string or doc and labelled lexical; same-named declarations share sites and missing references are a bounded result, not proof. Definitions are parser-confirmed.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": {"type": "string", "description": "Unqualified or qualified name, for example retryPayment."},
                    "limit": {"type": "integer", "minimum": 0, "default": 100}
                },
                "required": ["symbol"]
            }
        }),
        format_props(),
    );
    let impact = tool_with_properties(
        json!({
            "name": "impact",
            "description": "Lexical blast radius for a declaration: parser-confirmed definitions, lexically matched consumer/test files, reference counts and evidence strength.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": {"type": "string"}
                },
                "required": ["symbol"]
            }
        }),
        format_props(),
    );
    let explain = tool_with_properties(
        json!({
            "name": "explain",
            "description": "Explain a declaration: parser-confirmed definitions, lexical reference counts, consumer/test files, recent commits touching its file and evidence strength.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": {"type": "string"}
                },
                "required": ["symbol"]
            }
        }),
        format_props(),
    );
    let history_status = tool_with_properties(
        json!({
            "name": "history_status",
            "description": "Show the full-history index summary: commits, roots, merges, refs, PRs and file count. Requires `alain history index` to have been run.",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        format_props(),
    );
    let history_search = tool_with_properties(
        json!({
            "name": "history_search",
            "description": "Search the full-history index across commit messages, authors, changed files, refs, pull requests and fetched review comments. Requires `alain history index` to have been run. Empty query lists the latest commits/PRs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Search terms, for example `watch sources` or `src/db.ts`."},
                    "limit": {"type": "integer", "minimum": 0, "default": 20, "description": "Maximum commits and maximum pull requests; 0 means unlimited."}
                }
            }
        }),
        format_props(),
    );
    let when = tool_with_properties(
        json!({
            "name": "when",
            "description": "When did a condition or field change? Reads the local history index and an incremental semantic cache of cdiff condition/declaration deltas. With path, missing deltas for commits touching that file are computed. Without path, only cached commits are searched. Returns introductions, later changes with expressions/hunks, commits, authors, PR links, ownership and coverage; missing identity or metadata is unknown.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Condition expression or declaration/field name."},
                    "path": {"type": "string", "description": "File whose condition/field history should be followed."},
                    "limit": {"type": "integer", "minimum": 0, "default": 100, "description": "Maximum events; 0 means unlimited."}
                },
                "required": ["query"]
            }
        }),
        format_props(),
    );
    let why = tool_with_properties(
        json!({
            "name": "why",
            "description": "Explain why a path or declaration exists: recent commits and authors, PR descriptions and review/conversation comments when fetched, CODEOWNERS and historical ownership, with per-item evidence strength. History is file/path-level and states its coverage.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {"type": "string", "description": "File, directory or declaration name."},
                    "limit": {"type": "integer", "minimum": 0, "default": 10, "description": "Recent commits per resolved path."}
                },
                "required": ["target"]
            }
        }),
        format_props(),
    );
    let owners = tool_with_properties(
        json!({
            "name": "owners",
            "description": "Resolve CODEOWNERS and historical git authors for a path, with evidence strength. This is declared policy plus historical evidence, not a current team roster.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "File or directory path in the repository."}
                },
                "required": ["path"]
            }
        }),
        format_props(),
    );
    let status = tool_with_properties(
        json!({
            "name": "status",
            "description": "Show index counts, parse coverage and the indexed HEAD.",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        format_props(),
    );
    let refresh = tool_with_properties(
        json!({
            "name": "refresh",
            "description": "Rebuild the index from the current working tree. Call after editing files so subsequent context calls are fresh.",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        format_props(),
    );
    vec![
        context,
        search,
        refs,
        changed,
        impact,
        explain,
        why,
        when,
        owners,
        history_status,
        history_search,
        status,
        refresh,
    ]
}
