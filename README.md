# mcp-token-diff

Measure how many context tokens your MCP servers add to a session **before your agent reasons a single step**.

A single MCP server exposing 100+ tools can burn ~15,000 tokens on tool definitions alone — and an always-on setup with several servers can quietly eat a double-digit percentage of a 200k context window before the user asks anything.

Further reading on the problem:
- [State of MCP Servers 2026](https://vibedna.ai/blog/state-of-mcp-servers-2026)
- [Is MCP Dead in 2026? Why Enterprises Still Need MCP](https://tyk.io/learning-center/is-mcp-dead-in-2026-why-enterprises-still-need-mcp/)

---

## Real output

Measured on a real machine against two live MCP servers (`myinvestor` over Streamable HTTP, `yahoo-finance` over stdio):

```text
$ cargo run --quiet -- /tmp/mcp-real.json --budget 200000
Budget: 200000 tokens | Mode: heuristic (~4 chars/token)
SERVER                 TOOLS   RES/P   DEF TOKENS  AVG/TOOL    % BUDGET   NOTES
------------------------------------------------------------------------------------------------------------
myinvestor             12      1/0     28108       2335.0      14.05%     9 long tool description(s) >400 chars
yahoo-finance          21      0/0     2149        102.3       1.07%      19 parameter description(s) repeated across 3+ tools
------------------------------------------------------------------------------------------------------------
TOTAL: 30257 definition tokens (tools + resources + prompts) across 33 tools = 15.13% of 200000 budget
```

And with `--exact` (`cl100k_base` tiktoken tokenizer):

```text
$ cargo run --quiet -- /tmp/mcp-real.json --exact
Budget: 200000 tokens | Mode: exact (cl100k_base)
SERVER                 TOOLS   RES/P   DEF TOKENS  AVG/TOOL    % BUDGET   NOTES
------------------------------------------------------------------------------------------------------------
myinvestor             12      1/0     29558       2455.2      14.78%     9 long tool description(s) >400 chars
yahoo-finance          21      0/0     1778        84.7        0.89%      19 parameter description(s) repeated across 3+ tools
------------------------------------------------------------------------------------------------------------
TOTAL: 31336 definition tokens (tools + resources + prompts) across 33 tools = 15.67% of 200000 budget
```

12 tools cost more than 12× the definitions of 21 tools on `myinvestor` — mostly because of very long tool descriptions.

---

## Install

```bash
cargo install --path .
```

Or run without installing:

```bash
cargo run --release -- path/to/mcp.json
```

## Usage

Point it at any JSON config with an `mcpServers` object (the format used by Claude Code, Cursor, Codex and Hermes), or pipe JSON via stdin:

```bash
mcp-token-diff ~/.claude.json
mcp-token-diff ./mcp.json --sort tools --budget 128000
cat ./mcp.json | mcp-token-diff --json
mcp-token-diff ./mcp.json --only github --only postgres
mcp-token-diff ./mcp.json --exact
```

Supported server entries:
- **stdio**: `{"command": "npx", "args": [...], "env": {...}}`
- **Streamable HTTP**: `{"url": "https://example.com/mcp", "headers": {...}}`

Disabled entries (`"enabled": false` or `"disabled": true`) are skipped.

| Flag | Default | Description |
| --- | --- | --- |
| `--budget <N>` | `200000` | Context token budget used for `% BUDGET` |
| `--exact` | off | Use `cl100k_base` tiktoken tokenizer instead of the heuristic |
| `--json` | off | Machine-readable JSON (includes `failed_servers` and per-server `error`) |
| `--only <SERVER>` | all | Filter to specific server names (repeatable) |
| `--sort tokens\|tools\|name` | `tokens` | Sort rows by token cost, tool count, or name |
| `--timeout <SECS>` | `30` | Per-request timeout |

Exit codes: `0` all measured servers succeeded · `1` at least one server failed (the reason is printed per server, and successful ones still report) · `2` config could not be read/parsed or `--only` matched nothing.

### `--help`

Run `mcp-token-diff --help` for the full CLI reference; both `--help` and this README document the `~4 chars/token` heuristic and `--exact` mode.

---

## How tokens are measured

1. **What is counted:** `mcp-token-diff` runs the MCP handshake (`initialize` → `notifications/initialized`) and fetches `tools/list` (following `nextCursor` pagination up to 20 pages). If the server advertises `resources` or `prompts` in `capabilities`, it also calls `resources/list` and `prompts/list`. `RES/P` shows resource/prompt counts; `AVG/TOOL` averages tool-definition tokens per tool, and `DEF TOKENS` sums tools + resources + prompts JSON.
2. **Default heuristic (`~4 chars/token`):** each definition is serialized to compact JSON and counted as `ceil(characters / 4)`. Fast, deterministic, zero network calls, and within ~10–20% of real token counts on typical English tool schemas. Characters (Unicode scalar values), not bytes, are counted.
3. **`--exact` mode:** serializes the same definitions and tokenizes them with `tiktoken-rs`'s `cl100k_base` encoding. This matches OpenAI's GPT-4o/older tokenizer family; **other vendors' models (Claude, Gemini, Llama) use their own tokenizers**, so exact counts on those models will differ somewhat.

**What this does NOT measure:**
- System prompts, conversation history, tool-call results, or user messages.
- Client-side tool-schema wrapping or re-serialization (some clients wrap or deduplicate schemas before sending to the model, so the real on-the-wire count may be slightly lower or higher).
- Non-`tools/list` server prompt injections (e.g., `instructions` from `initialize` result, resource templates via `resources/templates/list`, or dynamic sampling).

### Expensive-pattern warnings (`NOTES`)

One line per server flags:
- tool descriptions longer than 400 characters,
- input schemas nested to depth 6 or more,
- parameter descriptions (>30 chars) repeated verbatim across 3 or more tools.

---

## Architecture (in 5 lines)

1. `src/config.rs` parses `mcpServers` into typed `Transport` entries (`Stdio` or `Http`) and flags invalid/ambiguous entries.
2. `src/mcp.rs` implements a small blocking JSON-RPC 2.0 `Session` trait with two transports: stdio (newline-delimited JSON over child stdin/stdout with a reader thread and timeout channel) and Streamable HTTP (`ureq`, `Mcp-Session-Id` tracking, JSON or SSE responses).
3. Both transports run the same handshake + `tools/list` / `resources/list` / `prompts/list` logic, cleanly terminating spawned child processes on drop.
4. `src/tokens.rs` serializes definitions and scores them with `ceil(chars/4)` or `tiktoken-rs` (`cl100k_base`), then computes schema/description warnings.
5. `src/report.rs` and `src/main.rs` render the table or `--json` output and set exit code `1` if any server failed.

No telemetry, no analytics, and the test suite makes zero external network calls (local fixtures only).

---

## Development

Requires Python 3 only to run the stdio fixture in `tests/cli.rs` (the fixture server itself is spawned via `python3`).

```bash
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

## Roadmap

- Support `resources/templates/list` and `initialize.instructions` accounting.
- Legacy HTTP+SSE transport (2024-11-05 separate `/sse` endpoint) alongside Streamable HTTP.
- Diff mode comparing two config snapshots (`before` vs `after` adding/removing servers) to show net token delta.

## Resumen en español

`mcp-token-diff` mide cuántos tokens de contexto consumen las definiciones de tus servidores MCP antes de que el agente empiece a razonar. Lee un JSON con `mcpServers` (formato de Claude Code, Cursor, Codex y Hermes), conecta por stdio o HTTP Streamable, ejecuta el handshake MCP y lista herramientas, recursos y prompts.

Por defecto estima tokens con la heurística documentada de ~4 caracteres por token (y `--exact` usa el tokenizer real `cl100k_base`), muestra tokens totales, media por herramienta y % de presupuesto (`--budget`, 200.000 por defecto), señala descripciones largas, schemas muy anidados o descripciones repetidas, y devuelve código de salida `1` si algún servidor falla. Instalación: `cargo install --path .`. Licencia MIT.

## License

MIT — see [LICENSE](LICENSE).
