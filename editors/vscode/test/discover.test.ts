import assert from 'node:assert/strict';
import { test } from 'node:test';

import { findTests, withoutComment } from '../src/discover';

test('finds each test block with its tags and lines', () => {
  const text = [
    'app { run = "open Mail.app" }',
    '',
    'test "sends mail" @smoke @mail {',
    '  for name in ["a", "b"] {',
    '    tap button "Send" // a } here',
    '  }',
    '}',
    '// test "not this" {',
    'test "say \\"hi\\"" {',
    '  tap #hi',
    '}',
  ].join('\n');
  assert.deepEqual(findTests(text), [
    { name: 'sends mail', tags: ['smoke', 'mail'], line: 2, column: 5, endLine: 6 },
    { name: 'say "hi"', tags: [], line: 8, column: 5, endLine: 10 },
  ]);
});

test('an else closes one branch and opens the next', () => {
  const text = ['test "a" {', '  if #a {', '    tap #a', '  } else {', '    tap #b', '  }', '}', 'test "b" {', '}'].join('\n');
  assert.deepEqual(
    findTests(text).map((found) => [found.name, found.endLine]),
    [
      ['a', 6],
      ['b', 8],
    ],
  );
});

test('a comment ends the code, not a // in quotes', () => {
  assert.equal(withoutComment('tap "http://x" // go'), 'tap "http://x" ');
  assert.equal(withoutComment('tap #a'), 'tap #a');
});

test('a data-driven test is one item, with its rows as written', () => {
  const text = [
    'test "signs in as ${u.name}" @smoke for u in file json "users.json" { // each user',
    '  type "${u.name}" into #email',
    '}',
    'test "counts" for n in 1..3 {',
    '}',
    'test "plays for all" {',
    '}',
    'test "seeded" for row in [{ id: 1 }, { id: 2 }] {',
    '}',
  ].join('\n');
  assert.deepEqual(findTests(text), [
    {
      name: 'signs in as ${u.name}',
      tags: ['smoke'],
      line: 0,
      column: 5,
      endLine: 2,
      rows: { row: 'u', over: 'file json "users.json"' },
    },
    { name: 'counts', tags: [], line: 3, column: 5, endLine: 4, rows: { row: 'n', over: '1..3' } },
    { name: 'plays for all', tags: [], line: 5, column: 5, endLine: 6 },
    { name: 'seeded', tags: [], line: 7, column: 5, endLine: 8, rows: { row: 'row', over: '[{ id: 1 }, { id: 2 }]' } },
  ]);
});
