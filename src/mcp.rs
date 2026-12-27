use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};

use crate::config::{ServerSpec, Transport};
use crate::tokens::{analyze_warnings, serialized_tokens};

const PROTOCOL_VERSION: &str = "2024-11-05";
const MAX_PAGES: usize = 20;

#[derive(Debug, Clone, Serialize)]
pub struct ServerReport {
    pub server: String,
    pub ok: bool,
    pub transport: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub tool_count: usize,
    pub resource_count: usize,
    pub prompt_count: usize,
    pub tools_tokens: usize,
    pub resources_tokens: usize,
    pub prompts_tokens: usize,
    pub total_tokens: usize,
    pub avg_tokens_per_tool: f64,
    pub budget_pct: f64,
    pub warnings: Vec<String>,
}

impl ServerReport {
    pub fn failure(name: &str, transport: &str, message: String) -> Self {
        Self {
            server: name.to_string(),
            ok: false,
            transport: transport.to_string(),
            error: Some(message),
            tool_count: 0,
            resource_count: 0,
            prompt_count: 0,
            tools_tokens: 0,
            resources_tokens: 0,
            prompts_tokens: 0,
            total_tokens: 0,
            avg_tokens_per_tool: 0.0,
            budget_pct: 0.0,
            warnings: Vec::new(),
        }
    }
}

fn finalize(name: &str, transport: &str, res: Result<ServerReport, String>) -> ServerReport {
    match res {
        Ok(mut r) => {
            r.server = name.to_string();
            r.transport = transport.to_string();
            r
        }
        Err(e) => ServerReport::failure(name, transport, e),
    }
}

fn error_message(err: &Value) -> String {
    let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
    let msg = err
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("unknown JSON-RPC error");
    format!("JSON-RPC error {code}: {msg}")
}

pub fn probe_server(
    spec: &ServerSpec,
    exact: bool,
    timeout: Duration,
    budget: u64,
) -> ServerReport {
    let transport_label = match &spec.transport {
        Ok(Transport::Stdio { .. }) => "stdio",
        Ok(Transport::Http { .. }) => "http",
        Err(_) => "invalid",
    };
    match &spec.transport {
        Err(e) => ServerReport::failure(&spec.name, transport_label, e.clone()),
        Ok(Transport::Stdio { command, args, env }) => {
            match StdioSession::connect(command, args, env) {
                Ok(mut session) => finalize(
                    &spec.name,
                    transport_label,
                    run_session(&mut session, exact, budget, timeout),
                ),
                Err(e) => ServerReport::failure(&spec.name, transport_label, e),
            }
        }
        Ok(Transport::Http { url, headers }) => {
            let mut session = HttpSession::new(url, headers, timeout);
            finalize(
                &spec.name,
                transport_label,
                run_session(&mut session, exact, budget, timeout),
            )
        }
    }
}

trait Session {
    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String>;
    fn notify(&mut self, method: &str, params: Value) -> Result<(), String>;
}

fn run_session<S: Session>(
    session: &mut S,
    exact: bool,
    budget: u64,
    timeout: Duration,
) -> Result<ServerReport, String> {
    let init = session.request(
        "initialize",
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "mcp-token-diff", "version": "0.1.0"}
        }),
        timeout,
    )?;
    session.notify("notifications/initialized", json!({}))?;

    let tools = list_all(session, "tools/list", "tools", timeout)?;
    let caps = init.get("capabilities");
    let has_resources = caps.is_some_and(|c| c.get("resources").is_some());
    let has_prompts = caps.is_some_and(|c| c.get("prompts").is_some());

    let resources = if has_resources {
        list_all(session, "resources/list", "resources", timeout)?
    } else {
        Vec::new()
    };
    let prompts = if has_prompts {
        list_all(session, "prompts/list", "prompts", timeout)?
    } else {
        Vec::new()
    };

    let tools_tokens = serialized_tokens(tools.iter(), exact);
    let resources_tokens = serialized_tokens(resources.iter(), exact);
    let prompts_tokens = serialized_tokens(prompts.iter(), exact);
    let total_tokens = tools_tokens + resources_tokens + prompts_tokens;
    let tool_count = tools.len();
    let avg_tokens_per_tool = if tool_count == 0 {
        0.0
    } else {
        (tools_tokens as f64) / (tool_count as f64)
    };
    let budget_pct = if budget == 0 {
        0.0
    } else {
        (total_tokens as f64) * 100.0 / (budget as f64)
    };

    Ok(ServerReport {
        server: String::new(), // filled by finalize()
        ok: true,
        transport: String::new(),
        error: None,
        tool_count,
        resource_count: resources.len(),
        prompt_count: prompts.len(),
        tools_tokens,
        resources_tokens,
        prompts_tokens,
        total_tokens,
        avg_tokens_per_tool,
        budget_pct,
        warnings: analyze_warnings(&tools),
    })
}

fn list_all<S: Session>(
    session: &mut S,
    method: &str,
    key: &str,
    timeout: Duration,
) -> Result<Vec<Value>, String> {
    let mut items = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut params = json!({});
        if let Some(c) = &cursor {
            params["cursor"] = json!(c);
        }
        let result = session.request(method, params, timeout)?;
        let page = result
            .get(key)
            .and_then(Value::as_array)
            .ok_or_else(|| format!("'{method}' response missing '{key}' array"))?;
        items.extend(page.iter().cloned());
        cursor = result
            .get("nextCursor")
            .and_then(Value::as_str)
            .map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    Ok(items)
}

// ---------------------------------------------------------------------------
// stdio (newline-delimited JSON-RPC 2.0)
// ---------------------------------------------------------------------------

struct StdioSession {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<String>,
    stderr_tail: std::sync::Arc<std::sync::Mutex<String>>,
    next_id: u64,
}

impl StdioSession {
    fn connect(
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        let mut child = Command::new(command)
            .args(args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to spawn '{command}': {e}"))?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "could not capture child stdout".to_string())?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "could not capture child stdin".to_string())?;
        let stderr = child.stderr.take();

        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(l) => {
                        if tx.send(l).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        let stderr_tail = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        if let Some(err_pipe) = stderr {
            let tail = std::sync::Arc::clone(&stderr_tail);
            thread::spawn(move || {
                use std::io::Read;
                let mut reader = BufReader::new(err_pipe);
                let mut buf = [0u8; 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Ok(mut guard) = tail.lock() {
                                guard.push_str(&String::from_utf8_lossy(&buf[..n]));
                                if guard.len() > 2048 {
                                    let start = guard.len() - 2048;
                                    *guard = guard[start..].to_string();
                                }
                            }
                        }
                    }
                }
            });
        }

        Ok(Self {
            child,
            stdin,
            rx,
            stderr_tail,
            next_id: 1,
        })
    }

    fn stderr_hint(&self) -> String {
        let hint = self
            .stderr_tail
            .lock()
            .ok()
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if hint.is_empty() {
            String::new()
        } else {
            format!(" (stderr: {hint})")
        }
    }
}

impl Session for StdioSession {
    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.stdin, "{payload}")
            .and_then(|_| self.stdin.flush())
            .map_err(|e| format!("failed writing to server stdin: {e}"))?;

        let deadline = std::time::Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            match self.rx.recv_timeout(remaining) {
                Ok(line) => {
                    if line.trim().is_empty() {
                        continue;
                    }
                    let value: Value = match serde_json::from_str(&line) {
                        Ok(v) => v,
                        Err(_) => continue, // ignore non-JSON log lines on stdout
                    };
                    if value.get("id").and_then(Value::as_u64) != Some(id) {
                        continue;
                    }
                    if let Some(err) = value.get("error") {
                        return Err(format!("'{method}' failed: {}", error_message(err)));
                    }
                    return Ok(value.get("result").cloned().unwrap_or(Value::Null));
                }
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!(
                        "timed out after {}s waiting for '{method}' response{}",
                        timeout.as_secs(),
                        self.stderr_hint()
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!(
                        "server closed stdout (process exited?) during '{method}'{}",
                        self.stderr_hint()
                    ));
                }
            }
        }
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        let payload = json!({"jsonrpc": "2.0", "method": method, "params": params});
        writeln!(self.stdin, "{payload}")
            .and_then(|_| self.stdin.flush())
            .map_err(|e| format!("failed writing notification '{method}': {e}"))
    }
}

impl Drop for StdioSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ---------------------------------------------------------------------------
// Streamable HTTP
// ---------------------------------------------------------------------------

struct HttpSession {
    url: String,
    headers: BTreeMap<String, String>,
    agent: ureq::Agent,
    session_id: Option<String>,
    protocol_version: Option<String>,
    next_id: u64,
}

impl HttpSession {
    fn new(url: &str, headers: &BTreeMap<String, String>, timeout: Duration) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout(timeout)
            .redirects(5)
            .build();
        Self {
            url: url.to_string(),
            headers: headers.clone(),
            agent,
            session_id: None,
            protocol_version: None,
            next_id: 1,
        }
    }

    fn send(
        &mut self,
        body: &Value,
        expect_response: bool,
        timeout: Duration,
    ) -> Result<Value, String> {
        let mut req = self
            .agent
            .post(&self.url)
            .set("Content-Type", "application/json")
            .set("Accept", "application/json, text/event-stream");
        for (k, v) in &self.headers {
            req = req.set(k, v);
        }
        if let Some(sid) = &self.session_id {
            req = req.set("Mcp-Session-Id", sid);
        }
        if let Some(pv) = &self.protocol_version {
            req = req.set("MCP-Protocol-Version", pv);
        }
        req = req.timeout(timeout);

        let body_text = serde_json::to_string(body).unwrap_or_default();
        let resp = req.send_string(&body_text).map_err(|e| match e {
            ureq::Error::Status(code, response) => {
                let detail = response.into_string().unwrap_or_default();
                let snippet: String = detail.chars().take(200).collect();
                format!("HTTP {code} from server: {snippet}")
            }
            ureq::Error::Transport(t) => format!("HTTP transport error: {t}"),
        })?;

        if let Some(sid) = resp.header("mcp-session-id") {
            self.session_id = Some(sid.to_string());
        }
        if !expect_response {
            return Ok(Value::Null);
        }
        if resp.status() == 202 || resp.status() == 204 {
            return Err("server returned no response body for request".to_string());
        }

        let content_type = resp.header("content-type").unwrap_or("").to_lowercase();
        let text = resp
            .into_string()
            .map_err(|e| format!("failed reading HTTP body: {e}"))?;
        let id = body.get("id").and_then(Value::as_u64).unwrap_or(0);

        if content_type.contains("text/event-stream") {
            return parse_sse_for_id(&text, id);
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| format!("invalid JSON in HTTP response: {e}"))?;
        Ok(value)
    }
}

fn parse_sse_for_id(text: &str, id: u64) -> Result<Value, String> {
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(data) = trimmed.strip_prefix("data:") {
            if let Ok(v) = serde_json::from_str::<Value>(data.trim()) {
                if v.get("id").and_then(Value::as_u64) == Some(id) {
                    return Ok(v);
                }
            }
        }
    }
    Err(format!(
        "no SSE message found with matching request id {id}"
    ))
}

impl Session for HttpSession {
    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let value = self.send(&payload, true, timeout)?;
        if method == "initialize" {
            if let Some(pv) = value
                .get("result")
                .and_then(|r| r.get("protocolVersion"))
                .and_then(Value::as_str)
            {
                self.protocol_version = Some(pv.to_string());
            }
        }
        if let Some(err) = value.get("error") {
            return Err(format!("'{method}' failed: {}", error_message(err)));
        }
        Ok(value.get("result").cloned().unwrap_or(Value::Null))
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        let payload = json!({"jsonrpc": "2.0", "method": method, "params": params});
        self.send(&payload, false, Duration::from_secs(10))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn parses_sse_matching_id_and_skips_notifications() {
        let sse = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\",\"params\":{}}\n\ndata: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{\"tools\":[]}}\n\n";
        let v = parse_sse_for_id(sse, 7).unwrap();
        assert_eq!(v["id"], 7);
        assert!(parse_sse_for_id(sse, 99).is_err());
    }

    #[test]
    fn http_streamable_session_over_local_tcp() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let counter = Arc::new(AtomicUsize::new(0));
        let hits = Arc::clone(&counter);

        let handle = thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = vec![0u8; 8192];
                let mut read = 0;
                loop {
                    let n = stream.read(&mut buf[read..]).unwrap();
                    read += n;
                    let text = String::from_utf8_lossy(&buf[..read]).to_string();
                    if let Some(pos) = text.find("\r\n\r\n") {
                        let headers = &text[..pos];
                        let content_len = headers
                            .lines()
                            .find(|l| l.to_lowercase().starts_with("content-length:"))
                            .and_then(|l| l.split(':').nth(1))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if read >= pos + 4 + content_len {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&buf[..read]).to_string();
                let body_str = text.split("\r\n\r\n").nth(1).unwrap_or("");
                let req: Value = serde_json::from_str(body_str).unwrap();
                let idx = hits.fetch_add(1, Ordering::SeqCst);
                let (extra_hdr, body) = if req.get("id").is_none() {
                    ("Content-Length: 0\r\n".to_string(), String::new())
                } else {
                    let id = req["id"].as_u64().unwrap();
                    let method = req["method"].as_str().unwrap();
                    let result = match method {
                        "initialize" => json!({
                            "protocolVersion": "2024-11-05",
                            "capabilities": {"tools": {}},
                            "serverInfo": {"name": "fake-http", "version": "1"}
                        }),
                        "tools/list" => {
                            json!({"tools": [{"name": "ping", "description": "Ping tool", "inputSchema": {"type": "object"}}]})
                        }
                        _ => json!({}),
                    };
                    let b = json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string();
                    if idx % 2 == 0 {
                        (format!("Content-Type: text/event-stream\r\nContent-Length: {}\r\nMcp-Session-Id: sess-1\r\n", b.len() + 6), format!("data: {b}\n\n"))
                    } else {
                        (format!("Content-Type: application/json\r\nContent-Length: {}\r\nMcp-Session-Id: sess-1\r\n", b.len()), b)
                    }
                };
                let status_prefix = if body.is_empty() {
                    "HTTP/1.1 202 Accepted"
                } else {
                    "HTTP/1.1 200 OK"
                };
                let response =
                    format!("{status_prefix}\r\n{extra_hdr}Connection: close\r\n\r\n{body}");
                stream.write_all(response.as_bytes()).unwrap();
            }
        });

        let mut session = HttpSession::new(
            &format!("http://{addr}/mcp"),
            &BTreeMap::new(),
            Duration::from_secs(5),
        );
        let report = run_session(&mut session, false, 200_000, Duration::from_secs(5)).unwrap();
        assert_eq!(report.tool_count, 1);
        assert_eq!(report.tools_tokens, serialized_tokens(
            [json!({"name": "ping", "description": "Ping tool", "inputSchema": {"type": "object"}})].iter(), false));
        handle.join().unwrap();
    }
}
