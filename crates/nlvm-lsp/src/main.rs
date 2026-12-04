#![allow(deprecated)]

//! NoLimits 2 scripting language server.

mod api;
mod checker;
mod docs;
mod features;
mod lexer;
mod navigation;
mod parser;
mod refs;
mod resolve;
mod textutil;
mod tips;
mod workspace;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use notify::Watcher;
use tokio::sync::RwLock;
use tower_lsp::lsp_types::request::{
    GotoImplementationParams, GotoImplementationResponse, GotoTypeDefinitionParams,
    GotoTypeDefinitionResponse,
};
use tower_lsp::lsp_types::*;
use tower_lsp::{async_trait, jsonrpc::Result, Client, LanguageServer, LspService, Server};

use crate::api::ApiIndex;
use crate::features::DocState;
use crate::parser::parse_script;

#[derive(Debug, Clone)]
struct Settings {
    tips: bool,
    type_checking: crate::checker::TypeChecking,
    ignored: HashSet<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            tips: true,
            type_checking: crate::checker::TypeChecking::Errors,
            ignored: HashSet::new(),
        }
    }
}

impl Settings {
    fn from_value(value: Option<&serde_json::Value>, base: &Settings) -> Self {
        let mut settings = base.clone();
        let diagnostics = value
            .and_then(|v| v.get("nl2"))
            .and_then(|v| v.get("diagnostics"));

        if let Some(tips) = diagnostics
            .and_then(|d| d.get("tips"))
            .and_then(|v| v.as_bool())
        {
            settings.tips = tips;
        } else if let Some(tips) = value
            .and_then(|v| v.get("diagnosticsTips"))
            .and_then(|v| v.as_bool())
        {
            settings.tips = tips;
        }

        if let Some(mode) = diagnostics
            .and_then(|d| d.get("typeChecking"))
            .and_then(|v| v.as_str())
            .or_else(|| {
                value
                    .and_then(|v| v.get("typeChecking"))
                    .and_then(|v| v.as_str())
            })
            .and_then(crate::checker::TypeChecking::parse)
        {
            settings.type_checking = mode;
        }

        if let Some(ignored) = diagnostics
            .and_then(|d| d.get("ignore"))
            .and_then(|v| v.as_array())
            .or_else(|| {
                value
                    .and_then(|v| v.get("ignoredCodes"))
                    .and_then(|v| v.as_array())
            })
        {
            settings.ignored = ignored
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
        }
        settings
    }
}

struct State {
    api: ApiIndex,
    docs: HashMap<Url, DocState>,
    /// Text of every indexed file, used for references/rename.
    texts: HashMap<Url, String>,
    settings: Settings,
}

struct Backend {
    client: Client,
    state: Arc<RwLock<State>>,
    watcher: Mutex<Option<notify::RecommendedWatcher>>,
}

fn collect_nlvm_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if out.len() >= 5000 {
            break;
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || name == "node_modules" {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("nlvm") {
                out.push(path);
            }
        }
    }
    out
}

impl Backend {
    fn new(client: Client) -> Self {
        let classes = api::parse_api(include_str!("../../../data/api.json"));
        Self {
            client,
            state: Arc::new(RwLock::new(State {
                api: ApiIndex::new(classes),
                docs: HashMap::new(),
                texts: HashMap::new(),
                settings: Settings::default(),
            })),
            watcher: Mutex::new(None),
        }
    }

    fn start_watcher(&self, roots: &[PathBuf]) {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher = match notify::recommended_watcher(move |result| {
            let _ = tx.send(result);
        }) {
            Ok(watcher) => watcher,
            Err(error) => {
                let client = self.client.clone();
                tokio::spawn(async move {
                    let _ = client
                        .log_message(
                            MessageType::WARNING,
                            format!("File watching unavailable: {error}"),
                        )
                        .await;
                });
                return;
            }
        };
        for root in roots {
            let _ = watcher.watch(root, notify::RecursiveMode::Recursive);
        }
        if let Ok(mut guard) = self.watcher.lock() {
            *guard = Some(watcher);
        }

        let state = self.state.clone();
        tokio::task::spawn_blocking(move || {
            for result in rx {
                let event = match result {
                    Ok(event) => event,
                    Err(_) => continue,
                };
                for path in event.paths {
                    if path.extension().and_then(|e| e.to_str()) != Some("nlvm") {
                        continue;
                    }
                    let uri = match Url::from_file_path(&path) {
                        Ok(uri) => uri,
                        Err(_) => continue,
                    };
                    if matches!(event.kind, notify::EventKind::Remove(_)) {
                        let mut state = state.blocking_write();
                        state.api.remove_by_uri(&uri);
                        state.texts.remove(&uri);
                        continue;
                    }
                    let text = match std::fs::read_to_string(&path) {
                        Ok(text) => text,
                        Err(_) => continue,
                    };
                    let parsed = parse_script(&text);
                    let mut state = state.blocking_write();
                    state.texts.insert(uri.clone(), text.clone());
                    if let Some(cls) = workspace::class_info(&state.api, &parsed, &uri, &text) {
                        state.api.add(cls);
                    }
                }
            }
        });
    }

    async fn index_workspace_roots(&self, roots: Vec<PathBuf>) {
        let started = std::time::Instant::now();
        let mut indexed = 0usize;
        for root in roots {
            for file in collect_nlvm_files(&root) {
                let text = match std::fs::read_to_string(&file) {
                    Ok(t) => t,
                    Err(_) => continue,
                };
                let uri = match Url::from_file_path(&file) {
                    Ok(u) => u,
                    Err(_) => continue,
                };
                let parsed = parse_script(&text);
                let mut state = self.state.write().await;
                state.texts.insert(uri.clone(), text.clone());
                let cls = workspace::class_info(&state.api, &parsed, &uri, &text);
                if let Some(cls) = cls {
                    state.api.add(cls);
                }
                indexed += 1;
            }
        }
        self.client
            .log_message(
                MessageType::INFO,
                format!(
                    "Indexed {indexed} NLVM file(s) in {} ms",
                    started.elapsed().as_millis()
                ),
            )
            .await;
    }
}

#[async_trait]
impl LanguageServer for Backend {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        let storage = params
            .initialization_options
            .as_ref()
            .and_then(|v| v.get("storagePath"))
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("nlvm-lsp"));

        let settings =
            Settings::from_value(params.initialization_options.as_ref(), &Settings::default());

        {
            let mut state = self.state.write().await;
            state.settings = settings;
            let _ = docs::write_api_stubs(&mut state.api, &storage.join("api-stubs"));
        }

        let mut roots: Vec<PathBuf> = Vec::new();
        if let Some(folders) = &params.workspace_folders {
            for folder in folders {
                if let Ok(path) = folder.uri.to_file_path() {
                    roots.push(path);
                }
            }
        } else if let Some(root) = &params.root_uri {
            if let Ok(path) = root.to_file_path() {
                roots.push(path);
            }
        }
        self.index_workspace_roots(roots.clone()).await;
        self.start_watcher(&roots);

        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Kind(
                    TextDocumentSyncKind::INCREMENTAL,
                )),
                completion_provider: Some(CompletionOptions {
                    resolve_provider: Some(false),
                    trigger_characters: Some(vec![".".into()]),
                    ..Default::default()
                }),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                signature_help_provider: Some(SignatureHelpOptions {
                    trigger_characters: Some(vec!["(".into(), ",".into()]),
                    retrigger_characters: Some(vec![",".into()]),
                    ..Default::default()
                }),
                definition_provider: Some(OneOf::Left(true)),
                implementation_provider: Some(ImplementationProviderCapability::Simple(true)),
                type_definition_provider: Some(TypeDefinitionProviderCapability::Simple(true)),
                references_provider: Some(OneOf::Left(true)),
                document_highlight_provider: Some(OneOf::Left(true)),
                folding_range_provider: Some(FoldingRangeProviderCapability::Simple(true)),
                rename_provider: Some(OneOf::Right(RenameOptions {
                    prepare_provider: Some(true),
                    work_done_progress_options: Default::default(),
                })),
                code_action_provider: Some(CodeActionProviderCapability::Options(
                    CodeActionOptions {
                        code_action_kinds: Some(vec![
                            CodeActionKind::QUICKFIX,
                            CodeActionKind::SOURCE_ORGANIZE_IMPORTS,
                        ]),
                        work_done_progress_options: Default::default(),
                        resolve_provider: Some(false),
                    },
                )),
                call_hierarchy_provider: Some(CallHierarchyServerCapability::Simple(true)),
                workspace: Some(WorkspaceServerCapabilities {
                    workspace_folders: Some(WorkspaceFoldersServerCapabilities {
                        supported: Some(true),
                        change_notifications: Some(OneOf::Left(true)),
                    }),
                    file_operations: None,
                }),
                document_symbol_provider: Some(OneOf::Left(true)),
                workspace_symbol_provider: Some(OneOf::Left(true)),
                type_hierarchy_provider: Some(true),
                semantic_tokens_provider: Some(
                    SemanticTokensServerCapabilities::SemanticTokensOptions(
                        SemanticTokensOptions {
                            legend: SemanticTokensLegend {
                                token_types: features::TOKEN_TYPES
                                    .iter()
                                    .map(|s| SemanticTokenType::new(s))
                                    .collect(),
                                token_modifiers: features::TOKEN_MODIFIERS
                                    .iter()
                                    .map(|s| SemanticTokenModifier::new(s))
                                    .collect(),
                            },
                            full: Some(SemanticTokensFullOptions::Bool(true)),
                            range: None,
                            ..Default::default()
                        },
                    ),
                ),
                ..Default::default()
            },
            server_info: Some(ServerInfo {
                name: "nlvm-lsp".into(),
                version: Some("1.0.0".into()),
            }),
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        self.client
            .log_message(MessageType::INFO, "NoLimits 2 scripting server ready")
            .await;
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    async fn did_change_configuration(&self, params: DidChangeConfigurationParams) {
        let mut state = self.state.write().await;
        let settings = Settings::from_value(Some(&params.settings), &state.settings);
        state.settings = settings.clone();
        let State { api, docs, .. } = &mut *state;
        let updates: Vec<(Url, Vec<Diagnostic>)> = docs
            .iter()
            .map(|(uri, doc)| {
                (
                    uri.clone(),
                    crate::checker::filter_diagnostics(
                        features::diagnostics(api, doc),
                        settings.tips,
                        settings.type_checking,
                        &settings.ignored,
                    ),
                )
            })
            .collect();
        drop(state);

        for (uri, diagnostics) in updates {
            self.client
                .publish_diagnostics(uri, diagnostics, None)
                .await;
        }
    }

    async fn did_change_workspace_folders(&self, params: DidChangeWorkspaceFoldersParams) {
        let mut roots = Vec::new();
        for folder in &params.event.added {
            if let Ok(path) = folder.uri.to_file_path() {
                roots.push(path);
            }
        }
        self.index_workspace_roots(roots.clone()).await;

        if let Ok(mut guard) = self.watcher.lock() {
            if let Some(watcher) = guard.as_mut() {
                for folder in &params.event.added {
                    if let Ok(path) = folder.uri.to_file_path() {
                        let _ = watcher.watch(&path, notify::RecursiveMode::Recursive);
                    }
                }
                for folder in &params.event.removed {
                    if let Ok(path) = folder.uri.to_file_path() {
                        let _ = watcher.unwatch(&path);
                    }
                }
            }
        }

        if params.event.removed.is_empty() {
            return;
        }
        let mut state = self.state.write().await;
        for folder in &params.event.removed {
            let prefix = folder.uri.path().to_string();
            let uris: Vec<Url> = state
                .texts
                .keys()
                .filter(|u| u.path().starts_with(&prefix))
                .cloned()
                .collect();
            for uri in uris {
                state.texts.remove(&uri);
                state.api.remove_by_uri(&uri);
            }
        }
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let uri = params.text_document.uri;
        let text = params.text_document.text;
        let parsed = parse_script(&text);

        let mut state = self.state.write().await;
        let cls = workspace::class_info(&state.api, &parsed, &uri, &text);
        if let Some(cls) = &cls {
            state.api.add(cls.clone());
        }
        let doc = DocState::new(text, parsed, cls);
        let diagnostics = crate::checker::filter_diagnostics(
            features::diagnostics(&state.api, &doc),
            state.settings.tips,
            state.settings.type_checking,
            &state.settings.ignored,
        );
        state.texts.insert(uri.clone(), doc.text.clone());
        state.docs.insert(uri.clone(), doc);
        drop(state);

        self.client
            .publish_diagnostics(uri, diagnostics, None)
            .await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri;
        let mut state = self.state.write().await;
        let State {
            api,
            docs,
            texts,
            settings,
        } = &mut *state;

        let text = {
            let doc = match docs.get_mut(&uri) {
                Some(d) => d,
                None => return,
            };
            for change in params.content_changes {
                match change.range {
                    None => doc.text = change.text,
                    Some(range) => {
                        let start = doc.lines.offset(&doc.text, range.start);
                        let end = doc.lines.offset(&doc.text, range.end);
                        doc.text.replace_range(start..end, &change.text);
                    }
                }
            }
            doc.text.clone()
        };

        let parsed = parse_script(&text);
        let cls = workspace::class_info(api, &parsed, &uri, &text);
        if let Some(cls) = &cls {
            api.add(cls.clone());
        }
        let doc = DocState::new(text, parsed, cls);
        let diagnostics = crate::checker::filter_diagnostics(
            features::diagnostics(api, &doc),
            settings.tips,
            settings.type_checking,
            &settings.ignored,
        );
        texts.insert(uri.clone(), doc.text.clone());
        docs.insert(uri.clone(), doc);
        drop(state);

        self.client
            .publish_diagnostics(uri, diagnostics, None)
            .await;
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        let uri = params.text_document.uri;
        let mut state = self.state.write().await;
        state.docs.remove(&uri);
        if uri.scheme() != "file" {
            state.texts.remove(&uri);
        }
        drop(state);
        self.client.publish_diagnostics(uri, Vec::new(), None).await;
    }

    async fn did_change_watched_files(&self, params: DidChangeWatchedFilesParams) {
        for change in params.changes {
            if !change.uri.path().ends_with(".nlvm") {
                continue;
            }
            match change.typ {
                FileChangeType::DELETED => {
                    let mut state = self.state.write().await;
                    state.api.remove_by_uri(&change.uri);
                    state.texts.remove(&change.uri);
                }
                FileChangeType::CREATED | FileChangeType::CHANGED => {
                    let path = match change.uri.to_file_path() {
                        Ok(p) => p,
                        Err(_) => continue,
                    };
                    let text = match std::fs::read_to_string(&path) {
                        Ok(t) => t,
                        Err(_) => continue,
                    };
                    let parsed = parse_script(&text);
                    let mut state = self.state.write().await;
                    state.texts.insert(change.uri.clone(), text.clone());
                    let cls = workspace::class_info(&state.api, &parsed, &change.uri, &text);
                    if let Some(cls) = cls {
                        state.api.add(cls);
                    }
                }
                _ => {}
            }
        }
    }

    async fn completion(&self, params: CompletionParams) -> Result<Option<CompletionResponse>> {
        let state = self.state.read().await;
        let doc = match state
            .docs
            .get(&params.text_document_position.text_document.uri)
        {
            Some(d) => d,
            None => return Ok(None),
        };
        let offset = doc
            .lines
            .offset(&doc.text, params.text_document_position.position);
        let items = features::completions(&state.api, doc, offset);
        Ok(Some(CompletionResponse::Array(items)))
    }

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let state = self.state.read().await;
        let doc = match state
            .docs
            .get(&params.text_document_position_params.text_document.uri)
        {
            Some(d) => d,
            None => return Ok(None),
        };
        let offset = doc
            .lines
            .offset(&doc.text, params.text_document_position_params.position);
        Ok(features::hover(&state.api, doc, offset))
    }

    async fn signature_help(&self, params: SignatureHelpParams) -> Result<Option<SignatureHelp>> {
        let state = self.state.read().await;
        let doc = match state
            .docs
            .get(&params.text_document_position_params.text_document.uri)
        {
            Some(d) => d,
            None => return Ok(None),
        };
        let offset = doc
            .lines
            .offset(&doc.text, params.text_document_position_params.position);
        Ok(features::signature_help(&state.api, doc, offset))
    }

    async fn document_symbol(
        &self,
        params: DocumentSymbolParams,
    ) -> Result<Option<DocumentSymbolResponse>> {
        let state = self.state.read().await;
        let doc = match state.docs.get(&params.text_document.uri) {
            Some(d) => d,
            None => return Ok(None),
        };
        Ok(Some(DocumentSymbolResponse::Nested(
            features::document_symbols(doc),
        )))
    }

    async fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> Result<Option<GotoDefinitionResponse>> {
        let state = self.state.read().await;
        let uri = &params.text_document_position_params.text_document.uri;
        let doc = match state.docs.get(uri) {
            Some(d) => d,
            None => return Ok(None),
        };
        let offset = doc
            .lines
            .offset(&doc.text, params.text_document_position_params.position);
        Ok(features::definition(&state.api, doc, uri, offset))
    }

    async fn references(&self, params: ReferenceParams) -> Result<Option<Vec<Location>>> {
        let state = self.state.read().await;
        let uri = &params.text_document_position.text_document.uri;
        let doc = match state.docs.get(uri) {
            Some(d) => d,
            None => return Ok(None),
        };
        let offset = doc
            .lines
            .offset(&doc.text, params.text_document_position.position);
        let (target, _) = match refs::target_at(&state.api, doc, uri, offset) {
            Some(t) => t,
            None => return Ok(None),
        };
        Ok(Some(refs::find_references(
            &state.api,
            &state.texts,
            &target,
            params.context.include_declaration,
        )))
    }

    async fn prepare_rename(
        &self,
        params: TextDocumentPositionParams,
    ) -> Result<Option<PrepareRenameResponse>> {
        let state = self.state.read().await;
        let uri = &params.text_document.uri;
        let doc = match state.docs.get(uri) {
            Some(d) => d,
            None => return Ok(None),
        };
        let offset = doc.lines.offset(&doc.text, params.position);
        Ok(refs::prepare_rename(&state.api, doc, uri, offset))
    }

    async fn rename(&self, params: RenameParams) -> Result<Option<WorkspaceEdit>> {
        let state = self.state.read().await;
        let uri = &params.text_document_position.text_document.uri;
        let doc = match state.docs.get(uri) {
            Some(d) => d,
            None => return Ok(None),
        };
        let offset = doc
            .lines
            .offset(&doc.text, params.text_document_position.position);
        if let Some((target, _)) = refs::target_at(&state.api, doc, uri, offset) {
            if refs::is_api_target(&state.api, &target) {
                return Err(tower_lsp::jsonrpc::Error::invalid_params(
                    "NoLimits 2 API members are read-only and cannot be renamed",
                ));
            }
        }
        if !refs::is_valid_identifier(&params.new_name) {
            return Err(tower_lsp::jsonrpc::Error::invalid_params(
                "Not a valid NLVM identifier",
            ));
        }
        Ok(refs::rename(
            &state.api,
            &state.texts,
            doc,
            uri,
            offset,
            &params.new_name,
        ))
    }

    async fn document_highlight(
        &self,
        params: DocumentHighlightParams,
    ) -> Result<Option<Vec<DocumentHighlight>>> {
        let state = self.state.read().await;
        let uri = &params.text_document_position_params.text_document.uri;
        let doc = match state.docs.get(uri) {
            Some(d) => d,
            None => return Ok(None),
        };
        let offset = doc
            .lines
            .offset(&doc.text, params.text_document_position_params.position);
        Ok(Some(refs::document_highlights(
            &state.api, doc, uri, offset,
        )))
    }

    async fn folding_range(&self, params: FoldingRangeParams) -> Result<Option<Vec<FoldingRange>>> {
        let state = self.state.read().await;
        let doc = match state.docs.get(&params.text_document.uri) {
            Some(d) => d,
            None => return Ok(None),
        };
        Ok(Some(features::folding_ranges(doc)))
    }

    async fn code_action(&self, params: CodeActionParams) -> Result<Option<CodeActionResponse>> {
        let state = self.state.read().await;
        let uri = &params.text_document.uri;
        let doc = match state.docs.get(uri) {
            Some(d) => d,
            None => return Ok(None),
        };
        Ok(Some(features::code_actions(
            &state.api,
            doc,
            uri,
            &params,
            &state.texts,
        )))
    }

    async fn goto_implementation(
        &self,
        params: GotoImplementationParams,
    ) -> Result<Option<GotoImplementationResponse>> {
        let state = self.state.read().await;
        let uri = &params.text_document_position_params.text_document.uri;
        let doc = match state.docs.get(uri) {
            Some(d) => d,
            None => return Ok(None),
        };
        let offset = doc
            .lines
            .offset(&doc.text, params.text_document_position_params.position);
        Ok(navigation::goto_implementation(
            &state.api, doc, uri, offset,
        ))
    }

    async fn goto_type_definition(
        &self,
        params: GotoTypeDefinitionParams,
    ) -> Result<Option<GotoTypeDefinitionResponse>> {
        let state = self.state.read().await;
        let uri = &params.text_document_position_params.text_document.uri;
        let doc = match state.docs.get(uri) {
            Some(d) => d,
            None => return Ok(None),
        };
        let offset = doc
            .lines
            .offset(&doc.text, params.text_document_position_params.position);
        Ok(navigation::goto_type_definition(
            &state.api, doc, uri, offset,
        ))
    }

    async fn prepare_call_hierarchy(
        &self,
        params: CallHierarchyPrepareParams,
    ) -> Result<Option<Vec<CallHierarchyItem>>> {
        let state = self.state.read().await;
        let uri = &params.text_document_position_params.text_document.uri;
        let doc = match state.docs.get(uri) {
            Some(d) => d,
            None => return Ok(None),
        };
        let offset = doc
            .lines
            .offset(&doc.text, params.text_document_position_params.position);
        Ok(navigation::prepare_call_hierarchy(
            &state.api,
            doc,
            uri,
            offset,
            &state.texts,
        ))
    }

    async fn incoming_calls(
        &self,
        params: CallHierarchyIncomingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyIncomingCall>>> {
        let state = self.state.read().await;
        Ok(navigation::incoming_calls(
            &state.api,
            &state.texts,
            &params.item,
        ))
    }

    async fn outgoing_calls(
        &self,
        params: CallHierarchyOutgoingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyOutgoingCall>>> {
        let state = self.state.read().await;
        Ok(navigation::outgoing_calls(
            &state.api,
            &state.texts,
            &params.item,
        ))
    }

    async fn prepare_type_hierarchy(
        &self,
        params: TypeHierarchyPrepareParams,
    ) -> Result<Option<Vec<TypeHierarchyItem>>> {
        let state = self.state.read().await;
        let uri = &params.text_document_position_params.text_document.uri;
        let doc = match state.docs.get(uri) {
            Some(d) => d,
            None => return Ok(None),
        };
        let offset = doc
            .lines
            .offset(&doc.text, params.text_document_position_params.position);
        Ok(navigation::prepare_type_hierarchy(
            &state.api,
            doc,
            uri,
            offset,
            &state.texts,
        ))
    }

    async fn supertypes(
        &self,
        params: TypeHierarchySupertypesParams,
    ) -> Result<Option<Vec<TypeHierarchyItem>>> {
        let state = self.state.read().await;
        Ok(navigation::type_supertypes(
            &state.api,
            &state.texts,
            &params.item,
        ))
    }

    async fn subtypes(
        &self,
        params: TypeHierarchySubtypesParams,
    ) -> Result<Option<Vec<TypeHierarchyItem>>> {
        let state = self.state.read().await;
        Ok(navigation::type_subtypes(
            &state.api,
            &state.texts,
            &params.item,
        ))
    }

    async fn semantic_tokens_full(
        &self,
        params: SemanticTokensParams,
    ) -> Result<Option<SemanticTokensResult>> {
        let state = self.state.read().await;
        let doc = match state.docs.get(&params.text_document.uri) {
            Some(d) => d,
            None => return Ok(None),
        };
        let data = features::semantic_tokens(&state.api, doc);
        Ok(Some(SemanticTokensResult::Tokens(SemanticTokens {
            result_id: None,
            data,
        })))
    }

    async fn symbol(
        &self,
        params: WorkspaceSymbolParams,
    ) -> Result<Option<Vec<SymbolInformation>>> {
        let query = params.query.to_lowercase();
        let state = self.state.read().await;
        let mut out = Vec::new();
        for cls in state.api.all() {
            if !query.is_empty() && !cls.name.to_lowercase().contains(&query) {
                continue;
            }
            let uri = match cls.stub_uri.clone().or_else(|| cls.uri.clone()) {
                Some(u) => u,
                None => continue,
            };
            let pos = cls.pos.unwrap_or(Position {
                line: cls.decl_line.unwrap_or(1).saturating_sub(1),
                character: 0,
            });
            out.push(SymbolInformation {
                name: cls.name.clone(),
                kind: if cls.kind == "interface" {
                    SymbolKind::INTERFACE
                } else {
                    SymbolKind::CLASS
                },
                tags: None,
                deprecated: None,
                location: Location {
                    uri,
                    range: Range {
                        start: pos,
                        end: pos,
                    },
                },
                container_name: Some(cls.package.clone()),
            });
        }
        Ok(Some(out))
    }
}

#[tokio::main]
async fn main() {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    let (service, socket) = LspService::new(Backend::new);
    Server::new(stdin, stdout, socket).serve(service).await;
}
