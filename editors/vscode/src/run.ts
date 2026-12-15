// Running .slate tests with `slate drive --format ndjson` and reading what
// it says, one event a line.

export interface DriveOptions {
  file: string;
  out: string;
  /** Only the tests whose name has one of these in it (slate's -t). */
  tests?: string[];
  /** A connection to drive (--to). */
  to?: string;
  /** FILE:LINE places to pause before. */
  breakAt?: string[];
  args?: string[];
}

export function driveArgs(options: DriveOptions): string[] {
  const args = ['drive', '--steps', options.file, '--out', options.out, '--format', 'ndjson'];
  for (const test of options.tests ?? []) {
    args.push('-t', test);
  }
  if (options.to) {
    args.push('--to', options.to);
  }
  for (const place of options.breakAt ?? []) {
    args.push('--break-at', place);
  }
  args.push(...(options.args ?? []));
  return args;
}

export type Status = 'passed' | 'failed' | 'error' | 'skipped';

export interface Problem {
  kind?: string;
  message: string;
  expected?: string;
  actual?: string;
}

/** What one event says happened. */
export type Happened =
  | { kind: 'run'; tests: number; out: string; seed?: number }
  | {
      kind: 'started';
      test: string;
      file?: string;
      /** For a row of a data-driven test, the test's name as written. */
      template?: string;
    }
  | { kind: 'step'; test: string; index: number; step: string; line?: number; status: Status; problem?: Problem }
  | {
      kind: 'ended';
      test: string;
      file?: string;
      /** For a row of a data-driven test, the test's name as written. */
      template?: string;
      status: Status;
      durationMs: number;
      problem?: Problem;
      /** The line of the step that failed, from 1. */
      line?: number;
    }
  | { kind: 'paused'; reason: string; test: string; file: string; line: number; step: string; resolved: Resolved[] }
  | { kind: 'finished'; durationMs: number; summary?: unknown; report?: string }
  | { kind: 'error'; message: string }
  | { kind: 'output'; text: string };

/** A name a step used and what it stands for. */
export interface Resolved {
  name: string;
  kind: string;
  line: number;
  selector?: string;
}

/**
 * Reads a run's stdout as it comes, line by line. Remembers each test's
 * steps so a test's end can say which line failed.
 */
export class RunReader {
  private partial = '';
  private lines = new Map<string, Map<number, number>>();

  /** The events in `chunk`, holding back a line not yet ended. */
  push(chunk: string): Happened[] {
    const text = this.partial + chunk;
    const lines = text.split('\n');
    this.partial = lines.pop() ?? '';
    return lines.filter((line) => line.trim() !== '').map((line) => this.read(line));
  }

  /** What's left once the run has ended. */
  end(): Happened[] {
    const rest = this.partial;
    this.partial = '';
    return rest.trim() === '' ? [] : [this.read(rest)];
  }

  read(line: string): Happened {
    let event: Record<string, any>;
    try {
      event = JSON.parse(line);
    } catch {
      return { kind: 'output', text: line };
    }
    if (typeof event !== 'object' || event === null) {
      return { kind: 'output', text: line };
    }
    switch (event.event) {
      case 'run':
        return { kind: 'run', tests: event.tests, out: event.out, seed: event.seed };
      case 'test':
        this.lines.set(event.name, new Map());
        return { kind: 'started', test: event.name, file: event.file, template: event.template ?? undefined };
      case 'step': {
        if (typeof event.line === 'number') {
          this.lines.get(event.test)?.set(event.index, event.line);
        }
        return {
          kind: 'step',
          test: event.test,
          index: event.index,
          step: event.step,
          line: event.line ?? undefined,
          status: event.status,
          problem: event.problem ?? undefined,
        };
      }
      case 'test_end': {
        const line = event.failed_step == null ? undefined : this.lines.get(event.name)?.get(event.failed_step);
        return {
          kind: 'ended',
          test: event.name,
          file: event.file ?? undefined,
          template: event.template ?? undefined,
          status: event.status,
          durationMs: event.duration_ms ?? 0,
          problem: event.problem ?? undefined,
          line,
        };
      }
      case 'paused':
        return {
          kind: 'paused',
          reason: event.reason,
          test: event.test,
          file: event.file,
          line: event.line,
          step: event.step,
          resolved: event.resolved ?? [],
        };
      case 'run_end':
        return { kind: 'finished', durationMs: event.duration_ms ?? 0, summary: event.summary, report: event.report };
      case 'error':
        return { kind: 'error', message: event.message };
      default:
        return { kind: 'output', text: line };
    }
  }
}

/**
 * Where a test's event goes in the explorer, which knows the tests by the
 * names they're written with: its own item, or, for a row of a data-driven
 * test, a row under the item its template names.
 */
export function placeOf(happened: { test: string; template?: string }, names: string[]): { test: string; row?: string } | undefined {
  if (happened.template !== undefined && names.includes(happened.template)) {
    return { test: happened.template, row: happened.test };
  }
  return names.includes(happened.test) ? { test: happened.test } : undefined;
}

/** A data-driven test's outcome, from its rows': the worst of them. */
export class RowsOutcome {
  private readonly ended: { row: string; status: Status }[] = [];
  durationMs = 0;

  add(row: string, status: Status, durationMs: number): void {
    this.ended.push({ row, status });
    this.durationMs += durationMs;
  }

  get status(): Status {
    const statuses = this.ended.map((row) => row.status);
    for (const worst of ['error', 'failed', 'passed'] as Status[]) {
      if (statuses.includes(worst)) {
        return worst;
      }
    }
    return 'skipped';
  }

  /** Which rows didn't pass, for the parent's message. */
  get message(): string {
    const bad = this.ended.filter((row) => row.status === 'failed' || row.status === 'error').map((row) => row.row);
    return bad.length === 0
      ? `${this.ended.length} rows ${this.status}`
      : `${bad.length} of ${this.ended.length} rows didn't pass: ${bad.join(', ')}`;
  }
}

/** A step's or test's outcome as one line, for the output. */
export function describe(happened: Happened): string | undefined {
  const mark = (status: Status) => ({ passed: '✓', failed: '✗', error: '!', skipped: '-' })[status] ?? '?';
  switch (happened.kind) {
    case 'started':
      return `▶ ${happened.test}`;
    case 'step':
      return `  ${mark(happened.status)} ${happened.index}. ${happened.step}${happened.line ? `  line ${happened.line}` : ''}`;
    case 'ended': {
      const problem = happened.problem ? `\n    ${happened.problem.message}` : '';
      return `${mark(happened.status)} ${happened.test} (${(happened.durationMs / 1000).toFixed(1)}s)${problem}`;
    }
    case 'paused':
      return `‖ paused at line ${happened.line}: ${happened.step}`;
    case 'finished':
      return happened.report ? `report: ${happened.report}` : undefined;
    case 'error':
      return `slate: ${happened.message}`;
    case 'output':
      return happened.text;
    default:
      return undefined;
  }
}
