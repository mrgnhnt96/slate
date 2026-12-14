import assert from 'node:assert/strict';
import { test } from 'node:test';

import { SlateNode, Tree, ancestors, inspectorBody, nodeAt, title } from '../src/nodes';

const node = (role: string, more: Partial<SlateNode> = {}): SlateNode => ({
  role,
  frame: { x: 0, y: 0, width: 10, height: 20 },
  enabled: true,
  focused: false,
  ...more,
});

const tree: Tree = {
  nodes: [node('window', { id: 'main', children: [node('list', { children: [node('button', { label: '<b>Send</b>' })] })] })],
};

test('finds a node and its ancestors by path', () => {
  assert.equal(nodeAt(tree, [0, 0, 0])?.role, 'button');
  assert.equal(nodeAt(tree, [0, 3]), undefined);
  assert.deepEqual(ancestors(tree, [0, 0, 0]).map(title), ['window #main', 'list']);
});

test('the inspector escapes what the app says', () => {
  const html = inspectorBody({
    node: nodeAt(tree, [0, 0, 0]),
    ancestors: ancestors(tree, [0, 0, 0]),
    selectors: [{ selector: 'button "<b>Send</b>"', matches: 1, note: 'role and label' }],
  });
  assert.ok(!html.includes('<b>'), html);
  assert.match(html, /data-copy="button &quot;&lt;b&gt;Send&lt;\/b&gt;&quot;"/);
  assert.match(html, /data-reveal="1">list</);
  assert.match(html, /<h3>State<\/h3>/);
  assert.match(html, /<h3>Frame<\/h3>/);
  assert.match(html, /<h3>Properties<\/h3>/);
});

test('says why there are no selectors', () => {
  assert.match(inspectorBody({ node: tree.nodes[0], ancestors: [], selectors: 'the tree changed' }), /the tree changed/);
  assert.match(inspectorBody({ ancestors: [], selectors: [] }), /Pick a node/);
});
