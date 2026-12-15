"""Drives slate-lsp over stdio with scripting.slate and a broken copy of it,
for prove.sh. Prints one line a check, "pass|fail<TAB>item<TAB>what it saw",
and exits 1 when any fails.

  python3 lsp_probe.py <slate-lsp> <scripting.slate> <broken.slate> <line>...

The lines (from 1) are those of the broken copy that must each have a
diagnostic.
"""
import json
import subprocess
import sys

lsp, good_path, broken_path = sys.argv[1:4]
broken_lines = [int(n) for n in sys.argv[4:]]
good = open(good_path).read()
broken = open(broken_path).read()
lines = good.splitlines()

p = subprocess.Popen([lsp], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
ids = iter(range(1, 10_000))


def send(msg):
    b = json.dumps(msg).encode()
    p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(b) + b)
    p.stdin.flush()


def recv():
    n = 0
    while True:
        line = p.stdout.readline()
        if not line:
            return None
        if line.strip() == b"":
            break
        if line.lower().startswith(b"content-length:"):
            n = int(line.split(b":")[1])
    return json.loads(p.stdout.read(n))


def wait(pred):
    while True:
        m = recv()
        if m is None:
            raise SystemExit("slate-lsp stopped")
        if pred(m):
            return m


def request(method, params):
    i = next(ids)
    send({"jsonrpc": "2.0", "id": i, "method": method, "params": params})
    return wait(lambda m: m.get("id") == i).get("result")


def diagnostics(uri, text, version):
    send({"jsonrpc": "2.0", "method": "textDocument/didChange",
          "params": {"textDocument": {"uri": uri, "version": version}, "contentChanges": [{"text": text}]}})
    return wait(lambda m: m.get("method") == "textDocument/publishDiagnostics")["params"]["diagnostics"]


uri = "file://" + good_path
request("initialize", {"processId": None, "rootUri": None, "capabilities": {}})
send({"jsonrpc": "2.0", "method": "initialized", "params": {}})
send({"jsonrpc": "2.0", "method": "textDocument/didOpen",
      "params": {"textDocument": {"uri": uri, "languageId": "slate", "version": 1, "text": good}}})
clean = wait(lambda m: m.get("method") == "textDocument/publishDiagnostics")["params"]["diagnostics"]

results = []


def record(ok, item, saw):
    results.append(ok)
    print("%s\t%s\t%s" % ("pass" if ok else "fail", item, " ".join(str(saw).split())[:300]))


record(not clean, "lsp: no diagnostics on the suite", "%d diagnostics" % len(clean))

bad = diagnostics(uri, broken, 2)
seen = {d["range"]["start"]["line"] + 1 for d in bad}
missing = [n for n in broken_lines if n not in seen]
record(not missing, "lsp: a diagnostic on each broken line",
       "%d diagnostics; lines without one: %s" % (len(bad), missing or "none"))
diagnostics(uri, good, 3)


def at(needle, nth=0, offset=0):
    """Line and character (from 0) of the nth occurrence of needle, plus offset."""
    found = -1
    for i, line in enumerate(lines):
        start = 0
        while (col := line.find(needle, start)) >= 0:
            found += 1
            if found == nth:
                return i, col + offset
            start = col + 1
    raise SystemExit("no %r in the suite" % needle)


def hover(needle, offset=0):
    line, col = at(needle, offset=offset)
    res = request("textDocument/hover", {"textDocument": {"uri": uri}, "position": {"line": line, "character": col}})
    if not res:
        return ""
    contents = res["contents"]
    return contents["value"] if isinstance(contents, dict) else str(contents)


# Hover: each new form says what it is.
for item, needle, offset, says in [
    ("hover ??", "?? \"none\"", 0, "??"),
    ("hover a stage (flatten)", "| flatten", 2, "flatten"),
    ("hover a stage (keys)", "| keys", 2, "keys"),
    ("hover a stage (round)", "| round 2", 2, "round"),
    ("hover a stage (format)", "| format \"yyyy-MM-dd\"", 2, "format"),
    ("hover null", "?? null", 3, "null"),
    ("hover shell result", "shell result \"echo", 0, "result"),
    ("hover file json", "file json \"data/users.json\"", 0, "file"),
    ("hover env(…)", "env(\"HOME\")", 0, "env"),
    ("hover log", "log users", 0, "log"),
    ("hover save", "save users to", 0, "save"),
    ("hover http", "http post \"${api}/echo", 0, "http"),
    ("hover a before-all value in ${…}", "${seeded.body.id}", 2, "before all"),
    ("hover a let in ${…}", "#row-${n}", 7, "let"),
    ("hover a row in a test's name", "${r.n}", 2, "row"),
    ("hover a data-driven test's for", "\" @rows for r in", 8, "row"),
    ("hover node(…) names its frame", "node(#volume)", 0, "frame"),
]:
    said = hover(needle, offset)
    record(says.lower() in said.lower(), item, said or "nothing")


def complete(line, col):
    res = request("textDocument/completion",
                  {"textDocument": {"uri": uri}, "position": {"line": line, "character": col}})
    items = res["items"] if isinstance(res, dict) else (res or [])
    return {i["label"] for i in items}


def complete_in(text, line_needle, insert_at_end=True):
    """Completion at the end of `text`, put on a new line after the line
    holding line_needle."""
    global lines
    line, _ = at(line_needle)
    changed = lines[: line + 1] + [text] + lines[line + 1:]
    diagnostics(uri, "\n".join(changed) + "\n", 10 + line)
    got = complete(line + 1, len(text))
    diagnostics(uri, good, 99)
    return got


for item, text, after, wants in [
    ("complete names in ${ (lets, before-all values)", '  type "${', "let evil =", {"seeded", "api", "ui", "n", "evil"}),
    ("complete stages after |", "  let x = users | ", "let users = file json \"data/users.json\"",
     {"keys", "values", "has", "join", "split", "unique", "flatten", "sum", "min", "max", "round", "length", "format"}),
    ("complete value forms after =", "  let x = ", "let users = file json \"data/users.json\"",
     {"now", "uuid", "date", "random email", "random name", "random text", "random digits", "null"}),
    ("complete shell, file, env and http", "  let x = ", "let users = file json \"data/users.json\"",
     {"shell result", "file json", "env", "http get", "http post"}),
    ("complete a test's lines (if, log, save)", "  ", "let users = file json \"data/users.json\"",
     {"if", "if else", "log", "save", "let"}),
    ("complete return in a fn", "  ", "fn row_label(n) {", {"return"}),
    ("complete a node's frame fields", "  expect slider.", "let slider = node(#volume)",
     {"frame", "center", "x", "y", "width", "height"}),
    ("complete a data-driven test at the top", "", "^never^", {"test for"}),
]:
    if after == "^never^":
        diagnostics(uri, good + "\n", 50)
        got = complete(len(lines), 0)
        diagnostics(uri, good, 51)
    else:
        got = complete_in(text, after)
    lacking = sorted(wants - got)
    record(not lacking, item, "lacks %s" % lacking if lacking else "has %s" % sorted(wants))

request("shutdown", None)
send({"jsonrpc": "2.0", "method": "exit"})
p.wait(timeout=5)
sys.exit(0 if all(results) else 1)
