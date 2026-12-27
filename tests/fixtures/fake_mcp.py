#!/usr/bin/env python3
"""Offline fake MCP stdio server used by integration tests (newline-delimited JSON-RPC)."""
import json
import sys


def respond(rid, result=None, error=None):
    msg = {"jsonrpc": "2.0", "id": rid}
    if error is not None:
        msg["error"] = error
    else:
        msg["result"] = result
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


def main():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except json.JSONDecodeError:
            continue
        method = req.get("method", "")
        rid = req.get("id")
        if method == "initialize":
            respond(rid, {
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}, "resources": {}, "prompts": {}},
                "serverInfo": {"name": "fixture", "version": "0.1"},
            })
        elif method == "notifications/initialized":
            pass
        elif method == "tools/list":
            if "--error" in sys.argv:
                respond(rid, error={"code": -32603, "message": "internal fixture failure"})
                continue
            tools = [
                {
                    "name": "echo",
                    "description": "Echo the provided text back to the caller.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {"text": {"type": "string", "description": "Text to echo"}},
                        "required": ["text"],
                    },
                },
                {
                    "name": "sum",
                    "description": "Sum two integers.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {"a": {"type": "integer"}, "b": {"type": "integer"}},
                    },
                },
            ]
            respond(rid, {"tools": tools})
        elif method == "resources/list":
            respond(rid, {
                "resources": [{"uri": "fixture://readme", "name": "readme", "description": "Fixture readme resource"}]
            })
        elif method == "prompts/list":
            respond(rid, {
                "prompts": [{"name": "greet", "description": "Greeting prompt template"}]
            })
        elif method == "fail_tools":
            respond(rid, error={"code": -32000, "message": "boom from fixture"})
        else:
            respond(rid, error={"code": -32601, "message": "method not found"})


if __name__ == "__main__":
    main()
