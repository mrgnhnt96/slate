import assert from 'node:assert/strict';
import { test } from 'node:test';

import { RowsOutcome, RunReader, describe, driveArgs, placeOf } from '../src/run';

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

test('a row of a data-driven test says its template, and lands under that test', () => {
  const reader = new RunReader();
  const [started, ended] = reader.push(
    '{"event":"test","name":"as ann","file":"a.slate","template":"as ${u.name}"}\n' +
      '{"event":"test_end","name":"as ann","file":"a.slate","template":"as ${u.name}","status":"passed","duration_ms":4}\n',
  );
  assert.deepEqual(started, { kind: 'started', test: 'as ann', file: 'a.slate', template: 'as ${u.name}' });
  assert.equal(ended.kind === 'ended' && ended.template, 'as ${u.name}');
  const names = ['as ${u.name}', 'plain'];
  assert.deepEqual(placeOf(started as { test: string; template?: string }, names), { test: 'as ${u.name}', row: 'as ann' });
  assert.deepEqual(placeOf({ test: 'plain' }, names), { test: 'plain' });
  assert.equal(placeOf({ test: 'gone' }, names), undefined);
  // -t with a row's own name: the explorer runs the row's item, found by it.
  assert.deepEqual(placeOf({ test: 'as ann', template: 'as ${u.name}' }, ['as ann']), { test: 'as ann' });
});

test('a data-driven test takes the worst of its rows', () => {
  const rows = new RowsOutcome();
  rows.add('as ann', 'passed', 3);
  rows.add('as bo', 'skipped', 0);
  assert.equal(rows.status, 'passed');
  assert.equal(rows.message, '2 rows passed');
  rows.add('as cy', 'failed', 5);
  assert.equal(rows.status, 'failed');
  rows.add('as di', 'error', 1);
  assert.equal(rows.status, 'error');
  assert.equal(rows.message, "2 of 4 rows didn't pass: as cy, as di");
  assert.equal(rows.durationMs, 9);
  assert.equal(new RowsOutcome().status, 'skipped');
});
