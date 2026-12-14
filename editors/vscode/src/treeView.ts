// The App tree view: the running app's tree as slate-lsp reads it (through
// `slate tree --to <slate.connection>`), read again every few seconds while
// it shows. Picking a node shows it in the inspector.

import * as vscode from 'vscode';
import type { LanguageClient } from 'vscode-languageclient/node';

import type { Inspector } from './inspector';
import { Ranked, SlateNode, Tree, description, nodeAt, title } from './nodes';

/** What `slate/tree` answers. */
export interface TreeAnswer {
  connection: string;
  generation?: number;
  tree?: Tree;
  problem?: string;
}

export interface NodeItem {
  path: number[];
}

export class AppTree implements vscode.TreeDataProvider<NodeItem>, vscode.Disposable {
  private readonly changed = new vscode.EventEmitter<NodeItem | undefined>();
  readonly onDidChangeTreeData = this.changed.event;
  private readonly view: vscode.TreeView<NodeItem>;
  private answer?: TreeAnswer;
  /** The tree as last shown, to skip redrawing one that's the same. */
  private shown = '';
  private timer?: NodeJS.Timeout;
  private reading = false;
  private readonly disposables: vscode.Disposable[] = [];

  constructor(
    private readonly client: () => LanguageClient | undefined,
    private readonly inspector: Inspector,
  ) {
    this.view = vscode.window.createTreeView('slate.tree', { treeDataProvider: this, showCollapseAll: true });
    inspector.onReveal = (path) => this.reveal(path);
    this.disposables.push(
      this.view,
      this.changed,
      this.view.onDidChangeVisibility(() => this.schedule()),
      this.view.onDidChangeSelection((change) => this.picked(change.selection[0])),
      vscode.workspace.onDidChangeConfiguration((change) => {
        if (change.affectsConfiguration('slate.tree.refreshMs')) {
          this.schedule();
        }
      }),
    );
    this.schedule();
  }

  dispose(): void {
    clearTimeout(this.timer);
    this.disposables.forEach((disposable) => disposable.dispose());
  }

  /** Reads the tree now. */
  refresh(): void {
    this.shown = '';
    void this.read();
  }

  getTreeItem(element: NodeItem): vscode.TreeItem {
    const node = this.node(element);
    if (!node) {
      const problem = this.answer?.problem ?? 'Reading the app…';
      const item = new vscode.TreeItem(problem, vscode.TreeItemCollapsibleState.None);
      item.tooltip = `${problem}\n\nConnect an app with \`slate connect\`, or set slate.connection.`;
      item.iconPath = new vscode.ThemeIcon(this.answer?.problem ? 'warning' : 'loading~spin');
      return item;
    }
    const collapsed = node.children?.length
      ? element.path.length < 3
        ? vscode.TreeItemCollapsibleState.Expanded
        : vscode.TreeItemCollapsibleState.Collapsed
      : vscode.TreeItemCollapsibleState.None;
    const item = new vscode.TreeItem(title(node), collapsed);
    item.id = element.path.join('/');
    item.description = description(node);
    item.contextValue = 'node';
    item.tooltip = `${title(node)}\n${node.frame.width}×${node.frame.height} at ${node.frame.x}, ${node.frame.y}`;
    item.iconPath = new vscode.ThemeIcon(node.hidden ? 'eye-closed' : node.id ? 'symbol-key' : 'symbol-misc');
    return item;
  }

  getChildren(element?: NodeItem): NodeItem[] {
    const tree = this.answer?.tree;
    if (!tree) {
      return this.answer || this.view.visible ? [{ path: [] }] : [];
    }
    const nodes = element ? (this.node(element)?.children ?? []) : tree.nodes;
    const base = element?.path ?? [];
    return nodes.map((_, index) => ({ path: [...base, index] }));
  }

  getParent(element: NodeItem): NodeItem | undefined {
    return element.path.length > 1 ? { path: element.path.slice(0, -1) } : undefined;
  }

  /** Copies the best selector for a node. */
  async copySelector(element?: NodeItem): Promise<void> {
    const item = element ?? this.view.selection[0];
    if (!item || !this.node(item)) {
      return;
    }
    const ranked = await this.selectors(item.path);
    if (typeof ranked === 'string' || ranked.length === 0) {
      void vscode.window.showWarningMessage(typeof ranked === 'string' ? ranked : 'No selector finds this node by itself.');
      return;
    }
    await vscode.env.clipboard.writeText(ranked[0].selector);
    void vscode.window.setStatusBarMessage(`Copied ${ranked[0].selector}`, 3000);
  }

  /** Selectors for the node at `path` of the tree shown, best first, or why there are none. */
  async selectors(path: number[]): Promise<Ranked[] | string> {
    const client = this.client();
    const generation = this.answer?.generation;
    if (!client || generation === undefined) {
      return 'The language server isn’t running.';
    }
    try {
      return await client.sendRequest<Ranked[]>('slate/selectors', { generation, path });
    } catch (error) {
      return error instanceof Error ? error.message : String(error);
    }
  }

  private node(element: NodeItem): SlateNode | undefined {
    const tree = this.answer?.tree;
    return tree && element.path.length > 0 ? nodeAt(tree, element.path) : undefined;
  }

  private picked(element?: NodeItem): void {
    const tree = this.answer?.tree;
    if (!tree || !element || !this.node(element)) {
      return;
    }
    void this.inspector.show(tree, element.path, () => this.selectors(element.path));
  }

  private reveal(path: number[]): void {
    void this.view.reveal({ path }, { select: true, focus: true, expand: true });
  }

  /** Reads again after the refresh time, while the view shows. */
  private schedule(): void {
    clearTimeout(this.timer);
    if (!this.view.visible) {
      return;
    }
    void this.read().finally(() => {
      const every = vscode.workspace.getConfiguration('slate').get<number>('tree.refreshMs', 2000);
      if (every > 0 && this.view.visible) {
        clearTimeout(this.timer);
        this.timer = setTimeout(() => this.schedule(), Math.max(every, 250));
      }
    });
  }

  private async read(): Promise<void> {
    const client = this.client();
    if (this.reading || !client?.isRunning()) {
      if (!client?.isRunning()) {
        this.set({ connection: '', problem: 'The Slate language server isn’t running.' });
      }
      return;
    }
    this.reading = true;
    try {
      this.set(await client.sendRequest<TreeAnswer>('slate/tree', {}));
    } catch (error) {
      this.set({ connection: '', problem: error instanceof Error ? error.message : String(error) });
    } finally {
      this.reading = false;
    }
  }

  private set(answer: TreeAnswer): void {
    const shown = JSON.stringify(answer.tree ?? answer.problem);
    const generation = this.answer?.generation;
    this.answer = answer;
    this.view.message = answer.tree ? `${answer.connection}` : undefined;
    if (shown !== this.shown) {
      this.shown = shown;
      this.changed.fire(undefined);
      // The node picked may have moved or gone: show it as it is now.
      const picked = this.view.selection[0];
      if (picked && generation !== answer.generation) {
        this.picked(picked);
      }
    }
  }
}
