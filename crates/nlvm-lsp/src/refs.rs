//! Find references, rename and document highlights.
//!
//! Resolution is shared with completion/hover: an occurrence is matched by the
//! declaration it resolves to, not by its text. That makes shadowed locals and
//! inherited members behave correctly.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use tower_lsp::lsp_types::*;

use crate::api::{ApiIndex, ClassCtx, ClassInfo};
use crate::features::DocState;
use crate::lexer::{is_keyword, matching_close, token_at, Token, TokenKind};
use crate::parser::parse_script;
use crate::resolve::{expression_before_dot, lookup_symbol, Origin};
use crate::textutil::{range, LineIndex};
use crate::workspace::class_info;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
    Local {
        uri: Url,
        decl_start: usize,
    },
    Member {
        fqn: String,
        name: String,
        kind: String,
        key: String,
    },
    Class {
        fqn: String,
    },
}

pub fn build_state(index: &ApiIndex, uri: &Url, text: &str) -> DocState {
    let parsed = parse_script(text);
    let cls = class_info(index, &parsed, uri, text);
    DocState::new(text.to_string(), parsed, cls)
}

pub fn target_at(
    index: &ApiIndex,
    doc: &DocState,
    uri: &Url,
    offset: usize,
) -> Option<(Target, Range)> {
    let idx = token_at(&doc.parsed.tokens, offset)
        .or_else(|| token_at(&doc.parsed.tokens, offset.saturating_sub(1)))?;
    let target = resolve_token(index, doc, uri, idx)?;
    let token = &doc.parsed.tokens[idx];
    Some((target, range(&doc.text, &doc.lines, token.start, token.end)))
}

pub fn resolve_token(index: &ApiIndex, doc: &DocState, uri: &Url, idx: usize) -> Option<Target> {
    let tokens = &doc.parsed.tokens;
    let token = tokens.get(idx)?;
    if token.kind != TokenKind::Ident {
        return None;
    }

    // A declaration token is not visible to `lookup_symbol` at its own start.
    if let Some(local) = doc.parsed.locals.iter().find(|l| l.start == token.start) {
        return Some(Target::Local {
            uri: uri.clone(),
            decl_start: local.start,
        });
    }

    let ctx = ClassCtx {
        pkg: doc.parsed.package.clone(),
        imports: doc.parsed.imports.clone(),
        current: doc.cls.clone(),
    };

    // The class's own name is not in the index unless the file has been
    // opened/indexed, so handle it explicitly.
    if let Some(cls) = &doc.cls {
        if cls.name == token.text {
            return Some(Target::Class {
                fqn: cls.fqn.clone(),
            });
        }
    }

    let argc = argument_count(tokens, idx + 1);

    if idx > 0 && tokens[idx - 1].text == "." {
        let base = expression_before_dot(
            index,
            tokens,
            &doc.text,
            idx - 1,
            &ctx,
            &doc.parsed.locals,
            token.start,
        )?;
        if let Some(cls) = &base.ty.cls {
            if let Some((declaring, member)) = find_member_arity(index, cls, &token.text, argc) {
                return Some(Target::Member {
                    fqn: declaring.fqn.clone(),
                    name: member.name.clone(),
                    kind: member.kind.clone(),
                    key: index.method_key(&declaring, &member),
                });
            }
        }
        return None;
    }

    if let Some(sym) = lookup_symbol(index, &token.text, &ctx, &doc.parsed.locals, token.start) {
        match sym.origin {
            Origin::Local => {
                return sym.local_start.map(|decl_start| Target::Local {
                    uri: uri.clone(),
                    decl_start,
                })
            }
            Origin::This => {
                if let Some(cls) = &sym.ty.cls {
                    return Some(Target::Class {
                        fqn: cls.fqn.clone(),
                    });
                }
            }
            Origin::Super | Origin::Field | Origin::Class => {
                if let Some((declaring, member)) = &sym.member {
                    if member.is_method() {
                        if let Some(current) = &doc.cls {
                            if let Some((declaring, member)) =
                                find_member_arity(index, current, &token.text, argc)
                            {
                                return Some(Target::Member {
                                    fqn: declaring.fqn.clone(),
                                    name: member.name.clone(),
                                    kind: member.kind.clone(),
                                    key: index.method_key(&declaring, &member),
                                });
                            }
                        }
                    }
                    return Some(Target::Member {
                        fqn: declaring.fqn.clone(),
                        name: member.name.clone(),
                        kind: member.kind.clone(),
                        key: index.method_key(declaring, member),
                    });
                }
                if let Some(cls) = &sym.ty.cls {
                    return Some(Target::Class {
                        fqn: cls.fqn.clone(),
                    });
                }
            }
        }
    }

    index
        .resolve_class(&token.text, &ctx.pkg, &ctx.imports)
        .map(|cls| Target::Class { fqn: cls.fqn })
}

pub fn is_api_target(index: &ApiIndex, target: &Target) -> bool {
    match target {
        Target::Local { .. } => false,
        Target::Member { fqn, .. } | Target::Class { fqn } => {
            index.by_fqn(fqn).map(|c| c.uri.is_none()).unwrap_or(true)
        }
    }
}

fn declaration_location(
    index: &ApiIndex,
    texts: &HashMap<Url, String>,
    target: &Target,
) -> Option<Location> {
    match target {
        Target::Local { uri, decl_start } => {
            let text = texts.get(uri)?;
            let lines = LineIndex::new(text);
            let pos = lines.position(text, *decl_start);
            Some(Location {
                uri: uri.clone(),
                range: Range {
                    start: pos,
                    end: pos,
                },
            })
        }
        Target::Member {
            fqn, name, kind, ..
        } => {
            let cls = index.by_fqn(fqn)?;
            let member = cls
                .fields
                .iter()
                .chain(cls.methods.iter())
                .find(|m| &m.name == name && &m.kind == kind)?;
            if let (Some(pos), Some(uri)) = (member.pos, cls.uri.clone()) {
                return Some(Location {
                    uri,
                    range: Range {
                        start: pos,
                        end: pos,
                    },
                });
            }
            if let (Some(line), Some(uri)) = (member.line, cls.stub_uri.clone()) {
                let pos = Position {
                    line: line - 1,
                    character: 0,
                };
                return Some(Location {
                    uri,
                    range: Range {
                        start: pos,
                        end: pos,
                    },
                });
            }
            None
        }
        Target::Class { fqn } => {
            let cls = index.by_fqn(fqn)?;
            if let (Some(pos), Some(uri)) = (cls.pos, cls.uri.clone()) {
                return Some(Location {
                    uri,
                    range: Range {
                        start: pos,
                        end: pos,
                    },
                });
            }
            if let (Some(line), Some(uri)) = (cls.decl_line, cls.stub_uri.clone()) {
                let pos = Position {
                    line: line - 1,
                    character: 0,
                };
                return Some(Location {
                    uri,
                    range: Range {
                        start: pos,
                        end: pos,
                    },
                });
            }
            None
        }
    }
}

/// Every occurrence of `target` in `texts`.
pub fn find_references(
    index: &ApiIndex,
    texts: &HashMap<Url, String>,
    target: &Target,
    include_declaration: bool,
) -> Vec<Location> {
    let mut out = Vec::new();
    let local_uri = match target {
        Target::Local { uri, .. } => Some(uri.clone()),
        _ => None,
    };
    let needle = match target {
        Target::Member { name, .. } => Some(name.as_str()),
        Target::Class { fqn } => Some(fqn.rsplit('.').next().unwrap_or(fqn)),
        Target::Local { .. } => None,
    };

    for (uri, text) in texts {
        if let Some(only) = &local_uri {
            if only != uri {
                continue;
            }
        }
        if let Some(needle) = needle {
            if !text.contains(needle) {
                continue;
            }
        }
        let doc = build_state(index, uri, text);
        for (i, token) in doc.parsed.tokens.iter().enumerate() {
            if token.kind != TokenKind::Ident {
                continue;
            }
            if let Some(found) = resolve_token(index, &doc, uri, i) {
                if &found == target {
                    out.push(Location {
                        uri: uri.clone(),
                        range: range(text, &doc.lines, token.start, token.end),
                    });
                }
            }
        }
    }

    if !include_declaration {
        if let Some(decl) = declaration_location(index, texts, target) {
            out.retain(|loc| !(loc.uri == decl.uri && loc.range.start == decl.range.start));
        }
    }

    out.sort_by(|a, b| {
        a.uri
            .as_str()
            .cmp(b.uri.as_str())
            .then(a.range.start.line.cmp(&b.range.start.line))
            .then(a.range.start.character.cmp(&b.range.start.character))
    });
    out.dedup_by(|a, b| a.uri == b.uri && a.range == b.range);
    out
}

pub fn prepare_rename(
    index: &ApiIndex,
    doc: &DocState,
    uri: &Url,
    offset: usize,
) -> Option<PrepareRenameResponse> {
    let (target, range) = target_at(index, doc, uri, offset)?;
    if is_api_target(index, &target) {
        return None;
    }
    Some(PrepareRenameResponse::Range(range))
}

fn ancestors(index: &ApiIndex, cls: &ClassInfo) -> Vec<ClassInfo> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut stack = Vec::new();
    if let Some(p) = &cls.extends {
        stack.push(p.clone());
    }
    stack.extend(cls.implements.clone());
    while let Some(fqn) = stack.pop() {
        if !seen.insert(fqn.clone()) {
            continue;
        }
        if let Some(c) = index
            .by_fqn(&fqn)
            .cloned()
            .or_else(|| index.find_by_name(&fqn, &[]))
        {
            if let Some(p) = &c.extends {
                stack.push(p.clone());
            }
            stack.extend(c.implements.clone());
            out.push(c);
        }
    }
    out
}

/// A method plus every override/implementation of the same signature.
fn related_method_targets(index: &ApiIndex, fqn: &str, name: &str) -> Vec<Target> {
    let cls = match index.by_fqn(fqn) {
        Some(c) => c.clone(),
        None => return Vec::new(),
    };
    let member = match cls.methods.iter().find(|m| m.name == name) {
        Some(m) => m.clone(),
        None => return Vec::new(),
    };
    let key = index.method_key(&cls, &member);

    let mut classes = vec![cls.clone()];
    classes.extend(ancestors(index, &cls));
    classes.extend(crate::navigation::subtypes_of(index, fqn));

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for c in classes {
        if c.uri.is_none() || !seen.insert(c.fqn.clone()) {
            continue;
        }
        for m in &c.methods {
            if index.method_key(&c, m) == key {
                out.push(Target::Member {
                    fqn: c.fqn.clone(),
                    name: m.name.clone(),
                    kind: m.kind.clone(),
                    key: key.clone(),
                });
            }
        }
    }
    out
}

pub fn rename(
    index: &ApiIndex,
    texts: &HashMap<Url, String>,
    doc: &DocState,
    uri: &Url,
    offset: usize,
    new_name: &str,
) -> Option<WorkspaceEdit> {
    if !is_valid_identifier(new_name) {
        return None;
    }
    let (target, _) = target_at(index, doc, uri, offset)?;
    if is_api_target(index, &target) {
        return None;
    }

    let mut targets = vec![target.clone()];
    if let Target::Member {
        fqn, name, kind, ..
    } = &target
    {
        if kind == "method" {
            let related = related_method_targets(index, fqn, name);
            if !related.is_empty() {
                targets = related;
            }
        }
    }

    let mut locations = Vec::new();
    for t in &targets {
        locations.extend(find_references(index, texts, t, true));
    }
    locations.sort_by(|a, b| {
        a.uri
            .as_str()
            .cmp(b.uri.as_str())
            .then(a.range.start.line.cmp(&b.range.start.line))
            .then(a.range.start.character.cmp(&b.range.start.character))
    });
    locations.dedup_by(|a, b| a.uri == b.uri && a.range == b.range);

    let mut changes: HashMap<Url, Vec<TextEdit>> = HashMap::new();
    for loc in locations {
        changes.entry(loc.uri).or_default().push(TextEdit {
            range: loc.range,
            new_text: new_name.to_string(),
        });
    }
    if changes.is_empty() {
        return None;
    }
    Some(WorkspaceEdit {
        changes: Some(changes),
        document_changes: None,
        change_annotations: None,
    })
}

pub fn is_valid_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    !is_keyword(name)
}

pub fn document_highlights(
    index: &ApiIndex,
    doc: &DocState,
    uri: &Url,
    offset: usize,
) -> Vec<DocumentHighlight> {
    let target = match target_at(index, doc, uri, offset) {
        Some((t, _)) => t,
        None => return Vec::new(),
    };

    let mut out = Vec::new();
    let tokens = &doc.parsed.tokens;
    for (i, token) in tokens.iter().enumerate() {
        if token.kind != TokenKind::Ident {
            continue;
        }
        if resolve_token(index, doc, uri, i).as_ref() != Some(&target) {
            continue;
        }

        let is_decl = doc.parsed.locals.iter().any(|l| l.start == token.start)
            || matches!(&target, Target::Member { .. } | Target::Class { .. })
                && declaration_at(index, doc, &target, token.start);

        let next = tokens.get(i + 1).map(|t| t.text.as_str());
        let prev = if i > 0 {
            tokens[i - 1].text.as_str()
        } else {
            ""
        };
        let writes = matches!(
            next,
            Some(
                "=" | "+="
                    | "-="
                    | "*="
                    | "/="
                    | "%="
                    | "&="
                    | "|="
                    | "^="
                    | "<<="
                    | ">>="
                    | ">>>="
            )
        ) || matches!(next, Some("++" | "--"))
            || matches!(prev, "++" | "--");

        let kind = if writes {
            DocumentHighlightKind::WRITE
        } else if is_decl {
            DocumentHighlightKind::TEXT
        } else {
            DocumentHighlightKind::READ
        };

        out.push(DocumentHighlight {
            range: range(&doc.text, &doc.lines, token.start, token.end),
            kind: Some(kind),
        });
    }
    out
}

fn declaration_at(index: &ApiIndex, doc: &DocState, target: &Target, start: usize) -> bool {
    match target {
        Target::Local { decl_start, .. } => *decl_start == start,
        Target::Member {
            fqn, name, kind, ..
        } => {
            let cls = match index.by_fqn(fqn) {
                Some(c) => c,
                None => return false,
            };
            cls.fields
                .iter()
                .chain(cls.methods.iter())
                .find(|m| &m.name == name && &m.kind == kind)
                .and_then(|m| m.pos)
                .map(|pos| {
                    let p = doc.lines.position(&doc.text, start);
                    p == pos
                })
                .unwrap_or(false)
        }
        Target::Class { fqn } => index
            .by_fqn(fqn)
            .and_then(|c| c.pos)
            .map(|pos| doc.lines.position(&doc.text, start) == pos)
            .unwrap_or(false),
    }
}

fn argument_count(tokens: &[Token], open: usize) -> Option<usize> {
    if tokens.get(open).map(|t| t.text.as_str()) != Some("(") {
        return None;
    }
    let close = matching_close(tokens, open, "(", ")")?;
    let mut depth = 0i32;
    let mut commas = 0usize;
    let mut any = false;
    for t in &tokens[open + 1..close] {
        match t.text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            "," if depth == 0 => commas += 1,
            _ => {}
        }
        if t.text != "," {
            any = true;
        }
    }
    Some(if any { commas + 1 } else { 0 })
}

fn find_member_arity(
    index: &ApiIndex,
    cls: &ClassInfo,
    name: &str,
    argc: Option<usize>,
) -> Option<(ClassInfo, crate::api::MemberInfo)> {
    let candidates: Vec<(ClassInfo, crate::api::MemberInfo)> = index
        .all_members(cls)
        .into_iter()
        .filter(|(_, m)| m.name == name)
        .collect();
    if candidates.is_empty() {
        return None;
    }
    if let Some(argc) = argc {
        if let Some(hit) = candidates
            .iter()
            .find(|(_, m)| m.is_method() && m.params.len() == argc)
        {
            return Some(hit.clone());
        }
    }
    candidates.into_iter().next()
}
