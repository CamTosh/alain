use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use tempfile::TempDir;

fn git(repo: &std::path::Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .expect("git");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn fixture() -> TempDir {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "mcp@example.test"]);
    git(root, &["config", "user.name", "MCP Test"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/retry.ts"),
        "export function retryPayment(amount: number) {\n  return amount;\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("src/billing.ts"),
        "import { retryPayment } from \"./retry\";\nexport function bill(a: number) {\n  return retryPayment(a);\n}\n",
    )
    .unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "initial"]);
    temp
}

#[test]
fn mcp_stdio_initializes_lists_tools_and_calls_search() {
    let temp = fixture();
    let root = temp.path();
    let index = Command::new(env!("CARGO_BIN_EXE_alain"))
        .args(["index", "--repo"])
        .arg(root)
        .output()
        .expect("alain index");
    assert!(
        index.status.success(),
        "index failed: {}",
        String::from_utf8_lossy(&index.stderr)
    );
    let history = Command::new(env!("CARGO_BIN_EXE_alain"))
        .args(["history", "index", "--repo"])
        .arg(root)
        .output()
        .expect("alain history index");
    assert!(
        history.status.success(),
        "history index failed: {}",
        String::from_utf8_lossy(&history.stderr)
    );

    let mut child = Command::new(env!("CARGO_BIN_EXE_alain"))
        .args(["mcp", "serve", "--repo"])
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn mcp");
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    let mut send = |message: serde_json::Value| {
        writeln!(stdin, "{}", serde_json::to_string(&message).unwrap()).unwrap();
        stdin.flush().unwrap();
    };
    send(serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}
    }));
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let initialized: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(initialized["result"]["serverInfo"]["name"], "alain");

    send(serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    line.clear();
    stdout.read_line(&mut line).unwrap();
    let tools: serde_json::Value = serde_json::from_str(&line).unwrap();
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for expected in [
        "context",
        "search",
        "refs",
        "changed",
        "impact",
        "explain",
        "why",
        "when",
        "owners",
        "history_status",
        "history_search",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }

    send(serde_json::json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {"name": "search", "arguments": {"query": "retryPayment"}}
    }));
    line.clear();
    stdout.read_line(&mut line).unwrap();
    let search: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(search["result"]["isError"], false);
    let payload: serde_json::Value =
        serde_json::from_str(search["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(payload["mode"], "exact");
    assert!(payload["hits"]
        .as_array()
        .unwrap()
        .iter()
        .any(|hit| hit["symbol"]["name"] == "retryPayment"));

    send(serde_json::json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {"name": "search", "arguments": {"query": "retryPayment", "format": "toon"}}
    }));
    line.clear();
    stdout.read_line(&mut line).unwrap();
    let toon: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(toon["result"]["isError"], false);
    let toon_text = toon["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        !toon_text.starts_with('{'),
        "TOON must not be JSON: {toon_text}"
    );
    assert!(toon_text.contains("retryPayment"));

    send(serde_json::json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": {"name": "search", "arguments": {"query": "retryPayment", "format": "text"}}
    }));
    line.clear();
    stdout.read_line(&mut line).unwrap();
    let text: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(text["result"]["isError"], false);
    let text_out = text["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text_out.contains("search \"retryPayment\" · exact"));

    send(serde_json::json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": {"name": "search", "arguments": {"query": "retryPayment", "format": "bogus"}}
    }));
    line.clear();
    stdout.read_line(&mut line).unwrap();
    let bogus: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(bogus["result"]["isError"], true);

    send(serde_json::json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": {"name": "history_search", "arguments": {"query": "initial"}}
    }));
    line.clear();
    stdout.read_line(&mut line).unwrap();
    let history_search: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(history_search["result"]["isError"], false);
    let history_payload: serde_json::Value = serde_json::from_str(
        history_search["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert!(history_payload["commits"]
        .as_array()
        .unwrap()
        .iter()
        .any(|hit| hit["commit"]["subject"] == "initial"));

    // A watcher or another CLI process can update index.bin while this server
    // is warm. The next tool call must reload it instead of serving the old
    // snapshot forever.
    fs::write(
        root.join("src/retry.ts"),
        "export function renamedPayment(amount: number) {\n  return amount;\n}\n",
    )
    .unwrap();
    let reindex = Command::new(env!("CARGO_BIN_EXE_alain"))
        .args(["index", "--repo"])
        .arg(root)
        .output()
        .expect("alain index");
    assert!(
        reindex.status.success(),
        "reindex failed: {}",
        String::from_utf8_lossy(&reindex.stderr)
    );
    send(serde_json::json!({
        "jsonrpc": "2.0",
        "id": 8,
        "method": "tools/call",
        "params": {"name": "search", "arguments": {"query": "renamedPayment"}}
    }));
    line.clear();
    stdout.read_line(&mut line).unwrap();
    let reloaded: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(reloaded["result"]["isError"], false);
    let reloaded_payload: serde_json::Value =
        serde_json::from_str(reloaded["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(reloaded_payload["hits"]
        .as_array()
        .unwrap()
        .iter()
        .any(|hit| hit["symbol"]["name"] == "renamedPayment"));

    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn cli_and_mcp_changed_return_the_same_structured_detail() {
    let temp = fixture();
    let root = temp.path();
    fs::write(
        root.join("src/retry.ts"),
        "export function retryPayment(amount: number) {\n  if (amount > 100) {\n    return amount;\n  }\n  return 0;\n}\n",
    )
    .unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "add condition"]);
    fs::write(
        root.join("src/retry.ts"),
        "export function retryPayment(amount: number) {\n  if (amount > 50) {\n    return amount;\n  }\n  return 0;\n}\n",
    )
    .unwrap();
    let index = Command::new(env!("CARGO_BIN_EXE_alain"))
        .args(["index", "--repo"])
        .arg(root)
        .output()
        .expect("alain index");
    assert!(
        index.status.success(),
        "index failed: {}",
        String::from_utf8_lossy(&index.stderr)
    );

    let cli = Command::new(env!("CARGO_BIN_EXE_alain"))
        .args(["changed", "--repo"])
        .arg(root)
        .args(["--format", "json"])
        .output()
        .expect("alain changed");
    assert!(
        cli.status.success(),
        "changed failed: {}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let cli_json: serde_json::Value = serde_json::from_slice(&cli.stdout).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_alain"))
        .args(["mcp", "serve", "--repo"])
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn mcp");
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut send = |message: serde_json::Value| {
        writeln!(stdin, "{}", serde_json::to_string(&message).unwrap()).unwrap();
        stdin.flush().unwrap();
    };

    send(serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}
    }));
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    send(serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {"name": "changed", "arguments": {}}
    }));
    line.clear();
    stdout.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["result"]["isError"], false);
    let mcp_json: serde_json::Value =
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(cli_json, mcp_json);

    let symbol = &cli_json["symbols"][0];
    assert_eq!(symbol["aspects"][0], "body");
    assert!(symbol["match_evidence"]
        .as_array()
        .unwrap()
        .iter()
        .any(|token| token == "body_changed"));
    assert!(symbol["hunks"][0]["removed"]
        .as_array()
        .unwrap()
        .iter()
        .any(|line| line.as_str().unwrap().contains("amount > 100")));
    assert!(symbol["hunks"][0]["added"]
        .as_array()
        .unwrap()
        .iter()
        .any(|line| line.as_str().unwrap().contains("amount > 50")));

    assert_eq!(cli_json["condition_count"], 1);
    let condition = &cli_json["conditions"][0];
    assert_eq!(condition["change"], "modify");
    assert_eq!(condition["condition_kind"], "guard");
    assert_eq!(condition["old"]["expression"], "amount > 100");
    assert_eq!(condition["new"]["expression"], "amount > 50");
    assert_eq!(condition["evidence"], "confirmed");
    assert!(condition["match_evidence"]
        .as_array()
        .unwrap()
        .iter()
        .any(|token| token == "expression_changed"));
    assert_eq!(cli_json["condition_coverage"]["files_unsupported"], 0);

    let text = Command::new(env!("CARGO_BIN_EXE_alain"))
        .args(["changed", "--repo"])
        .arg(root)
        .args(["--format", "text"])
        .output()
        .expect("alain changed text");
    assert!(text.status.success());
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("aspects: body"), "{text}");
    assert!(text.contains("match evidence:"), "{text}");
    assert!(text.contains("body_changed"), "{text}");
    assert!(text.contains("hunk old"), "{text}");
    assert!(text.contains("amount > 100"), "{text}");
    assert!(text.contains("amount > 50"), "{text}");
    assert!(text.contains("cond  modify"), "{text}");

    let toon = Command::new(env!("CARGO_BIN_EXE_alain"))
        .args(["changed", "--repo"])
        .arg(root)
        .args(["--format", "toon"])
        .output()
        .expect("alain changed toon");
    assert!(toon.status.success());
    let toon = String::from_utf8(toon.stdout).unwrap();
    assert!(toon.contains("condition_count"), "{toon}");
    assert!(toon.contains("conditions"), "{toon}");
    assert!(toon.contains("amount > 50"), "{toon}");

    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn cli_formats_json_toon_and_text() {
    let temp = fixture();
    let root = temp.path();
    let index = Command::new(env!("CARGO_BIN_EXE_alain"))
        .args(["index", "--repo"])
        .arg(root)
        .output()
        .expect("index");
    assert!(index.status.success());

    let run = |args: &[&str]| -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_alain"))
            .args(args)
            .args(["--repo"])
            .arg(root)
            .output()
            .expect("alain");
        assert!(
            output.status.success(),
            "alain {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };

    let json: serde_json::Value =
        serde_json::from_str(&run(&["search", "retryPayment", "--format", "json"])).unwrap();
    assert_eq!(json["mode"], "exact");

    let toon = run(&["search", "retryPayment", "--format", "toon"]);
    assert!(!toon.starts_with('{'), "TOON must not be JSON: {toon}");
    assert!(toon.contains("retryPayment"));

    let agent = run(&["search", "retryPayment", "--format", "agent"]);
    assert!(agent.contains("mode: exact"));

    let text = run(&["search", "retryPayment", "--format", "text"]);
    assert!(text.contains("search \"retryPayment\" · exact"));

    let shorthand: serde_json::Value =
        serde_json::from_str(&run(&["search", "retryPayment", "--json"])).unwrap();
    assert_eq!(shorthand["mode"], "exact");
}

#[test]
fn mcp_when_reads_condition_history_and_matches_cli() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "when@example.test"]);
    git(root, &["config", "user.name", "When Test"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/retry.ts"),
        "export function retry(amount: number) {\n  if (amount > 1) {\n    return 1;\n  } else {\n    return 0;\n  }\n}\n",
    )
    .unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base condition"]);
    fs::write(
        root.join("src/retry.ts"),
        "export function retry(amount: number) {\n  if (amount > 2) {\n    return 1;\n  } else {\n    return 0;\n  }\n}\n",
    )
    .unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "change condition"]);

    let history = Command::new(env!("CARGO_BIN_EXE_alain"))
        .args(["history", "index", "--repo"])
        .arg(root)
        .args(["--no-progress"])
        .output()
        .expect("alain history index");
    assert!(
        history.status.success(),
        "history index failed: {}",
        String::from_utf8_lossy(&history.stderr)
    );

    // Warm the incremental semantic cache so CLI and MCP observe the same
    // coverage/build metadata; the event content is what parity must preserve.
    let warm = Command::new(env!("CARGO_BIN_EXE_alain"))
        .args(["when", "amount > 2", "--repo"])
        .arg(root)
        .args([
            "--path",
            "src/retry.ts",
            "--no-progress",
            "--format",
            "json",
        ])
        .output()
        .expect("alain when warmup");
    assert!(
        warm.status.success(),
        "when warmup failed: {}",
        String::from_utf8_lossy(&warm.stderr)
    );

    let cli = Command::new(env!("CARGO_BIN_EXE_alain"))
        .args(["when", "amount > 2", "--repo"])
        .arg(root)
        .args([
            "--path",
            "src/retry.ts",
            "--no-progress",
            "--format",
            "json",
        ])
        .output()
        .expect("alain when");
    assert!(
        cli.status.success(),
        "when failed: {}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let cli_json: serde_json::Value = serde_json::from_slice(&cli.stdout).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_alain"))
        .args(["mcp", "serve", "--repo"])
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn mcp");
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut send = |message: serde_json::Value| {
        writeln!(stdin, "{}", serde_json::to_string(&message).unwrap()).unwrap();
        stdin.flush().unwrap();
    };
    send(serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}
    }));
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    send(serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {"name": "when", "arguments": {"query": "amount > 2", "path": "src/retry.ts", "limit": 100}}
    }));
    line.clear();
    stdout.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["result"]["isError"], false);
    let mcp_json: serde_json::Value =
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(cli_json, mcp_json);
    assert_eq!(mcp_json["kind"], "condition");
    assert_eq!(
        mcp_json["introductions"][0]["commit"]["subject"],
        "base condition"
    );

    let _ = child.kill();
    let _ = child.wait();
}
