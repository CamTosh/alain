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
    let index = Command::new(env!("CARGO_BIN_EXE_ocell"))
        .args(["index", "--repo"])
        .arg(root)
        .output()
        .expect("ocell index");
    assert!(
        index.status.success(),
        "index failed: {}",
        String::from_utf8_lossy(&index.stderr)
    );

    let mut child = Command::new(env!("CARGO_BIN_EXE_ocell"))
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
    assert_eq!(initialized["result"]["serverInfo"]["name"], "ocell");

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
    for expected in ["context", "search", "refs", "changed", "impact", "explain"] {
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

    let _ = child.kill();
    let _ = child.wait();
}
