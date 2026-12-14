// The Inspector view: the node picked in the App tree, with its ancestors,
// state, frame and properties, and the selectors that find it to copy.

import * as crypto from 'node:crypto';
import * as vscode from 'vscode';
import type { LanguageClient } from 'vscode-languageclient/node';

import { Ranked, Tree, ancestors, inspectorBody, nodeAt } from './nodes';

export class Inspector implements vscode.WebviewViewProvider {
  static readonly viewId = 'slate.inspector';
  private view?: vscode.WebviewView;
  private body = inspectorBody({ ancestors: [], selectors: [] });
  /** Picks a node's ancestor in the tree, by its path. */
  onReveal: (path: number[]) => void = () => {};
  private path: number[] = [];

  constructor(
    private readonly extension: vscode.Uri,
    private readonly client: () => LanguageClient | undefined,
  ) {}

  resolveWebviewView(view: vscode.WebviewView): void {
    this.view = view;
    view.webview.options = { enableScripts: true, localResourceRoots: [] };
    view.webview.onDidReceiveMessage(async (message: { copy?: string; reveal?: number }) => {
      if (message.copy !== undefined) {
        await vscode.env.clipboard.writeText(message.copy);
        void vscode.window.setStatusBarMessage(`Copied ${message.copy}`, 3000);
      }
      if (message.reveal !== undefined) {
        this.onReveal(this.path.slice(0, message.reveal + 1));
      }
    });
    this.render();
  }

  /** Shows the node at `path`, then its selectors once they come. */
  async show(tree: Tree, path: number[], selectors: () => Promise<Ranked[] | string>): Promise<void> {
    this.path = path;
    const node = nodeAt(tree, path);
    const page = { node, ancestors: ancestors(tree, path) };
    this.body = inspectorBody({ ...page, selectors: 'Finding selectors…' });
    this.render();
    const ranked = await selectors();
    if (this.path === path) {
      this.body = inspectorBody({ ...page, selectors: ranked });
      this.render();
    }
  }

  private render(): void {
    if (!this.view) {
      return;
    }
    const nonce = crypto.randomBytes(16).toString('base64');
    const csp = `default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';`;
    this.view.webview.html = `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="UTF-8">
<meta http-equiv="Content-Security-Policy" content="${csp}">
<style nonce="${nonce}">
  body { font-family: var(--vscode-font-family); font-size: var(--vscode-font-size); color: var(--vscode-foreground); padding: 0 8px 12px; }
  h2 { font-size: 1.1em; margin: 10px 0 4px; word-break: break-word; }
  h3 { font-size: 0.8em; text-transform: uppercase; letter-spacing: 0.04em; color: var(--vscode-descriptionForeground); margin: 14px 0 4px; }
  table { border-collapse: collapse; width: 100%; }
  th { text-align: left; font-weight: normal; color: var(--vscode-descriptionForeground); padding: 1px 8px 1px 0; white-space: nowrap; vertical-align: top; width: 1%; }
  td { padding: 1px 0; word-break: break-word; font-family: var(--vscode-editor-font-family); }
  ol { margin: 0; padding-left: 0; list-style: none; }
  .selectors li { display: grid; grid-template-columns: auto 1fr; gap: 0 6px; align-items: baseline; padding: 3px 0; }
  .selectors code { font-family: var(--vscode-editor-font-family); word-break: break-all; }
  .note { grid-column: 2; font-size: 0.85em; color: var(--vscode-descriptionForeground); }
  .ancestors li { padding: 1px 0; }
  .ancestors li + li { padding-left: 8px; }
  a { color: var(--vscode-textLink-foreground); text-decoration: none; }
  button { font: inherit; font-size: 0.85em; color: var(--vscode-button-secondaryForeground); background: var(--vscode-button-secondaryBackground); border: none; border-radius: 2px; padding: 1px 6px; cursor: pointer; }
  button:hover { background: var(--vscode-button-secondaryHoverBackground); }
  .empty { color: var(--vscode-descriptionForeground); }
</style>
</head>
<body>
${this.body}
<script nonce="${nonce}">
  const vscode = acquireVsCodeApi();
  document.addEventListener('click', (event) => {
    const copy = event.target.closest('[data-copy]');
    if (copy) {
      vscode.postMessage({ copy: copy.dataset.copy });
      copy.textContent = 'Copied';
      setTimeout(() => (copy.textContent = 'Copy'), 1200);
    }
    const reveal = event.target.closest('[data-reveal]');
    if (reveal) {
      event.preventDefault();
      vscode.postMessage({ reveal: Number(reveal.dataset.reveal) });
    }
  });
</script>
</body>
</html>`;
  }
}
