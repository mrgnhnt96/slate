// A debug adapter for .slate tests, spoken inline (no separate process):
// it runs `slate drive --break-at FILE:LINE` for each breakpoint, shows
// each `paused` event as a stop, and answers continue, step and stop on the
// run's stdin. Nothing here needs VS Code, so it's tested with node:test.

import { ChildProcess, spawn } from 'node:child_process';
import * as fs from 'node:fs';
import * as path from 'node:path';

import { withoutComment } from './discover';
import { Happened, Resolved, RunReader, describe, driveArgs } from './run';

/** A Debug Adapter Protocol message. */
export interface Message {
  seq: number;
  type: 'request' | 'response' | 'event';
  command?: string;
  event?: string;
  arguments?: any;
  body?: any;
  request_seq?: number;
  success?: boolean;
  message?: string;
}

/** A launch configuration, filled in by the extension. */
export interface LaunchArgs {
  /** The .slate file. */
  program: string;
  /** Only the tests whose name has this in it. */
  test?: string;
  to?: string;
  args?: string[];
  /** The slate command. */
  slatePath?: string;
  /** The run folder. */
  out: string;
  cwd?: string;
}

const THREAD = 1;
const NAMES = 1;

export type Spawn = (command: string, args: string[], options: { cwd?: string }) => ChildProcess;

export class SlateDebugSession {
  private seq = 1;
  private launch?: LaunchArgs;
  private configured = false;
  private child?: ChildProcess;
  private reader = new RunReader();
  private paused?: Extract<Happened, { kind: 'paused' }>;
  private test?: string;
  /** Breakpoints by file, their lines from 1. */
  private breakpoints = new Map<string, number[]>();
  private stopping = false;

  constructor(
    private readonly send: (message: Message) => void,
    private readonly start: Spawn = (command, args, options) => spawn(command, args, { ...options, stdio: 'pipe' }),
    /** Hears every event the run says, for the Test Explorer. */
    private readonly hear: (happened: Happened) => void = () => {},
  ) {}

  handle(request: Message): void {
    const args = request.arguments ?? {};
    switch (request.command) {
      case 'initialize':
        this.respond(request, {
          supportsConfigurationDoneRequest: true,
          supportsTerminateRequest: true,
        });
        this.emit('initialized');
        break;
      case 'launch':
        this.launch = args as LaunchArgs;
        this.respond(request);
        this.begin();
        break;
      case 'setBreakpoints':
        this.respond(request, { breakpoints: this.setBreakpoints(args) });
        break;
      case 'setExceptionBreakpoints':
        this.respond(request, { breakpoints: [] });
        break;
      case 'configurationDone':
        this.configured = true;
        this.respond(request);
        this.begin();
        break;
      case 'threads':
        this.respond(request, { threads: [{ id: THREAD, name: this.test ?? 'slate' }] });
        break;
      case 'stackTrace': {
        const paused = this.paused;
        const frames = paused
          ? [
              {
                id: 1,
                name: paused.step,
                line: paused.line,
                column: 1,
                source: { name: path.basename(paused.file), path: this.resolve(paused.file) },
              },
            ]
          : [];
        this.respond(request, { stackFrames: frames, totalFrames: frames.length });
        break;
      }
      case 'scopes':
        this.respond(request, {
          scopes: this.paused ? [{ name: 'Names', variablesReference: NAMES, expensive: false }] : [],
        });
        break;
      case 'variables':
        this.respond(request, {
          variables:
            args.variablesReference === NAMES ? (this.paused?.resolved ?? []).map(variable) : [],
        });
        break;
      case 'continue':
        this.command('resume');
        this.respond(request, { allThreadsContinued: true });
        break;
      case 'next':
      case 'stepIn':
      case 'stepOut':
        this.command('step');
        this.respond(request);
        break;
      case 'pause':
        this.fail(request, 'A Slate run pauses only at breakpoints and steps.');
        break;
      case 'disconnect':
      case 'terminate':
        this.stop();
        this.respond(request);
        break;
      default:
        this.fail(request, `Slate's debugger doesn't do ${request.command}.`);
    }
  }

  /** Stops the run, if it's going. */
  stop(): void {
    const child = this.child;
    if (!child || child.exitCode !== null || this.stopping) {
      return;
    }
    this.stopping = true;
    if (this.paused) {
      child.stdin?.write('stop\n');
    }
    // EOF is stop too, for a run between pauses.
    child.stdin?.end();
    const kill = setTimeout(() => child.kill(), 3000);
    child.once('close', () => clearTimeout(kill));
  }

  private setBreakpoints(args: any): { verified: boolean; line: number; message?: string }[] {
    const file: string | undefined = args.source?.path;
    const lines: number[] = (args.breakpoints ?? []).map((breakpoint: { line: number }) => breakpoint.line);
    if (!file) {
      return lines.map((line) => ({ verified: false, line, message: 'Not a file.' }));
    }
    let text: string[] = [];
    try {
      text = fs.readFileSync(file, 'utf8').split(/\r?\n/);
    } catch {
      // A file not saved yet: take the lines as they are.
    }
    const running = this.child !== undefined;
    const steps = lines.filter((line) => hasStep(text[line - 1]));
    if (!running) {
      this.breakpoints.set(file, steps);
    }
    return lines.map((line) => {
      if (!hasStep(text[line - 1]) && text.length > 0) {
        return { verified: false, line, message: 'No step on this line: slate pauses before a line’s steps.' };
      }
      if (running) {
        return { verified: false, line, message: 'Breakpoints are fixed when a run starts: this one takes effect on the next run.' };
      }
      return { verified: true, line };
    });
  }

  /** Starts the run once it's launched and its breakpoints are in. */
  private begin(): void {
    const launch = this.launch;
    if (!launch || !this.configured || this.child) {
      return;
    }
    const breakAt = [...this.breakpoints].flatMap(([file, lines]) => lines.map((line) => `${file}:${line}`));
    const args = driveArgs({
      file: launch.program,
      out: launch.out,
      tests: launch.test ? [launch.test] : [],
      to: launch.to,
      breakAt,
      args: launch.args,
    });
    const slate = launch.slatePath || 'slate';
    this.output(`${slate} ${args.map(quoteArg).join(' ')}\n`, 'console');
    if (breakAt.length === 0) {
      this.output('No breakpoints: the run plays through. Set one on a step’s line to pause there.\n', 'console');
    }
    const child = this.start(slate, args, { cwd: launch.cwd });
    this.child = child;
    child.stdout?.setEncoding('utf8');
    child.stderr?.setEncoding('utf8');
    child.stdout?.on('data', (chunk: string) => this.reader.push(chunk).forEach((happened) => this.happened(happened)));
    child.stderr?.on('data', (chunk: string) => this.output(chunk, 'stderr'));
    child.on('error', (error) => {
      this.output(`Couldn't run ${slate}: ${error.message}. Set slate.path to the slate command.\n`, 'stderr');
      this.emit('terminated');
    });
    child.on('close', (code) => {
      this.reader.end().forEach((happened) => this.happened(happened));
      this.paused = undefined;
      this.emit('exited', { exitCode: code ?? 1 });
      this.emit('terminated');
    });
  }

  private happened(happened: Happened): void {
    this.hear(happened);
    if (happened.kind === 'started') {
      this.test = happened.test;
    }
    if (happened.kind === 'paused') {
      this.paused = happened;
      this.emit('stopped', {
        reason: happened.reason === 'step' ? 'step' : 'breakpoint',
        description: happened.step,
        threadId: THREAD,
        allThreadsStopped: true,
      });
    }
    const said = describe(happened);
    if (said !== undefined) {
      this.output(`${said}\n`, happened.kind === 'error' ? 'stderr' : 'stdout');
    }
  }

  private command(command: 'resume' | 'step'): void {
    if (this.paused && this.child?.stdin?.writable) {
      this.paused = undefined;
      this.child.stdin.write(`${command}\n`);
    }
  }

  /** A file a paused event names, from the folder the run started in. */
  private resolve(file: string): string {
    return path.resolve(this.launch?.cwd ?? process.cwd(), file);
  }

  private output(text: string, category: 'console' | 'stdout' | 'stderr'): void {
    this.emit('output', { category, output: text });
  }

  private emit(event: string, body?: unknown): void {
    this.send({ seq: this.seq++, type: 'event', event, body });
  }

  private respond(request: Message, body?: unknown): void {
    this.send({ seq: this.seq++, type: 'response', request_seq: request.seq, command: request.command, success: true, body });
  }

  private fail(request: Message, message: string): void {
    this.send({ seq: this.seq++, type: 'response', request_seq: request.seq, command: request.command, success: false, message });
  }
}

/** Whether a line has a step slate can pause before: code that isn't a brace. */
export function hasStep(line: string | undefined): boolean {
  if (line === undefined) {
    return false;
  }
  const code = withoutComment(line).trim();
  return code !== '' && code !== '}' && !/^(test|fn|screen|alias|app|import)\b/.test(code);
}

function variable(name: Resolved): { name: string; value: string; variablesReference: number } {
  const selector = name.selector ? `: ${name.selector}` : '';
  return { name: name.name, value: `${name.kind} (line ${name.line})${selector}`, variablesReference: 0 };
}

function quoteArg(arg: string): string {
  return /^[\w@%+=:,./-]+$/.test(arg) ? arg : `'${arg.replace(/'/g, `'\\''`)}'`;
}
