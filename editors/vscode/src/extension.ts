// Slate for VS Code: .slate highlighting, the slate-lsp language server,
// tests in the Test Explorer, breakpoints through `slate drive --break-at`,
// and the running app's tree with an inspector.

import * as vscode from 'vscode';
import { LanguageClient, LanguageClientOptions, ServerOptions } from 'vscode-languageclient/node';

import { registerDebugger } from './debug';
import { Inspector } from './inspector';
import { registerTests } from './testing';
import { AppTree } from './treeView';

let client: LanguageClient | undefined;

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  const output = vscode.window.createOutputChannel('Slate');
  context.subscriptions.push(output);

  client = startClient(output);
  const current = () => client;

  const inspector = new Inspector(context.extensionUri, current);
  const tree = new AppTree(current, inspector);
  context.subscriptions.push(
    vscode.window.registerWebviewViewProvider(Inspector.viewId, inspector),
    tree,
    vscode.commands.registerCommand('slate.tree.refresh', () => tree.refresh()),
    vscode.commands.registerCommand('slate.tree.copySelector', (item) => tree.copySelector(item)),
    vscode.commands.registerCommand('slate.server.restart', async () => {
      await client?.stop();
      client = startClient(output);
      await client.start();
      tree.refresh();
    }),
    vscode.workspace.onDidChangeConfiguration((change) => {
      if (change.affectsConfiguration('slate.server.path')) {
        void vscode.commands.executeCommand('slate.server.restart');
      } else if (change.affectsConfiguration('slate.connection') || change.affectsConfiguration('slate.path')) {
        tree.refresh();
      }
    }),
  );
  registerDebugger(context);
  registerTests(context);

  try {
    await client.start();
  } catch (error) {
    const server = settings().get<string>('server.path', 'slate-lsp');
    void vscode.window
      .showWarningMessage(
        `Slate's language server (${server}) didn't start: ${String(error)}. Install it with \`cargo install --path crates/slate-lsp\` or set slate.server.path.`,
        'Settings',
      )
      .then((choice) => {
        if (choice) {
          void vscode.commands.executeCommand('workbench.action.openSettings', 'slate.server.path');
        }
      });
  }
}

export async function deactivate(): Promise<void> {
  await client?.stop();
}

export function settings(): vscode.WorkspaceConfiguration {
  return vscode.workspace.getConfiguration('slate');
}

function startClient(output: vscode.OutputChannel): LanguageClient {
  const config = settings();
  const server: ServerOptions = { command: config.get<string>('server.path', 'slate-lsp') || 'slate-lsp', args: [] };
  const options: LanguageClientOptions = {
    documentSelector: [{ language: 'slate' }],
    outputChannel: output,
    initializationOptions: {
      slatePath: config.get<string>('path', 'slate'),
      connection: config.get<string>('connection', 'app'),
    },
    // The server reads `slate.path` and `slate.connection` from these.
    synchronize: { configurationSection: 'slate' },
  };
  return new LanguageClient('slate', 'Slate', server, options);
}
