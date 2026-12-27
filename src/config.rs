use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq)]
pub enum Transport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone)]
pub struct ServerSpec {
    pub name: String,
    pub transport: Result<Transport, String>,
}

#[derive(Deserialize)]
struct RawConfig {
    #[serde(rename = "mcpServers")]
    mcp_servers: BTreeMap<String, RawServer>,
}

#[derive(Deserialize)]
struct RawServer {
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    url: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    disabled: bool,
    #[serde(default = "default_enabled")]
    enabled: bool,
}

fn default_enabled() -> bool {
    true
}

pub fn load_from_path(path: &Path) -> Result<Vec<ServerSpec>, String> {
    let file =
        File::open(path).map_err(|e| format!("cannot open config '{}': {e}", path.display()))?;
    load_from_reader(BufReader::new(file))
}

pub fn load_from_reader<R: Read>(reader: R) -> Result<Vec<ServerSpec>, String> {
    let raw: RawConfig =
        serde_json::from_reader(reader).map_err(|e| format!("invalid MCP config JSON: {e}"))?;
    let mut specs = Vec::new();
    for (name, entry) in raw.mcp_servers {
        if entry.disabled || !entry.enabled {
            continue;
        }
        let transport = match (entry.command, entry.url) {
            (Some(command), None) if !command.trim().is_empty() => Ok(Transport::Stdio {
                command,
                args: entry.args,
                env: entry.env,
            }),
            (None, Some(url)) if !url.trim().is_empty() => Ok(Transport::Http {
                url,
                headers: entry.headers,
            }),
            (Some(_), Some(_)) => {
                Err("ambiguous server entry: has both 'command' and 'url'".to_string())
            }
            (Some(_), None) => Err("'command' must not be empty".to_string()),
            (None, Some(_)) => Err("'url' must not be empty".to_string()),
            (None, None) => {
                Err("server entry needs either 'command' (stdio) or 'url' (HTTP)".to_string())
            }
        };
        specs.push(ServerSpec { name, transport });
    }
    if specs.is_empty() {
        return Err("config has no enabled servers in 'mcpServers'".to_string());
    }
    Ok(specs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stdio_with_args_and_env() {
        let input = r#"{
            "mcpServers": {
                "local": {
                    "command": "npx",
                    "args": ["-y", "@example/server"],
                    "env": {"API_KEY": "secret"}
                }
            }
        }"#;
        let specs = load_from_reader(input.as_bytes()).unwrap();
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].name, "local");
        match specs[0].transport.as_ref().unwrap() {
            Transport::Stdio { command, args, env } => {
                assert_eq!(command, "npx");
                assert_eq!(args, &vec!["-y", "@example/server"]);
                assert_eq!(env.get("API_KEY").map(String::as_str), Some("secret"));
            }
            _ => panic!("expected stdio transport"),
        }
    }

    #[test]
    fn parses_http_with_headers_and_skips_disabled() {
        let input = r#"{
            "mcpServers": {
                "remote": {
                    "url": "https://example.com/mcp",
                    "headers": {"Authorization": "Bearer token"}
                },
                "off": {"command": "ignored", "enabled": false}
            }
        }"#;
        let specs = load_from_reader(input.as_bytes()).unwrap();
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].name, "remote");
        match specs[0].transport.as_ref().unwrap() {
            Transport::Http { url, headers } => {
                assert_eq!(url, "https://example.com/mcp");
                assert_eq!(
                    headers.get("Authorization").map(String::as_str),
                    Some("Bearer token")
                );
            }
            _ => panic!("expected http transport"),
        }
    }

    #[test]
    fn rejects_malformed_json() {
        let err = load_from_reader("{not json".as_bytes()).unwrap_err();
        assert!(err.contains("invalid MCP config JSON"), "{err}");
    }

    #[test]
    fn rejects_missing_mcp_servers_key() {
        let err = load_from_reader(r#"{"servers": {}}"#.as_bytes()).unwrap_err();
        assert!(err.contains("invalid MCP config JSON"), "{err}");
    }

    #[test]
    fn flags_entries_with_both_or_neither_transport() {
        let input = r#"{
            "mcpServers": {
                "both": {"command": "foo", "url": "https://example.com"},
                "neither": {"args": ["-y"]}
            }
        }"#;
        let specs = load_from_reader(input.as_bytes()).unwrap();
        assert!(specs.iter().all(|s| s.transport.is_err()));
        assert!(specs[0]
            .transport
            .as_ref()
            .unwrap_err()
            .contains("ambiguous"));
        assert!(specs[1]
            .transport
            .as_ref()
            .unwrap_err()
            .contains("'command' (stdio) or 'url'"));
    }
}
