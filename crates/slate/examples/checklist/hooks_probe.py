"""Reads a run's report.json and says whether its before and after blocks
played where they should: a before all block first and an after all one
last (from the files named), each test wrapped by the before each blocks
named (outer file first) and the after each ones, every block's lines
passing. For prove.sh.

  hooks_probe.py report.json --each FILE... [--after-each FILE...]
    [--before-all FILE] [--after-all FILE]"""
import json, sys

args = sys.argv[1:]
report = json.load(open(args.pop(0)))
each, after, alls, into = [], [], {}, None
for a in args:
    if a == "--each": into = each
    elif a == "--after-each": into = after
    elif a in ("--before-all", "--after-all"): into = alls.setdefault(a[2:].replace("-", " "), [])
    else: into.append(a)

def blocks(test, kind):
    return [(s.get("file") or test["file"], s["status"]) for s in test["steps"] if s["step"].startswith(kind + " › ")]

def files(found):
    seen = []
    for file, _ in found:
        if not seen or seen[-1] != file: seen.append(file)
    return seen

problems = []
tests = report["tests"]
for i, test in enumerate(tests):
    name = test["name"]
    steps = test["steps"]
    if files(blocks(test, "before each")) != each:
        problems.append(f"{name}: before each from {files(blocks(test, 'before each'))}, not {each}")
    if files(blocks(test, "after each")) != after:
        problems.append(f"{name}: after each from {files(blocks(test, 'after each'))}, not {after}")
    for kind in ("before all", "before each", "after each", "after all"):
        for file, status in blocks(test, kind):
            if status != "passed": problems.append(f"{name}: a {kind} line of {file} {status}")
    for kind, (file,) in alls.items():
        want = i == 0 if kind == "before all" else i == len(tests) - 1
        step = steps[0] if kind == "before all" else steps[-1]
        if want != (step["step"].startswith(kind + " › ") and (step.get("file") or test["file"]) == file):
            problems.append(f"{name}: {file}'s {kind} {'missing' if want else 'played again'}")

print("\n".join(problems) or f"{len(tests)} tests wrapped as named")
sys.exit(1 if problems else 0)
