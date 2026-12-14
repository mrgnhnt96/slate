import assert from 'node:assert/strict';
import { test } from 'node:test';

import { RunReader, describe, driveArgs } from '../src/run';

test('drive arguments name the tests, the app and the breakpoints', () => {
  assert.deepEqual(
    driveArgs({ file: 'a.slate', out: '/o', tests: ['one'], to: 'phone', breakAt: ['/w/a.slate:3'], args: ['--', 'x'] }),
    ['drive', '--steps', 'a.slate', '--out', '/o', '--format', 'ndjson', '-t', 'one', '--to', 'phone', '--break-at', '/w/a.slate:3', '--', 'x'],
  );
});

test('reads events across chunks, and the failed step’s line', () => {
  const reader = new RunReader();
  const first = reader.push('{"event":"run","tests":1,"out":"/o"}\n{"event":"test","name":"t","fi');
  assert.deepEqual(first, [{ kind: 'run', tests: 1, out: '/o', seed: undefined }]);
  const rest = reader.push(
    'le":"a.slate"}\n' +
      '{"event":"step","test":"t","index":1,"step":"tap #a","line":4,"status":"passed","duration_ms":3}\n' +
      '{"event":"step","test":"t","index":2,"step":"expect #b","line":5,"status":"failed","duration_ms":3,"problem":{"kind":"expect","message":"no","expected":"1","actual":"2"}}\n' +
      'not json\n' +
      '{"event":"test_end","name":"t","file":"a.slate","status":"failed","duration_ms":9,"failed_step":2,"problem":{"kind":"expect","message":"no","expected":"1","actual":"2"}}\n' +
      '{"event":"run_end","duration_ms":10,"report":"/o/report.html"}',
  );
  assert.equal(rest[0].kind, 'started');
  assert.deepEqual(rest[3], { kind: 'output', text: 'not json' });
  const ended = rest[4];
  assert.equal(ended.kind, 'ended');
  assert.equal(ended.kind === 'ended' && ended.line, 5);
  assert.deepEqual(reader.end(), [{ kind: 'finished', durationMs: 10, summary: undefined, report: '/o/report.html' }]);
  assert.equal(describe(ended), '✗ t (0.0s)\n    no');
});

test('reads a pause', () => {
  const paused = new RunReader().read(
    '{"event":"paused","reason":"breakpoint","test":"t","file":"a.slate","line":4,"step":"tap send","resolved":[{"name":"send","kind":"alias","line":1,"selector":"button \\"Send\\""}]}',
  );
  assert.deepEqual(paused, {
    kind: 'paused',
    reason: 'breakpoint',
    test: 't',
    file: 'a.slate',
    line: 4,
    step: 'tap send',
    resolved: [{ name: 'send', kind: 'alias', line: 1, selector: 'button "Send"' }],
  });
});
