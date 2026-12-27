use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;
use tempfile::TempDir;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_mcp-token-diff"))
}

fn fixture_config(extra_servers: &str) -> String {
    let fixture = format!("{}/tests/fixtures/fake_mcp.py", env!("CARGO_MANIFEST_DIR"));
    format!(
        r#"{{
            "mcpServers": {{
                "fixture": {{
                    "command": "python3",
                    "args": ["{fixture}"]
                }}{extra_servers}
            }}
        }}"#
    )
}

#[test]
fn stdio_fixture_full_handshake_and_lists() {
    let dir = TempDir::new().unwrap();
    let cfg_path = dir.path().join("mcp.json");
    std::fs::write(&cfg_path, fixture_config("")).unwrap();

    let out = bin().arg(&cfg_path).arg("--json").output().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let servers = v["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 1);
    let s = &servers[0];
    assert_eq!(s["server"], "fixture");
    assert_eq!(s["ok"], true);
    assert_eq!(s["tool_count"], 2);
    assert_eq!(s["resource_count"], 1);
    assert_eq!(s["prompt_count"], 1);
    assert!(s["tools_tokens"].as_u64().unwrap() > 50);
    assert!(s["total_tokens"].as_u64().unwrap() > s["tools_tokens"].as_u64().unwrap());
}

#[test]
fn text_table_output_and_flags_work() {
    let dir = TempDir::new().unwrap();
    let cfg_path = dir.path().join("mcp.json");
    std::fs::write(&cfg_path, fixture_config("")).unwrap();

    let out = bin()
        .arg(&cfg_path)
        .arg("--only")
        .arg("fixture")
        .arg("--sort")
        .arg("name")
        .arg("--budget")
        .arg("1000")
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("fixture"));
    assert!(stdout.contains("Budget: 1000 tokens"));
    assert!(stdout.contains("0.00%") || stdout.contains("% BUDGET"));
}

#[test]
fn stdin_config_and_exact_tokenizer_work() {
    let mut child = bin()
        .args(["--json", "--exact"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(fixture_config("").as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["servers"][0]["ok"], true);
    assert!(v["servers"][0]["tools_tokens"].as_u64().unwrap() > 0);
}

#[test]
fn failing_servers_exit_1_with_reason_per_server() {
    let fixture = format!("{}/tests/fixtures/fake_mcp.py", env!("CARGO_MANIFEST_DIR"));
    let cfg = format!(
        r#"{{
            "mcpServers": {{
                "good": {{"command": "python3", "args": ["{fixture}"]}},
                "not-start": {{"command": "/definitely/not/a/real/binary-xyz"}},
                "rpc-error": {{"command": "python3", "args": ["{fixture}", "--error"]}}
            }}
        }}"#
    );
    let dir = TempDir::new().unwrap();
    let cfg_path = dir.path().join("mixed.json");
    std::fs::write(&cfg_path, cfg).unwrap();

    let out = bin().arg(&cfg_path).arg("--json").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let servers = v["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 3);
    let by_name = |n: &str| {
        servers
            .iter()
            .find(|s| s["server"] == n)
            .unwrap_or_else(|| panic!("missing {n} in {servers:?}"))
    };
    assert_eq!(by_name("good")["ok"], true);
    assert_eq!(by_name("not-start")["ok"], false);
    assert!(by_name("not-start")["error"]
        .as_str()
        .unwrap()
        .contains("failed to spawn"));
    assert_eq!(by_name("rpc-error")["ok"], false);
    assert!(by_name("rpc-error")["error"]
        .as_str()
        .unwrap()
        .contains("internal fixture failure"));
}

#[test]
fn malformed_config_exits_2() {
    let dir = TempDir::new().unwrap();
    let cfg_path = dir.path().join("bad.json");
    std::fs::write(&cfg_path, "{broken").unwrap();
    let out = bin().arg(&cfg_path).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid MCP config JSON"));
}
