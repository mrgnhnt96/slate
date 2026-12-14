// The app's tree as `slate tree` prints it, and what the tree view and the
// inspector show of a node. Nothing here needs VS Code, so it's tested
// with node:test.

export interface Frame {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface SlateNode {
  ref?: number;
  role: string;
  mac_role?: string;
  id?: string;
  label?: string;
  value?: string;
  hint?: string;
  checked?: boolean;
  selected?: boolean;
  expanded?: boolean;
  frame: Frame;
  enabled: boolean;
  focused: boolean;
  hidden?: boolean;
  clipped?: boolean;
  actions?: string[];
  view?: string;
  source?: string;
  children?: SlateNode[];
}

export interface Tree {
  nodes: SlateNode[];
}

/** A selector the server ranked for a node. */
export interface Ranked {
  selector: string;
  matches: number;
  note: string;
}

/** The node at `path`: child indexes from the tree's top nodes. */
export function nodeAt(tree: Tree, path: number[]): SlateNode | undefined {
  let nodes = tree.nodes;
  let node: SlateNode | undefined;
  for (const index of path) {
    node = nodes[index];
    if (!node) {
      return undefined;
    }
    nodes = node.children ?? [];
  }
  return node;
}

/** The nodes holding the one at `path`, outermost first. */
export function ancestors(tree: Tree, path: number[]): SlateNode[] {
  const found: SlateNode[] = [];
  for (let depth = 1; depth < path.length; depth++) {
    const node = nodeAt(tree, path.slice(0, depth));
    if (node) {
      found.push(node);
    }
  }
  return found;
}

/** How a node reads in one line: `Button #send "Send"`. */
export function title(node: SlateNode): string {
  const parts = [node.role || '?'];
  if (node.id) {
    parts.push(`#${node.id}`);
  }
  if (node.label) {
    parts.push(JSON.stringify(clip(node.label, 60)));
  }
  return parts.join(' ');
}

/** What the tree view shows after a node's title. */
export function description(node: SlateNode): string {
  const parts: string[] = [];
  if (node.value) {
    parts.push(`= ${JSON.stringify(clip(node.value, 40))}`);
  }
  if (node.hidden) {
    parts.push('hidden');
  }
  if (!node.enabled) {
    parts.push('disabled');
  }
  if (node.focused) {
    parts.push('focused');
  }
  return parts.join('  ');
}

/** The node's flags, each on or off, with those it doesn't have left out. */
export function stateRows(node: SlateNode): [string, string][] {
  const rows: [string, string][] = [
    ['enabled', String(node.enabled)],
    ['focused', String(node.focused)],
  ];
  for (const flag of ['checked', 'selected', 'expanded'] as const) {
    if (node[flag] !== undefined) {
      rows.push([flag, String(node[flag])]);
    }
  }
  rows.push(['hidden', String(node.hidden ?? false)], ['clipped', String(node.clipped ?? false)]);
  return rows;
}

export function frameRows(node: SlateNode): [string, string][] {
  const { x, y, width, height } = node.frame;
  return [
    ['x', String(x)],
    ['y', String(y)],
    ['width', String(width)],
    ['height', String(height)],
  ];
}

/** The node's text properties, those it has. */
export function propertyRows(node: SlateNode): [string, string][] {
  const rows: [string, string][] = [['role', node.role]];
  const optional: [string, string | undefined][] = [
    ['mac_role', node.mac_role],
    ['id', node.id],
    ['label', node.label],
    ['value', node.value],
    ['hint', node.hint],
    ['view', node.view],
    ['source', node.source],
    ['actions', node.actions?.length ? node.actions.join(', ') : undefined],
    ['ref', node.ref === undefined ? undefined : String(node.ref)],
    ['children', node.children?.length ? String(node.children.length) : undefined],
  ];
  for (const [name, value] of optional) {
    if (value !== undefined && value !== '') {
      rows.push([name, value]);
    }
  }
  return rows;
}

export function escapeHtml(text: string): string {
  return text.replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]!);
}

function clip(text: string, length: number): string {
  return text.length > length ? `${text.slice(0, length - 1)}…` : text;
}

export interface InspectorPage {
  node?: SlateNode;
  ancestors: SlateNode[];
  /** The selectors, or why there are none. */
  selectors: Ranked[] | string;
  /** Shown in place of a node: no node picked, or no app. */
  empty?: string;
}

/** The inspector's body. Its buttons post `{copy: selector}` and `{reveal: depth}`. */
export function inspectorBody(page: InspectorPage): string {
  const node = page.node;
  if (!node) {
    return `<p class="empty">${escapeHtml(page.empty ?? 'Pick a node in the App tree.')}</p>`;
  }
  const table = (rows: [string, string][]) =>
    `<table>${rows.map(([name, value]) => `<tr><th>${escapeHtml(name)}</th><td>${escapeHtml(value)}</td></tr>`).join('')}</table>`;
  const selectors =
    typeof page.selectors === 'string'
      ? `<p class="empty">${escapeHtml(page.selectors)}</p>`
      : page.selectors.length === 0
        ? '<p class="empty">No selector finds this node by itself.</p>'
        : `<ol class="selectors">${page.selectors
            .map(
              (ranked) =>
                `<li><button class="copy" data-copy="${escapeHtml(ranked.selector)}" title="Copy">Copy</button>` +
                `<code>${escapeHtml(ranked.selector)}</code>` +
                `<span class="note">${ranked.matches === 1 ? 'unique' : `${ranked.matches} match`} · ${escapeHtml(ranked.note)}</span></li>`,
            )
            .join('')}</ol>`;
  const ancestors =
    page.ancestors.length === 0
      ? '<p class="empty">A top node.</p>'
      : `<ol class="ancestors">${page.ancestors
          .map((ancestor, depth) => `<li><a href="#" data-reveal="${depth}">${escapeHtml(title(ancestor))}</a></li>`)
          .join('')}</ol>`;
  return [
    `<h2>${escapeHtml(title(node))}</h2>`,
    `<h3>Selectors</h3>${selectors}`,
    `<h3>Ancestors</h3>${ancestors}`,
    `<h3>State</h3>${table(stateRows(node))}`,
    `<h3>Frame</h3>${table(frameRows(node))}`,
    `<h3>Properties</h3>${table(propertyRows(node))}`,
  ].join('\n');
}
