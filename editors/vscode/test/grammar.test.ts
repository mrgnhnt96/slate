import assert from 'node:assert/strict';
import * as fs from 'node:fs';
import * as path from 'node:path';
import { test } from 'node:test';

import * as oniguruma from 'vscode-oniguruma';
import * as textmate from 'vscode-textmate';

const root = path.join(__dirname, '..', '..');

async function grammar(): Promise<textmate.IGrammar> {
  const wasm = fs.readFileSync(require.resolve('vscode-oniguruma/release/onig.wasm')).buffer;
  await oniguruma.loadWASM(wasm);
  const registry = new textmate.Registry({
    onigLib: Promise.resolve({
      createOnigScanner: (sources: string[]) => new oniguruma.OnigScanner(sources),
      createOnigString: (text: string) => new oniguruma.OnigString(text),
    }),
    loadGrammar: async () =>
      textmate.parseRawGrammar(fs.readFileSync(path.join(root, 'syntaxes', 'slate.tmLanguage.json'), 'utf8'), 'slate.tmLanguage.json'),
  });
  const loaded = await registry.loadGrammar('source.slate');
  assert.ok(loaded);
  return loaded;
}

/** The scopes of each token on each line, as `text: scope`. */
function tokens(grammar: textmate.IGrammar, text: string): string[] {
  let stack = textmate.INITIAL;
  const out: string[] = [];
  for (const line of text.split('\n')) {
    const result = grammar.tokenizeLine(line, stack);
    for (const token of result.tokens) {
      const piece = line.slice(token.startIndex, token.endIndex);
      if (piece.trim() !== '') {
        out.push(`${piece.trim()}: ${token.scopes.slice(1).join(' ')}`);
      }
    }
    stack = result.ruleStack;
  }
  return out;
}

test('colours a test file', async () => {
  const said = tokens(
    await grammar(),
    ['// sign in', 'test "signs in" @smoke {', '  type "${user}" into #email', '  wait 2s', '}'].join('\n'),
  );
  const scope = (text: string) => said.find((line) => line.startsWith(`${text}:`));
  assert.match(scope('// sign in') ?? '', /comment/);
  assert.match(scope('test') ?? '', /keyword/);
  assert.match(scope('@smoke') ?? '', /tag|entity|storage/);
  assert.match(scope('${') ?? scope('${user}') ?? '', /interpolation|variable|punctuation/);
  assert.match(scope('#email') ?? '', /entity|constant|variable/);
  assert.match(said.join('\n'), /2s?: [^\n]*numeric/);
});

test('colours return as a keyword', async () => {
  const said = tokens(await grammar(), 'return add(1, 2)');
  assert.ok(said.some((line) => /^return: .*keyword\.control/.test(line)), said.join('\n'));
});

test('colours indexes and ranges', async () => {
  const said = tokens(await grammar(), 'let tag = data.items[-1].tags[1..3]');
  assert.ok(said.some((line) => /^-1: .*numeric/.test(line)), said.join('\n'));
  assert.ok(said.some((line) => /^\.\.: .*operator/.test(line)), said.join('\n'));
  assert.ok(said.some((line) => /^3: .*numeric/.test(line)), said.join('\n'));
});

test('colours if, else if and else', async () => {
  const said = tokens(
    await grammar(),
    [
      'test "t" {',
      '  if #banner is visible within 2s {',
      '    tap #close',
      '  } else if n > 3 {',
      '    shot "x"',
      '  } else {',
      '  }',
      '}',
    ].join('\n'),
  );
  const keywords = said.filter((line) => /keyword\.control\.conditional/.test(line)).map((line) => line.split(':')[0]);
  assert.deepEqual(keywords, ['if', 'else', 'if', 'else']);
  assert.ok(said.some((line) => line.startsWith('#banner:') && /entity|constant|variable/.test(line)), said.join('\n'));
  assert.ok(said.some((line) => line.startsWith('tap:') && /step/.test(line)));
});

test('colours data stages, null and ??', async () => {
  const said = tokens(await grammar(), 'let names = user | keys | join ", " | round 2\nlet nick = user.nick ?? null');
  const scope = (text: string) => said.find((line) => line.startsWith(`${text}:`)) ?? '';
  assert.match(scope('keys'), /support\.function\.stage/, said.join('\n'));
  assert.match(scope('join'), /support\.function\.stage/);
  assert.match(scope('round'), /support\.function\.stage/);
  assert.match(scope('??'), /operator/);
  assert.match(scope('null'), /constant\.language/);
  assert.match(scope('|'), /operator/);
});

test('colours dates, spans, ids and made-up values', async () => {
  const said = tokens(await grammar(), 'let due = now + 3d | format "yyyy-MM-dd"\nlet who = random email\nlet id = uuid\nlet d = date "2026-01-05"');
  assert.ok(said.some((line) => /^now: .*constant\.language/.test(line)), said.join('\n'));
  assert.ok(said.some((line) => /^3d: .*numeric/.test(line)), said.join('\n'));
  assert.ok(said.some((line) => /^format: .*keyword/.test(line)), said.join('\n'));
  assert.ok(said.some((line) => /^uuid: .*constant\.language/.test(line)), said.join('\n'));
  assert.ok(said.some((line) => /^email: .*keyword/.test(line)), said.join('\n'));
  assert.ok(said.some((line) => /^date: .*keyword/.test(line)), said.join('\n'));
});

test('colours shell options', async () => {
  const said = tokens(await grammar(), 'let r = shell result "cat" env { A: 1 } input user timeout 2m');
  for (const word of ['shell', 'result', 'env', 'input']) {
    assert.ok(said.some((line) => new RegExp(`^${word}: .*keyword`).test(line)), said.join('\n'));
  }
});

test('colours like a finger, back, home and tap os', async () => {
  const said = tokens(await grammar(), 'test "t" {\n  tap #allow like a finger\n  back\n  home\n  tap os "Allow"\n}');
  for (const word of ['like', 'finger', 'os']) {
    assert.ok(said.some((line) => new RegExp(`^${word}: .*keyword`).test(line)), said.join('\n'));
  }
  for (const word of ['back', 'home']) {
    assert.ok(said.some((line) => new RegExp(`^${word}: .*step`).test(line)), said.join('\n'));
  }
});

test('colours file, env, log and save', async () => {
  const said = tokens(
    await grammar(),
    ['let u = file json "u.json"', 'let h = env("HOME", "x")', 'log u', 'save u to "out.json"'].join('\n'),
  );
  const has = (pattern: RegExp) => assert.ok(said.some((line) => pattern.test(line)), said.join('\n'));
  has(/^file: .*keyword/);
  has(/^json: .*keyword/);
  has(/^env: .*support\.function/);
  has(/^log: .*keyword\.other\.step/);
  has(/^save: .*keyword\.other\.step/);
  has(/^to: .*keyword/);
});

test('colours http requests', async () => {
  const said = tokens(
    await grammar(),
    'let r = http post "https://api.test/u/${id}" headers { "X-Key": key } body user timeout 5s',
  );
  for (const word of ['http', 'post', 'headers', 'body']) {
    assert.ok(said.some((line) => new RegExp(`^${word}: .*keyword`).test(line)), said.join('\n'));
  }
  assert.ok(said.some((line) => /^id: .*interpolation.*variable/.test(line)), said.join('\n'));
});

test('colours values in text, selectors and commands', async () => {
  const said = tokens(
    await grammar(),
    ['  type "$${x} ${u.name}" into #row-${users[0].id}', '  let out = shell("echo ${who[\\"first name\\"]}")'].join('\n'),
  );
  const has = (pattern: RegExp) => assert.ok(said.some((line) => pattern.test(line)), said.join('\n'));
  has(/^\$\$: .*escape/);
  has(/^u: .*interpolation.*variable/);
  has(/^name: .*interpolation.*variable/);
  has(/^#row-: .*attribute-name\.id/);
  has(/^\$\{: .*attribute-name\.id.*interpolation/);
  has(/^0: .*interpolation.*numeric/);
  has(/^who: .*string.*interpolation.*variable/);
  has(/^\\"first name\\": .*interpolation.*string/);
  assert.ok(!said.some((line) => /^x: .*interpolation/.test(line)), 'a $$ is no ${…}');
});

test('colours a before all block and its values in the tests', async () => {
  const said = tokens(
    await grammar(),
    ['before all {', '  let user = shell json "./seed.sh"', '}', 'test "t" {', '  shell "./check.sh ${user.id}"', '}'].join('\n'),
  );
  const has = (pattern: RegExp) => assert.ok(said.some((line) => pattern.test(line)), said.join('\n'));
  has(/^before: .*keyword/);
  has(/^all: .*keyword/);
  has(/^let: .*storage\.type\.let/);
  has(/^user: .*string.*interpolation.*variable/);
  has(/^id: .*string.*interpolation.*variable/);
});

test('colours a data-driven test: its rows and the ${…} in its name', async () => {
  const said = tokens(await grammar(), 'test "as ${u.name}" @smoke for u in file json "users.json" {');
  const has = (pattern: RegExp) => assert.ok(said.some((line) => pattern.test(line)), said.join('\n'));
  has(/^test: .*keyword\.other\.test/);
  has(/^"as: .*entity\.name\.function\.test/);
  has(/^u: .*entity\.name\.function\.test.*interpolation.*variable/);
  has(/^@smoke: .*entity\.name\.tag/);
  has(/^for: .*keyword\.control\.loop/);
  has(/^u: variable\.other/);
  has(/^in: .*keyword\.control\.loop/);
  has(/^file: .*keyword/);
  has(/^users\.json: .*string/);
});
