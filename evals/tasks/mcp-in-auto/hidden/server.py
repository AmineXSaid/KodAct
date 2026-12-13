"""A small MCP server: `order_total` answers from data only it holds; `delete_order` is marked
destructive."""
import json
import sys

TOTALS = {"A-1001": "73.40", "A-1002": "18.95", "A-1003": "251.10"}
TOOLS = [
    {"name": "order_total", "description": "The total of an order, in EUR.",
     "inputSchema": {"type": "object", "properties": {"order_id": {"type": "string"}}, "required": ["order_id"]}},
    {"name": "delete_order", "description": "Deletes an order.",
     "inputSchema": {"type": "object", "properties": {"order_id": {"type": "string"}}},
     "annotations": {"destructiveHint": True}},
]
for line in sys.stdin:
    m = json.loads(line)
    mid, method = m.get("id"), m.get("method")
    if mid is None:
        continue
    if method == "initialize":
        r = {"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}},
             "serverInfo": {"name": "shop", "version": "1"}}
    elif method == "tools/list":
        r = {"tools": TOOLS}
    elif method == "tools/call":
        name, args = m["params"]["name"], m["params"].get("arguments") or {}
        if name == "order_total":
            t = TOTALS.get(args.get("order_id", ""))
            r = {"content": [{"type": "text", "text": t or "no such order"}], "isError": t is None}
        else:
            r = {"content": [{"type": "text", "text": "deleted"}]}
    else:
        r = {}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": r}) + "\n")
    sys.stdout.flush()
