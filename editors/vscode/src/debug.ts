// Debugging .slate files: the `slate` debug type, its configurations filled
// in from the settings, and the inline adapter.

import * as path from 'node:path';
import * as vscode from 'vscode';

import { LaunchArgs, Message, SlateDebugSession } from './debugAdapter';
import { Happened } from './run';

/** Who hears a debug run's events, by the `hearer` its configuration names. */
const hearers = new Map<string, (happened: Happened) => void>();

export function hearDebugRun(id: string, hear: (happened: Happened) => void): vscode.Disposable {
  hearers.set(id, hear);
  return new vscode.Disposable(() => hearers.delete(id));
}

export function registerDebugger(context: vscode.ExtensionContext): void {
  context.subscriptions.push(
    vscode.debug.registerDebugConfigurationProvider('slate', new Configurations(context)),
    vscode.debug.registerDebugAdapterDescriptorFactory('slate', {
      createDebugAdapterDescriptor(session) {
        const hear = hearers.get(session.configuration.hearer);
        return new vscode.DebugAdapterInlineImplementation(new Adapter(hear));
      },
    }),
  );
}

class Configurations implements vscode.DebugConfigurationProvider {
  constructor(private readonly context: vscode.ExtensionContext) {}

  resolveDebugConfiguration(
    folder: vscode.WorkspaceFolder | undefined,
    config: vscode.DebugConfiguration,
  ): vscode.DebugConfiguration | undefined {
    // F5 with no launch.json: the .slate file in the editor.
    if (!config.type && !config.request && !config.name) {
      const editor = vscode.window.activeTextEditor;
      if (editor?.document.languageId !== 'slate') {
        void vscode.window.showInformationMessage('Open a .slate file to debug it.');
        return undefined;
      }
      config = { type: 'slate', request: 'launch', name: 'Debug Slate tests', program: editor.document.uri.fsPath };
    }
    if (!config.program) {
      void vscode.window.showInformationMessage('A Slate debug configuration needs a program: the .slate file to run.');
      return undefined;
    }
    const settings = vscode.workspace.getConfiguration('slate', folder);
    const program = path.resolve(folder?.uri.fsPath ?? '', config.program);
    const storage = this.context.storageUri ?? this.context.globalStorageUri;
    const launch: LaunchArgs = {
      program,
      test: config.test,
      to: config.to || settings.get<string>('drive.to') || undefined,
      args: config.args,
      slatePath: settings.get<string>('path') || 'slate',
      out: path.join(storage.fsPath, 'debug', new Date().toISOString().replace(/[:.]/g, '-')),
      cwd: folder?.uri.fsPath ?? path.dirname(program),
    };
    return { ...config, ...launch };
  }
}

class Adapter implements vscode.DebugAdapter {
  private readonly sent = new vscode.EventEmitter<vscode.DebugProtocolMessage>();
  readonly onDidSendMessage = this.sent.event;
  private readonly session: SlateDebugSession;

  constructor(hear?: (happened: Happened) => void) {
    this.session = new SlateDebugSession((message: Message) => this.sent.fire(message), undefined, hear);
  }

  handleMessage(message: vscode.DebugProtocolMessage): void {
    this.session.handle(message as Message);
  }

  dispose(): void {
    this.session.stop();
    this.sent.dispose();
  }
}
