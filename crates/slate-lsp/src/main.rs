//! slate-lsp: a language server for `.slate` test files, over stdin and
//! stdout. Problems as `slate check` finds them, completion, hover that
//! counts what a selector finds in the running app or says where a `${…}`'s
//! value comes from, go to definition and an outline. Two requests of its own feed an editor's tree view:
//!
//! - `slate/tree` `{}` → `{connection, generation, tree}` or
//!   `{connection, problem}`: the running app's tree, read now.
//! - `slate/selectors` `{generation, path}` → `[{selector, matches, note}]`:
//!   selectors that find the node at `path` (child indexes from the tree's
//!   top nodes) of the tree `slate/tree` gave as `generation`, best first.
//!
//! The editor names the `slate` command and the connection in
//! `initializationOptions` or the `slate` settings: `{slatePath, connection}`.

mod app;
mod complete;
mod diagnose;
mod find;
mod hover;
mod rank;
mod scan;
mod stages;
mod text;
mod vars;

use std::collections::HashMap;
use std::error::Error;
use std::time::Duration;

use lsp_server::{Connection, Message, Notification, Request, Response};
use lsp_types::notification::{
    DidChangeConfiguration, DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, Notification as _,
    PublishDiagnostics,
};
use lsp_types::request::{Completion, DocumentSymbolRequest, GotoDefinition, HoverRequest, Request as _};
use lsp_types::{
    CompletionOptions, CompletionResponse, DocumentSymbol, DocumentSymbolResponse, GotoDefinitionResponse, Hover,
    HoverContents, HoverProviderCapability, Location, MarkupContent, MarkupKind, OneOf, Position,
    PublishDiagnosticsParams, ServerCapabilities, SymbolKind, TextDocumentSyncCapability, TextDocumentSyncKind, Uri,
};
use serde::Deserialize;
use serde_json::{Value, json};

use app::{App, Source};
use scan::{Kind, Outline, Symbol};

/// How many selectors the inspector is offered.
const RANKED: usize = 8;

/// The editor's settings for the server.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    /// `slate.path` in VS Code's settings.
    #[serde(alias = "path")]
    slate_path: Option<String>,
    connection: Option<String>,
}

struct Server {
    connection: Connection,
    /// Open files' text, by URI.
    files: HashMap<String, (Uri, String)>,
    app: App,
}

fn main() -> Result<(), Box<dyn Error + Sync + Send>> {
    if std::env::args().nth(1).is_some_and(|arg| arg == "--version") {
        println!("slate-lsp {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let (connection, threads) = Connection::stdio();
    let capabilities = ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
        completion_provider: Some(CompletionOptions {
            trigger_characters: Some(vec!["#".into(), ".".into(), "[".into(), ":".into(), " ".into()]),
            ..Default::default()
        }),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        definition_provider: Some(OneOf::Left(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        ..Default::default()
    };
    let init = connection.initialize(serde_json::to_value(capabilities)?)?;
    let settings: Settings = init
        .get("initializationOptions")
        .cloned()
        .and_then(|options| serde_json::from_value(options).ok())
        .unwrap_or_default();
    let source = Source::Slate {
        slate: settings.slate_path.filter(|path| !path.is_empty()).unwrap_or_else(|| "slate".into()),
        connection: settings.connection.filter(|name| !name.is_empty()).unwrap_or_else(|| "app".into()),
    };
    let mut server = Server { connection, files: HashMap::new(), app: App::new(source) };
    server.run()?;
    drop(server);
    threads.join()?;
    Ok(())
}

impl Server {
    fn run(&mut self) -> Result<(), Box<dyn Error + Sync + Send>> {
        while let Ok(message) = self.connection.receiver.recv() {
            match message {
                Message::Request(request) => {
                    if self.connection.handle_shutdown(&request)? {
                        return Ok(());
                    }
                    let id = request.id.clone();
                    let response = match self.request(request) {
                        Ok(result) => Response::new_ok(id, result),
                        Err(problem) => Response::new_err(id, lsp_server::ErrorCode::RequestFailed as i32, problem),
                    };
                    self.connection.sender.send(response.into())?;
                }
                Message::Notification(notification) => self.notified(notification)?,
                Message::Response(_) => {}
            }
        }
        Ok(())
    }

    fn request(&mut self, request: Request) -> Result<Value, String> {
        let method = request.method.clone();
        let params = request.params;
        let result = match method.as_str() {
            HoverRequest::METHOD => {
                let params: lsp_types::HoverParams = read(params)?;
                let place = params.text_document_position_params;
                let found = self.file(&place.text_document.uri).and_then(|source| {
                    let (line, byte) = at(&source, place.position);
                    let path = diagnose::uri_path(place.text_document.uri.as_str());
                    let run = vars::of(path.as_deref());
                    let kept = vars::kept_of(path.as_deref(), &source);
                    let (said, (start, end)) = hover::hole(&source, line, byte, &run, &kept)
                        .or_else(|| hover::hover(&source, line, byte, &mut self.app))?;
                    let lines: Vec<&str> = source.lines().collect();
                    Some(Hover {
                        contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value: said }),
                        range: Some(text::range(&lines, line, start, end)),
                    })
                });
                serde_json::to_value(found)
            }
            Completion::METHOD => {
                let params: lsp_types::CompletionParams = read(params)?;
                let place = params.text_document_position;
                let items = self.file(&place.text_document.uri).map(|source| {
                    let (line, byte) = at(&source, place.position);
                    let path = diagnose::uri_path(place.text_document.uri.as_str());
                    let run = vars::of(path.as_deref());
                    let kept = vars::kept_of(path.as_deref(), &source);
                    // Ids come from a tree already read: completing never waits on the app.
                    complete::hole(&source, line, byte, &run, &kept)
                        .unwrap_or_else(|| complete::complete(&source, line, byte, self.app.last()))
                });
                serde_json::to_value(items.map(CompletionResponse::Array))
            }
            GotoDefinition::METHOD => {
                let params: lsp_types::GotoDefinitionParams = read(params)?;
                let place = params.text_document_position_params;
                let uri = place.text_document.uri;
                let found = self.file(&uri).and_then(|source| {
                    let (line, byte) = at(&source, place.position);
                    let text = source.lines().nth(line)?;
                    let (start, end) = text::name_at(text, byte)?;
                    let outline = Outline::read(&source);
                    let symbol = outline.named(&text[start..end])?;
                    let lines: Vec<&str> = source.lines().collect();
                    let range = text::range(&lines, symbol.line, symbol.name_range.0, symbol.name_range.1);
                    Some(GotoDefinitionResponse::Scalar(Location::new(uri.clone(), range)))
                });
                serde_json::to_value(found)
            }
            DocumentSymbolRequest::METHOD => {
                let params: lsp_types::DocumentSymbolParams = read(params)?;
                let symbols = self.file(&params.text_document.uri).map(|source| {
                    let lines: Vec<&str> = source.lines().collect();
                    let outline = Outline::read(&source);
                    DocumentSymbolResponse::Nested(
                        outline.symbols.iter().map(|symbol| document_symbol(symbol, &lines)).collect(),
                    )
                });
                serde_json::to_value(symbols)
            }
            "slate/tree" => {
                let connection = self.app.connection().to_owned();
                Ok(match self.app.tree(Duration::ZERO) {
                    Ok(tree) => {
                        let tree = serde_json::to_value(tree).map_err(|error| error.to_string())?;
                        json!({"connection": connection, "generation": self.app.generation, "tree": tree})
                    }
                    Err(problem) => json!({"connection": connection, "problem": problem}),
                })
            }
            "slate/selectors" => {
                #[derive(Deserialize)]
                struct Params {
                    generation: u64,
                    path: Vec<usize>,
                }
                let params: Params = read(params)?;
                let tree = self.app.held(params.generation).ok_or("the tree changed: read it again")?;
                serde_json::to_value(rank::rank(tree, &params.path, RANKED))
            }
            _ => return Err(format!("slate-lsp doesn't answer {method}")),
        };
        result.map_err(|error| error.to_string())
    }

    fn notified(&mut self, notification: Notification) -> Result<(), Box<dyn Error + Sync + Send>> {
        match notification.method.as_str() {
            DidOpenTextDocument::METHOD => {
                let params: lsp_types::DidOpenTextDocumentParams = read(notification.params)?;
                let document = params.text_document;
                self.files.insert(document.uri.as_str().to_owned(), (document.uri.clone(), document.text));
                self.publish(&document.uri)?;
            }
            DidChangeTextDocument::METHOD => {
                let params: lsp_types::DidChangeTextDocumentParams = read(notification.params)?;
                let uri = params.text_document.uri;
                // Full sync: the last change is the whole text.
                if let Some(change) = params.content_changes.into_iter().last() {
                    self.files.insert(uri.as_str().to_owned(), (uri.clone(), change.text));
                    self.publish(&uri)?;
                }
            }
            DidCloseTextDocument::METHOD => {
                let params: lsp_types::DidCloseTextDocumentParams = read(notification.params)?;
                let uri = params.text_document.uri;
                self.files.remove(uri.as_str());
                self.send_diagnostics(uri, Vec::new())?;
            }
            DidChangeConfiguration::METHOD => {
                let params: lsp_types::DidChangeConfigurationParams = read(notification.params)?;
                let settings = params.settings.get("slate").cloned().unwrap_or(params.settings);
                let settings: Settings = serde_json::from_value(settings).unwrap_or_default();
                self.app.set(settings.slate_path, settings.connection);
            }
            _ => {}
        }
        Ok(())
    }

    fn file(&self, uri: &Uri) -> Option<String> {
        self.files.get(uri.as_str()).map(|(_, text)| text.clone())
    }

    fn publish(&self, uri: &Uri) -> Result<(), Box<dyn Error + Sync + Send>> {
        let Some(source) = self.file(uri) else {
            return Ok(());
        };
        let open = self
            .files
            .values()
            .filter_map(|(uri, text)| Some((diagnose::clean(&diagnose::uri_path(uri.as_str())?), text.clone())))
            .collect();
        let path = diagnose::uri_path(uri.as_str());
        self.send_diagnostics(uri.clone(), diagnose::diagnose(&source, path.as_deref(), &open))
    }

    fn send_diagnostics(
        &self,
        uri: Uri,
        diagnostics: Vec<lsp_types::Diagnostic>,
    ) -> Result<(), Box<dyn Error + Sync + Send>> {
        let params = PublishDiagnosticsParams { uri, diagnostics, version: None };
        let notification = Notification::new(PublishDiagnostics::METHOD.into(), params);
        self.connection.sender.send(notification.into())?;
        Ok(())
    }
}

/// A request's or notification's params, read.
fn read<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, String> {
    serde_json::from_value(params).map_err(|error| format!("bad params: {error}"))
}

/// A position as a line (from 0) and a byte of it.
fn at(source: &str, position: Position) -> (usize, usize) {
    let line = position.line as usize;
    let text = source.lines().nth(line).unwrap_or_default();
    (line, text::byte_at(text, position.character))
}

#[allow(deprecated)]
fn document_symbol(symbol: &Symbol, lines: &[&str]) -> DocumentSymbol {
    let kind = match symbol.kind {
        Kind::App => SymbolKind::MODULE,
        Kind::Test => SymbolKind::METHOD,
        Kind::Function => SymbolKind::FUNCTION,
        Kind::Screen => SymbolKind::CLASS,
        Kind::Field => SymbolKind::FIELD,
        Kind::Alias => SymbolKind::CONSTANT,
    };
    let last = lines.get(symbol.end_line).map_or(0, |line| line.len());
    let mut range = text::range(lines, symbol.line, 0, 0);
    range.end = text::range(lines, symbol.end_line, 0, last).end;
    let selection = text::range(lines, symbol.line, symbol.name_range.0, symbol.name_range.1);
    DocumentSymbol {
        name: if symbol.name.is_empty() { "app".into() } else { symbol.name.clone() },
        detail: (!symbol.detail.is_empty()).then(|| symbol.detail.clone()),
        kind,
        tags: None,
        deprecated: None,
        range,
        selection_range: selection,
        children: (!symbol.children.is_empty())
            .then(|| symbol.children.iter().map(|child| document_symbol(child, lines)).collect()),
    }
}
