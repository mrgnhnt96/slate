"""Drives slate-lsp over stdio with a .slate file: diagnostics clean, then
after breaking a line, then go to definition of the function called on the
first line that holds `call`, and completion. For prove.sh."""
import json, subprocess, sys
lsp, path, call = sys.argv[1], sys.argv[2], sys.argv[3]
text = open(path).read()
broken = text + 'test "broken" {\n  expect count([value] ==\n}\n'
p = subprocess.Popen([lsp], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
def send(msg):
    b = json.dumps(msg).encode()
    p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(b) + b); p.stdin.flush()
def recv():
    n = 0
    while True:
        line = p.stdout.readline()
        if not line: return None
        if line.strip() == b"": break
        if line.lower().startswith(b"content-length:"): n = int(line.split(b":")[1])
    return json.loads(p.stdout.read(n))
def wait(pred):
    while True:
        m = recv()
        if m is None: return None
        if pred(m): return m
uri = "file://" + path
send({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"processId":None,"rootUri":None,"capabilities":{}}})
init = wait(lambda m: m.get("id") == 1)
caps = sorted(init["result"]["capabilities"].keys())
send({"jsonrpc":"2.0","method":"initialized","params":{}})
send({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"slate","version":1,"text":text}}})
clean = wait(lambda m: m.get("method") == "textDocument/publishDiagnostics")
send({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":broken}]}})
bad = wait(lambda m: m.get("method") == "textDocument/publishDiagnostics")
line, col = next((i, l.index(call) + 1) for i, l in enumerate(text.splitlines()) if call in l and not l.lstrip().startswith("fn "))
send({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":3},"contentChanges":[{"text":text}]}})
wait(lambda m: m.get("method") == "textDocument/publishDiagnostics")
send({"jsonrpc":"2.0","id":2,"method":"textDocument/definition","params":{"textDocument":{"uri":uri},"position":{"line":line,"character":col}}})
d = wait(lambda m: m.get("id") == 2)
send({"jsonrpc":"2.0","id":3,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":line,"character":0}}})
c = wait(lambda m: m.get("id") == 3)
send({"jsonrpc":"2.0","id":4,"method":"shutdown"}); wait(lambda m: m.get("id") == 4)
send({"jsonrpc":"2.0","method":"exit"}); p.wait(timeout=5)
res = c["result"]; items = res["items"] if isinstance(res, dict) else (res or [])
out = {
  "capabilities": caps,
  "clean_diagnostics": len(clean["params"]["diagnostics"]),
  "broken_diagnostics": [x["message"] for x in bad["params"]["diagnostics"]],
  "definition": d["result"],
  "completions": len(items),
}
print(json.dumps(out, indent=1))
ok = out["clean_diagnostics"] == 0 and out["broken_diagnostics"] and out["definition"] and out["completions"] > 0
sys.exit(0 if ok else 1)
