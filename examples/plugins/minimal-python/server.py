# A whole NextEDA Python plugin in one file, zero third-party dependencies:
# speaks MCP JSON-RPC 2.0 on stdin and stdout; write logs to sys.stderr only.
import csv
import json
import re
import sys

TOOLS = [
    {
        "name": "bom_count",
        "title": "数 BOM 里有几颗料",
        "description": "Count the lines and parts of a BOM CSV that has a Designator column.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Absolute path of the BOM CSV"}
            },
            "required": ["path"],
            "additionalProperties": False,
        },
        "annotations": {"readOnlyHint": True},
    }
]


def bom_count(path: str) -> dict:
    with open(path, "r", encoding="utf-8", newline="") as f:
        rows = [row for row in csv.reader(f) if any(cell.strip() for cell in row)]
    if not rows:
        raise ValueError("BOM CSV is empty")
    header = [col.strip().lower() for col in rows[0]]
    if "designator" not in header:
        raise ValueError("the first row has no Designator column")
    col = header.index("designator")
    data_rows = rows[1:]
    parts = []
    for row in data_rows:
        cell = row[col] if col < len(row) else ""
        parts.extend(tok for tok in re.split(r"[\s;]+", cell.strip()) if tok)
    return {"lines": len(data_rows), "parts": len(parts)}


def answer(method: str, params: dict):
    if method == "initialize":
        return {
            "protocolVersion": params.get("protocolVersion", "2025-11-25"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "bom-count-py", "version": "0.1.0"},
        }
    if method == "ping":
        return {}
    if method == "tools/list":
        return {"tools": TOOLS}
    if method == "tools/call":
        name = params.get("name")
        args = params.get("arguments") or {}
        if name != "bom_count":
            return {
                "content": [{"type": "text", "text": f"unknown tool {name}"}],
                "isError": True,
            }
        try:
            result = bom_count(args["path"])
            return {
                "content": [{"type": "text", "text": json.dumps(result)}],
                "structuredContent": result,
            }
        except Exception as exc:
            return {"content": [{"type": "text", "text": str(exc)}], "isError": True}
    return None


def main() -> None:
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        if "id" not in msg:
            continue
        result = answer(msg.get("method", ""), msg.get("params") or {})
        if result is not None:
            reply = {"jsonrpc": "2.0", "id": msg["id"], "result": result}
        else:
            reply = {
                "jsonrpc": "2.0",
                "id": msg["id"],
                "error": {
                    "code": -32601,
                    "message": f"unknown method {msg.get('method')}",
                },
            }
        sys.stdout.write(json.dumps(reply) + "\n")
        sys.stdout.flush()


if __name__ == "__main__":
    main()
