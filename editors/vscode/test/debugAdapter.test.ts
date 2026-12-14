import assert from 'node:assert/strict';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { test } from 'node:test';

import { Message, SlateDebugSession, hasStep } from '../src/debugAdapter';

// A slate that pauses at the breakpoint it's given, says what it heard on
// stdin, and pauses again on a step.
const FAKE = `#!/bin/sh
echo "$@" > "$(dirname "$0")/args"
echo '{"event":"run","tests":1,"out":"o"}'
echo '{"event":"test","name":"sends","file":"mail.slate"}'
echo '{"event":"paused","reason":"breakpoint","test":"sends","file":"mail.slate","line":3,"step":"tap send","resolved":[{"name":"send","kind":"alias","line":1,"selector":"button \\\\"Send\\\\""}]}'
read first
if [ "$first" = "step" ]; then
  echo '{"event":"paused","reason":"step","test":"sends","file":"mail.slate","line":4,"step":"expect #sent","resolved":[]}'
  read second
fi
echo '{"event":"test_end","name":"sends","file":"mail.slate","status":"passed","duration_ms":5}'
echo '{"event":"run_end","duration_ms":6}'
`;

const SLATE = ['alias send = button "Send"', '', 'test "sends" {', '  tap send', '  expect #sent', '}', ''].join('\n');

function setUp() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'slate-debug-'));
  const slate = path.join(dir, 'slate');
  fs.writeFileSync(slate, FAKE, { mode: 0o755 });
  const program = path.join(dir, 'mail.slate');
  fs.writeFileSync(program, SLATE);
  return { dir, slate, program };
}

/** Drives a session, request by request, and waits on its events. */
class Client {
  readonly messages: Message[] = [];
  private waiting: { test: (message: Message) => boolean; resolve: (message: Message) => void }[] = [];
  private seq = 1;
  readonly session: SlateDebugSession;
  heard: string[] = [];

  constructor() {
    this.session = new SlateDebugSession(
      (message) => {
        this.messages.push(message);
        for (const wait of [...this.waiting]) {
          if (wait.test(message)) {
            this.waiting = this.waiting.filter((other) => other !== wait);
            wait.resolve(message);
          }
        }
      },
      undefined,
      (happened) => this.heard.push(happened.kind),
    );
  }

  request(command: string, args?: unknown): Message {
    const seq = this.seq++;
    this.session.handle({ seq, type: 'request', command, arguments: args });
    const response = this.messages.find((message) => message.type === 'response' && message.request_seq === seq);
    assert.ok(response, `no response to ${command}`);
    return response;
  }

  event(name: string, after = 0): Promise<Message> {
    const seen = this.messages.slice(after).find((message) => message.type === 'event' && message.event === name);
    if (seen) {
      return Promise.resolve(seen);
    }
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`no ${name} event`)), 5000);
      this.waiting.push({
        test: (message) => message.type === 'event' && message.event === name,
        resolve: (message) => {
          clearTimeout(timer);
          resolve(message);
        },
      });
    });
  }
}

test('pauses at a breakpoint, shows where and what names mean, then steps and ends', async () => {
  const { dir, slate, program } = setUp();
  const client = new Client();
  assert.equal(client.request('initialize', { adapterID: 'slate' }).body.supportsConfigurationDoneRequest, true);
  await client.event('initialized');
  client.request('launch', { program, slatePath: slate, out: path.join(dir, 'out'), cwd: dir, test: 'sends' });
  const set = client.request('setBreakpoints', { source: { path: program }, breakpoints: [{ line: 4 }, { line: 6 }] });
  assert.deepEqual(
    set.body.breakpoints.map((breakpoint: { verified: boolean }) => breakpoint.verified),
    [true, false],
  );
  client.request('configurationDone');

  const stopped = await client.event('stopped');
  assert.equal(stopped.body.reason, 'breakpoint');
  const args = fs.readFileSync(path.join(dir, 'args'), 'utf8');
  assert.match(args, new RegExp(`--break-at ${program}:4`));
  assert.match(args, /-t sends/);
  assert.doesNotMatch(args, /:6/);

  const frames = client.request('stackTrace', { threadId: 1 }).body.stackFrames;
  assert.equal(frames[0].line, 3);
  assert.equal(frames[0].source.path, path.join(dir, 'mail.slate'));
  const scopes = client.request('scopes', { frameId: 1 }).body.scopes;
  const variables = client.request('variables', { variablesReference: scopes[0].variablesReference }).body.variables;
  assert.deepEqual(variables, [{ name: 'send', value: 'alias (line 1): button "Send"', variablesReference: 0 }]);

  // Set mid-run: takes effect next run.
  const late = client.request('setBreakpoints', { source: { path: program }, breakpoints: [{ line: 5 }] });
  assert.equal(late.body.breakpoints[0].verified, false);
  assert.equal(client.request('pause', { threadId: 1 }).success, false);

  const before = client.messages.length;
  client.request('next', { threadId: 1 });
  const stepped = await client.event('stopped', before);
  assert.equal(stepped.body.reason, 'step');
  client.request('continue', { threadId: 1 });
  await client.event('terminated');
  assert.equal((await client.event('exited')).body.exitCode, 0);
  assert.ok(client.heard.includes('ended'));
});

test('disconnecting stops a paused run', async () => {
  const { dir, slate, program } = setUp();
  const client = new Client();
  client.request('initialize');
  client.request('setBreakpoints', { source: { path: program }, breakpoints: [{ line: 4 }] });
  client.request('launch', { program, slatePath: slate, out: path.join(dir, 'out'), cwd: dir });
  client.request('configurationDone');
  await client.event('stopped');
  client.request('disconnect');
  await client.event('terminated');
});

test('a missing slate says how to set it', async () => {
  const { dir, program } = setUp();
  const client = new Client();
  client.request('initialize');
  client.request('launch', { program, slatePath: path.join(dir, 'nope'), out: dir, cwd: dir });
  client.request('configurationDone');
  await client.event('terminated');
  const said = client.messages.filter((message) => message.event === 'output').map((message) => message.body.output).join('');
  assert.match(said, /slate\.path/);
});

test('only lines with a step take a breakpoint', () => {
  assert.equal(hasStep('  tap #a'), true);
  assert.equal(hasStep('  }'), false);
  assert.equal(hasStep('import "helpers.slate"'), false);
  assert.equal(hasStep('  // tap'), false);
  assert.equal(hasStep('test "a" {'), false);
  assert.equal(hasStep(''), false);
});
