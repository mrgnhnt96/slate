// .slate tests in the Test Explorer: each file an item, each `test` block a
// test in it. Run plays them with `slate drive --format ndjson`; Debug
// plays one through the debugger, its breakpoints set. A data-driven test's
// rows only exist once its data is read, as the run starts: each comes back
// as a child of the test's item, which takes the worst of their outcomes.

import { spawn } from 'node:child_process';
import * as path from 'node:path';
import * as vscode from 'vscode';

import { hearDebugRun } from './debug';
import { findTests } from './discover';
import { Happened, RowsOutcome, RunReader, describe, driveArgs, placeOf } from './run';

const EXCLUDE = '**/{node_modules,target,.git}/**';

export function registerTests(context: vscode.ExtensionContext): void {
  const controller = vscode.tests.createTestController('slate', 'Slate');
  context.subscriptions.push(controller);

  const read = (uri: vscode.Uri, text: string) => {
    const tests = findTests(text);
    if (tests.length === 0) {
      controller.items.delete(uri.toString());
      return;
    }
    const file = controller.createTestItem(uri.toString(), vscode.workspace.asRelativePath(uri), uri);
    file.canResolveChildren = false;
    for (const test of tests) {
      const item = controller.createTestItem(`${uri.toString()}#${test.name}`, test.name, uri);
      item.range = new vscode.Range(test.line, 0, test.endLine, 0);
      item.tags = test.tags.map((tag) => new vscode.TestTag(tag));
      const rows = test.rows ? `for ${test.rows.row} in ${test.rows.over}` : '';
      item.description = [...test.tags.map((tag) => `@${tag}`), rows].join(' ').trim() || undefined;
      file.children.add(item);
    }
    controller.items.add(file);
  };
  const readFile = async (uri: vscode.Uri) => {
    const open = vscode.workspace.textDocuments.find((document) => document.uri.toString() === uri.toString());
    if (open) {
      read(uri, open.getText());
      return;
    }
    try {
      read(uri, Buffer.from(await vscode.workspace.fs.readFile(uri)).toString('utf8'));
    } catch {
      controller.items.delete(uri.toString());
    }
  };

  controller.resolveHandler = async (item) => {
    if (!item) {
      const files = await vscode.workspace.findFiles('**/*.slate', EXCLUDE);
      await Promise.all(files.map(readFile));
    }
  };
  const watcher = vscode.workspace.createFileSystemWatcher('**/*.slate');
  context.subscriptions.push(
    watcher,
    watcher.onDidCreate(readFile),
    watcher.onDidChange(readFile),
    watcher.onDidDelete((uri) => controller.items.delete(uri.toString())),
    vscode.workspace.onDidChangeTextDocument((change) => {
      if (change.document.languageId === 'slate') {
        read(change.document.uri, change.document.getText());
      }
    }),
  );

  const storage = context.storageUri ?? context.globalStorageUri;
  controller.createRunProfile('Run', vscode.TestRunProfileKind.Run, (request, token) => run(controller, storage, request, token), true);
  controller.createRunProfile('Debug', vscode.TestRunProfileKind.Debug, (request, token) => debug(controller, request, token), true);
}

/** The files a request runs, each with the tests in it it names (none: all). */
function planned(controller: vscode.TestController, request: vscode.TestRunRequest): Map<vscode.TestItem, vscode.TestItem[]> {
  const plan = new Map<vscode.TestItem, vscode.TestItem[]>();
  const excluded = new Set(request.exclude ?? []);
  const add = (item: vscode.TestItem) => {
    if (excluded.has(item)) {
      return;
    }
    if (item.parent) {
      const tests = plan.get(item.parent) ?? [];
      if (plan.has(item.parent) && tests.length === 0) {
        return; // The whole file runs already.
      }
      plan.set(item.parent, [...tests, item]);
    } else {
      const children: vscode.TestItem[] = [];
      item.children.forEach((child) => {
        if (!excluded.has(child)) {
          children.push(child);
        }
      });
      // Every test: name none. Some left out: name the rest.
      plan.set(item, children.length === item.children.size ? [] : children);
    }
  };
  if (request.include) {
    request.include.forEach(add);
  } else {
    controller.items.forEach(add);
  }
  return plan;
}

async function run(
  controller: vscode.TestController,
  storage: vscode.Uri,
  request: vscode.TestRunRequest,
  token: vscode.CancellationToken,
): Promise<void> {
  const testRun = controller.createTestRun(request);
  const settings = vscode.workspace.getConfiguration('slate');
  const slate = settings.get<string>('path') || 'slate';
  for (const [file, tests] of planned(controller, request)) {
    if (token.isCancellationRequested) {
      break;
    }
    const all = children(file);
    const running = tests.length > 0 ? tests : all;
    running.forEach((test) => testRun.enqueued(test));
    const uri = file.uri!;
    const folder = vscode.workspace.getWorkspaceFolder(uri);
    const args = driveArgs({
      file: uri.fsPath,
      out: path.join(storage.fsPath, 'runs', new Date().toISOString().replace(/[:.]/g, '-')),
      tests: tests.map((test) => test.label),
      to: settings.get<string>('drive.to') || undefined,
    });
    testRun.appendOutput(`$ ${slate} ${args.join(' ')}\r\n`);
    const results = new Results(controller, testRun, all, uri);
    const code = await new Promise<number | null>((resolve) => {
      const child = spawn(slate, args, { cwd: folder?.uri.fsPath ?? path.dirname(uri.fsPath), stdio: 'pipe' });
      const reader = new RunReader();
      const cancel = token.onCancellationRequested(() => child.kill());
      child.stdout.setEncoding('utf8');
      child.stderr.setEncoding('utf8');
      child.stdout.on('data', (chunk: string) => reader.push(chunk).forEach((happened) => results.hear(happened)));
      child.stderr.on('data', (chunk: string) => {
        results.stderr += chunk;
        testRun.appendOutput(chunk.replace(/\r?\n/g, '\r\n'));
      });
      child.on('error', (error) => {
        results.stderr += `Couldn't run ${slate}: ${error.message}. Set slate.path to the slate command.`;
        cancel.dispose();
        resolve(null);
      });
      child.on('close', (exit) => {
        reader.end().forEach((happened) => results.hear(happened));
        results.finish();
        cancel.dispose();
        resolve(exit);
      });
    });
    // Tests the run never got to: the file didn't read (exit 2), or it stopped.
    for (const test of running) {
      if (!results.done.has(test)) {
        const why = token.isCancellationRequested ? undefined : results.stderr.trim() || `slate drive exited with ${code}`;
        if (why) {
          testRun.errored(test, new vscode.TestMessage(why));
        } else {
          testRun.skipped(test);
        }
      }
    }
  }
  testRun.end();
}

async function debug(
  controller: vscode.TestController,
  request: vscode.TestRunRequest,
  token: vscode.CancellationToken,
): Promise<void> {
  const plan = [...planned(controller, request)];
  if (plan.length === 0) {
    return;
  }
  if (plan.length > 1) {
    void vscode.window.showInformationMessage('Slate debugs one file at a time: debugging the first.');
  }
  const [file, tests] = plan[0];
  const uri = file.uri!;
  const testRun = controller.createTestRun(request);
  const all = children(file);
  const results = new Results(controller, testRun, all, uri);
  // slate's -t takes one name, or a part of several: the debugger runs one.
  const test = tests.length === 1 ? tests[0].label : undefined;
  if (tests.length > 1) {
    void vscode.window.showInformationMessage('Slate debugs one test, or a whole file: debugging the whole file.');
  }
  const hearer = `test-${Date.now()}`;
  const listening = hearDebugRun(hearer, (happened) => results.hear(happened));
  const folder = vscode.workspace.getWorkspaceFolder(uri);
  const config: vscode.DebugConfiguration = {
    type: 'slate',
    request: 'launch',
    name: test ? `Debug ${test}` : `Debug ${path.basename(uri.fsPath)}`,
    program: uri.fsPath,
    test,
    hearer,
  };
  const started = await vscode.debug.startDebugging(folder, config, { testRun });
  if (!started) {
    listening.dispose();
    testRun.end();
    return;
  }
  await new Promise<void>((resolve) => {
    const ended = vscode.debug.onDidTerminateDebugSession((session) => {
      if (session.configuration.hearer === hearer) {
        ended.dispose();
        resolve();
      }
    });
    token.onCancellationRequested(() => void vscode.debug.stopDebugging());
  });
  listening.dispose();
  results.finish();
  testRun.end();
}

function children(file: vscode.TestItem): vscode.TestItem[] {
  const found: vscode.TestItem[] = [];
  file.children.forEach((child) => found.push(child));
  return found;
}

/** Marks tests as a run's events say. */
class Results {
  readonly done = new Set<vscode.TestItem>();
  stderr = '';
  /** The rows the run has started, by their names. */
  private readonly rows = new Map<string, vscode.TestItem>();
  /** Each data-driven test's rows' outcomes so far. */
  private readonly outcomes = new Map<vscode.TestItem, RowsOutcome>();

  constructor(
    private readonly controller: vscode.TestController,
    private readonly run: vscode.TestRun,
    private readonly tests: vscode.TestItem[],
    private readonly uri: vscode.Uri,
  ) {}

  hear(happened: Happened): void {
    const said = describe(happened);
    const test = 'test' in happened ? this.item(happened) : undefined;
    if (said !== undefined && happened.kind !== 'paused') {
      this.run.appendOutput(`${said.replace(/\r?\n/g, '\r\n')}\r\n`, undefined, test);
    }
    if (!test) {
      return;
    }
    switch (happened.kind) {
      case 'started':
        if (test.parent && this.outcomes.has(test.parent)) {
          this.run.started(test.parent);
        }
        this.run.started(test);
        break;
      case 'ended': {
        this.done.add(test);
        const outcome = test.parent ? this.outcomes.get(test.parent) : undefined;
        if (outcome && test.parent) {
          outcome.add(test.label, happened.status, happened.durationMs);
          this.done.add(test.parent);
        }
        const problem = happened.problem;
        const message = problem
          ? problem.expected !== undefined && problem.actual !== undefined
            ? vscode.TestMessage.diff(problem.message, String(problem.expected), String(problem.actual))
            : new vscode.TestMessage(problem.message)
          : new vscode.TestMessage(`${happened.status}`);
        if (happened.line !== undefined) {
          message.location = new vscode.Location(this.uri, new vscode.Position(happened.line - 1, 0));
        }
        this.mark(test, happened.status, message, happened.durationMs);
        break;
      }
    }
  }

  /** Marks each data-driven test by its rows, once the run is over. */
  finish(): void {
    for (const [test, outcome] of this.outcomes) {
      this.mark(test, outcome.status, new vscode.TestMessage(outcome.message), outcome.durationMs);
    }
    this.outcomes.clear();
  }

  /** The item an event is about: a test's own, or a row's, made as the row starts. */
  private item(happened: { kind: string; test: string; template?: string }): vscode.TestItem | undefined {
    const row = this.rows.get(happened.test);
    if (row) {
      return row;
    }
    const place = placeOf(happened, this.tests.map((test) => test.label));
    const test = place && this.tests.find((item) => item.label === place.test);
    if (!test || place?.row === undefined || happened.kind !== 'started') {
      return place?.row === undefined ? test : undefined;
    }
    if (!this.outcomes.has(test)) {
      // A run reads the data afresh: last run's rows go.
      test.children.replace([]);
      this.outcomes.set(test, new RowsOutcome());
    }
    const made = this.controller.createTestItem(`${test.id}/${place.row}`, place.row, test.uri);
    made.range = test.range;
    test.children.add(made);
    this.rows.set(place.row, made);
    return made;
  }

  private mark(test: vscode.TestItem, status: string, message: vscode.TestMessage, durationMs: number): void {
    switch (status) {
      case 'passed':
        this.run.passed(test, durationMs);
        break;
      case 'failed':
        this.run.failed(test, message, durationMs);
        break;
      case 'skipped':
        this.run.skipped(test);
        break;
      default:
        this.run.errored(test, message, durationMs);
    }
  }
}
