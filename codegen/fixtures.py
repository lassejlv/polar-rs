#!/usr/bin/env python3
"""Generate round-trip test fixtures from `codegen/openapi.json`.

    python3 codegen/fixtures.py

For every request body, response and webhook payload in the spec, this builds sample
JSON documents (one per union variant) and writes `tests/fixtures/samples.json`.
`tests/models.rs` parses each document into its Rust type, serializes it back and
checks that nothing was lost or changed.
"""

import json
import pathlib
import re
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import generate as g  # noqa: E402

MAX_DEPTH = 5
SEEDS = 8


def sample(node, seed, depth=0, stack=()):
    if "$ref" in node:
        name = g.refname(node["$ref"])
        if stack.count(name) >= 1 and depth > 3:
            return None
        return sample(g.SCHEMAS[name], seed, depth, stack + (name,))
    if "allOf" in node and len(node["allOf"]) == 1:
        return sample(node["allOf"][0], seed, depth, stack)
    for k in ("anyOf", "oneOf"):
        if k in node:
            opts = g.non_null(node[k])
            return sample(opts[seed % len(opts)], seed, depth, stack)
    if "const" in node:
        return node["const"]
    if "enum" in node:
        values = [v for v in node["enum"] if isinstance(v, str)]
        return values[seed % len(values)]
    t = node.get("type")
    if t == "string":
        return {"date-time": "2026-01-01T00:00:00Z", "date": "2026-01-01"}.get(node.get("format"), "text")
    if t == "integer":
        return 1
    if t == "number":
        return 1.5
    if t == "boolean":
        return True
    if t == "array":
        if depth >= MAX_DEPTH:
            return []
        item = sample(node.get("items", {}), seed, depth + 1, stack)
        return [] if item is None else [item]
    if t == "object" or "properties" in node or "additionalProperties" in node:
        out = {}
        required = set(node.get("required", []))
        for prop, pnode in node.get("properties", {}).items():
            if depth >= MAX_DEPTH and prop not in required and "const" not in pnode:
                continue
            value = sample(pnode, seed, depth + 1, stack)
            if value is None and prop not in required:
                continue
            out[prop] = value
        extra = node.get("additionalProperties")
        if isinstance(extra, dict) and extra:
            out["extra_key"] = sample(extra, seed, depth + 1, stack)
        return out
    return {"any": "value"}


def main():
    reg = g.Registry()
    ops = g.build_operations(reg)
    cases = {}

    def add(rust_type, schema, label):
        seen = set()
        for seed in range(SEEDS):
            doc = sample(schema, seed)
            key = json.dumps(doc, sort_keys=True)
            if key in seen:
                continue
            seen.add(key)
            cases.setdefault(rust_type, []).append({"label": f"{label} #{seed}", "json": doc})

    for o in ops:
        op = o["op"]
        for code, r in g.success_responses(op).items():
            schema = (r.get("content") or {}).get("application/json", {}).get("schema")
            if schema and not o["text"]:
                add(o["ret"].removeprefix("Option<").removesuffix(">") if o["ret"].startswith("Option<") else o["ret"],
                    schema, f"{op['operationId']} {code}")
        if o["body"] and not o["body"]["form"]:
            content = op["requestBody"]["content"]
            add(o["body"]["type"], next(iter(content.values()))["schema"], f"{op['operationId']} body")
    for event, schema in g.WEBHOOK_PAYLOADS.items():
        add("WebhookPayload", {"$ref": f"#/components/schemas/{schema}"}, event)

    out = pathlib.Path(g.ROOT / "tests" / "fixtures" / "samples.json")
    out.parent.mkdir(exist_ok=True)
    out.write_text(json.dumps(cases, indent=None, sort_keys=True))

    types = sorted(cases)
    lines = [g.HEADER.replace("generate.py", "fixtures.py"), "\n", "use polar::models::*;\n\n",
             "/// Parses a sample into its type and serializes it back.\n",
        "pub type Check = fn(&serde_json::Value) -> Result<serde_json::Value, String>;\n\n",
        "/// Every Rust type with samples, and the function that checks it.\n",
        "pub fn checks() -> Vec<(&'static str, Check)> {\n",
        "    vec![\n"]
    for t in types:
        lines.append(f"        ({json.dumps(t)}, super::roundtrip::<{t}>),\n")
    lines.append("    ]\n}\n")
    (g.ROOT / "tests" / "fixtures" / "types.rs").write_text("".join(lines))
    print(f"{sum(len(v) for v in cases.values())} fixtures for {len(types)} types, {out.stat().st_size // 1024} KiB")


if __name__ == "__main__":
    main()
