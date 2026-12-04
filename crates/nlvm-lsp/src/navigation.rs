//! Implementations, type definitions, and call/type hierarchies.

use std::collections::{HashMap, HashSet};

use tower_lsp::lsp_types::request::{GotoImplementationResponse, GotoTypeDefinitionResponse};
use tower_lsp::lsp_types::*;

use crate::api::{ApiIndex, ClassCtx, ClassInfo, MemberInfo};
use crate::features::DocState;
use crate::lexer::{token_at, TokenKind};
use crate::refs::{build_state, resolve_token, target_at, Target};
use crate::resolve::{expression_before_dot, lookup_symbol, Origin};

fn class_location(cls: &ClassInfo) -> Option<Location> {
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

fn member_location(cls: &ClassInfo, member: &MemberInfo) -> Option<Location> {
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

/// All classes that directly or transitively extend/implement `fqn`.
pub fn subtypes_of(index: &ApiIndex, fqn: &str) -> Vec<ClassInfo> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut frontier = vec![fqn.to_string()];

    while let Some(parent) = frontier.pop() {
        for cls in index.all() {
            if cls.uri.is_none() {
                continue;
            }
            let matches = cls.extends.as_deref() == Some(parent.as_str())
                || cls.implements.iter().any(|i| i == &parent);
            if matches && seen.insert(cls.fqn.clone()) {
                frontier.push(cls.fqn.clone());
                out.push(cls.clone());
            }
        }
    }
    out
}

pub fn goto_implementation(
    index: &ApiIndex,
    doc: &DocState,
    uri: &Url,
    offset: usize,
) -> Option<GotoImplementationResponse> {
    let (target, _) = target_at(index, doc, uri, offset)?;
    let mut locations = Vec::new();

    match target {
        Target::Class { fqn } => {
            let subs = subtypes_of(index, &fqn);
            if subs.is_empty() {
                if let Some(cls) = index.by_fqn(&fqn) {
                    if cls.modifiers.iter().all(|m| m != "abstract") && cls.kind != "interface" {
                        if let Some(loc) = class_location(cls) {
                            locations.push(loc);
                        }
                    }
                }
            } else {
                locations.extend(subs.iter().filter_map(class_location));
            }
        }
        Target::Member {
            fqn, name, kind, ..
        } if kind == "method" => {
            for sub in subtypes_of(index, &fqn) {
                if let Some(member) = sub.methods.iter().find(|m| m.name == name) {
                    if let Some(loc) = member_location(&sub, member) {
                        locations.push(loc);
                    }
                }
            }
            // An interface method implemented directly has no subtype override;
            // return its own declaration only if it is concrete.
            if locations.is_empty() {
                if let Some(cls) = index.by_fqn(&fqn) {
                    if let Some(member) = cls.methods.iter().find(|m| m.name == name) {
                        if member.modifiers.iter().all(|m| m != "abstract") {
                            if let Some(loc) = member_location(cls, member) {
                                locations.push(loc);
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }

    if locations.is_empty() {
        None
    } else {
        Some(GotoDefinitionResponse::Array(locations))
    }
}

fn type_of_symbol(index: &ApiIndex, doc: &DocState, offset: usize) -> Option<ClassInfo> {
    let idx = token_at(&doc.parsed.tokens, offset)
        .or_else(|| token_at(&doc.parsed.tokens, offset.saturating_sub(1)))?;
    let token = &doc.parsed.tokens[idx];
    if token.kind != TokenKind::Ident && token.text != "this" && token.text != "super" {
        return None;
    }
    let ctx = ClassCtx {
        pkg: doc.parsed.package.clone(),
        imports: doc.parsed.imports.clone(),
        current: doc.cls.clone(),
    };

    // A local declaration is not visible to `lookup_symbol` at its own start.
    if let Some(local) = doc.parsed.locals.iter().find(|l| l.start == token.start) {
        return index.resolve_type(&local.ty, &ctx).cls;
    }

    if idx > 0 && doc.parsed.tokens[idx - 1].text == "." {
        let base = expression_before_dot(
            index,
            &doc.parsed.tokens,
            &doc.text,
            idx - 1,
            &ctx,
            &doc.parsed.locals,
            offset,
        )?;
        if let Some(cls) = &base.ty.cls {
            if let Some((declaring, member)) = index.find_member(cls, &token.text) {
                if member.kind == "field" {
                    return index
                        .resolve_type(
                            member.ty.as_deref().unwrap_or("void"),
                            &ClassCtx::of(Some(&declaring)),
                        )
                        .cls;
                }
            }
        }
        return None;
    }

    let sym = lookup_symbol(index, &token.text, &ctx, &doc.parsed.locals, offset)?;
    if sym.origin == Origin::Class {
        return sym.ty.cls;
    }
    if let Some((declaring, member)) = &sym.member {
        return index
            .resolve_type(
                member.ty.as_deref().unwrap_or("void"),
                &ClassCtx::of(Some(declaring)),
            )
            .cls;
    }
    sym.ty.cls
}

pub fn goto_type_definition(
    index: &ApiIndex,
    doc: &DocState,
    _uri: &Url,
    offset: usize,
) -> Option<GotoTypeDefinitionResponse> {
    type_of_symbol(index, doc, offset)
        .and_then(|cls| class_location(&cls))
        .map(GotoDefinitionResponse::Scalar)
}

/* --------------------------------------------------------- call hierarchy */

fn parsed_method_key(index: &ApiIndex, cls: &ClassInfo, m: &crate::parser::ParsedMethod) -> String {
    let ctx = ClassCtx::of(Some(cls));
    let types = m
        .params
        .iter()
        .map(|p| {
            let ty = index.resolve_type(&p.ty, &ctx);
            let base = ty
                .cls
                .as_ref()
                .map(|c| c.name.clone())
                .unwrap_or_else(|| ty.raw.clone());
            format!("{}{}", base, "[]".repeat(ty.array_dims))
        })
        .collect::<Vec<_>>()
        .join(",");
    format!("{}({})", m.name, types)
}

fn method_target(index: &ApiIndex, cls: &ClassInfo, member: &MemberInfo) -> Target {
    Target::Member {
        fqn: cls.fqn.clone(),
        name: member.name.clone(),
        kind: member.kind.clone(),
        key: index.method_key(cls, member),
    }
}

fn call_item(
    index: &ApiIndex,
    texts: &HashMap<Url, String>,
    target: &Target,
) -> Option<CallHierarchyItem> {
    let (fqn, name) = match target {
        Target::Member {
            fqn, name, kind, ..
        } if kind == "method" => (fqn, name),
        _ => return None,
    };
    let cls = index.by_fqn(fqn)?;
    let member = cls.methods.iter().find(|m| &m.name == name)?;

    let (uri, range, selection) = if let (Some(pos), Some(uri)) = (member.pos, cls.uri.clone()) {
        let text = texts.get(&uri)?;
        let doc = build_state(index, &uri, text);
        let offset = doc.lines.offset(text, pos);
        let (start, end) = doc
            .parsed
            .methods
            .iter()
            .find(|m| m.start == offset)
            .map(|m| {
                let end = m
                    .body_end
                    .and_then(|i| doc.parsed.tokens.get(i))
                    .map(|t| t.end)
                    .unwrap_or(offset + name.len());
                (offset, end)
            })
            .unwrap_or((offset, offset + name.len()));
        (
            uri,
            Range {
                start: doc.lines.position(text, start),
                end: doc.lines.position(text, end),
            },
            Range {
                start: pos,
                end: Position {
                    line: pos.line,
                    character: pos.character + name.chars().count() as u32,
                },
            },
        )
    } else if let (Some(line), Some(uri)) = (member.line, cls.stub_uri.clone()) {
        let pos = Position {
            line: line - 1,
            character: 0,
        };
        (
            uri,
            Range {
                start: pos,
                end: pos,
            },
            Range {
                start: pos,
                end: pos,
            },
        )
    } else {
        return None;
    };

    Some(CallHierarchyItem {
        name: name.clone(),
        kind: SymbolKind::METHOD,
        tags: None,
        detail: Some(member.signature()),
        uri,
        range,
        selection_range: selection,
        data: serde_json::to_value(target).ok(),
    })
}

pub fn prepare_call_hierarchy(
    index: &ApiIndex,
    doc: &DocState,
    uri: &Url,
    offset: usize,
    texts: &HashMap<Url, String>,
) -> Option<Vec<CallHierarchyItem>> {
    let (target, _) = target_at(index, doc, uri, offset)?;
    call_item(index, texts, &target).map(|item| vec![item])
}

fn target_from_item(item: &CallHierarchyItem) -> Option<Target> {
    serde_json::from_value(item.data.clone()?).ok()
}

pub fn incoming_calls(
    index: &ApiIndex,
    texts: &HashMap<Url, String>,
    item: &CallHierarchyItem,
) -> Option<Vec<CallHierarchyIncomingCall>> {
    let target = target_from_item(item)?;
    let mut groups: HashMap<(Url, usize), (CallHierarchyItem, Vec<Range>)> = HashMap::new();

    for (uri, text) in texts {
        let doc = build_state(index, uri, text);
        let declarations: HashSet<usize> = doc.parsed.methods.iter().map(|m| m.start).collect();

        for (i, token) in doc.parsed.tokens.iter().enumerate() {
            if token.kind != TokenKind::Ident
                || doc.parsed.tokens.get(i + 1).map(|t| t.text.as_str()) != Some("(")
                || declarations.contains(&token.start)
            {
                continue;
            }
            let found = match resolve_token(index, &doc, uri, i) {
                Some(t) => t,
                None => continue,
            };
            if found != target {
                continue;
            }
            let caller = match doc.parsed.methods.iter().find(|m| {
                m.body_start.map(|s| s <= i).unwrap_or(false)
                    && m.body_end.map(|e| i <= e).unwrap_or(false)
            }) {
                Some(m) => m,
                None => continue,
            };
            let cls = match &doc.cls {
                Some(c) => c,
                None => continue,
            };
            let caller_target = Target::Member {
                fqn: cls.fqn.clone(),
                name: caller.name.clone(),
                kind: "method".into(),
                key: parsed_method_key(index, cls, caller),
            };
            let caller_item = match call_item(index, texts, &caller_target) {
                Some(i) => i,
                None => continue,
            };
            let range = Range {
                start: doc.lines.position(&doc.text, token.start),
                end: doc.lines.position(&doc.text, token.end),
            };
            let entry = groups
                .entry((uri.clone(), caller.start))
                .or_insert_with(|| (caller_item, Vec::new()));
            entry.1.push(range);
        }
    }

    let mut out: Vec<CallHierarchyIncomingCall> = groups
        .into_values()
        .map(|(from, mut from_ranges)| {
            from_ranges.sort_by_key(|r| (r.start.line, r.start.character));
            from_ranges.dedup();
            CallHierarchyIncomingCall { from, from_ranges }
        })
        .collect();
    out.sort_by(|a, b| a.from.name.cmp(&b.from.name));
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

pub fn outgoing_calls(
    index: &ApiIndex,
    texts: &HashMap<Url, String>,
    item: &CallHierarchyItem,
) -> Option<Vec<CallHierarchyOutgoingCall>> {
    let target = target_from_item(item)?;
    let (fqn, name) = match &target {
        Target::Member {
            fqn, name, kind, ..
        } if kind == "method" => (fqn.clone(), name.clone()),
        _ => return None,
    };
    let cls = index.by_fqn(&fqn)?;
    let uri = cls.uri.clone()?;
    let text = texts.get(&uri)?;
    let doc = build_state(index, &uri, text);
    let offset = cls
        .methods
        .iter()
        .find(|m| m.name == name)
        .and_then(|m| m.pos)
        .map(|pos| doc.lines.offset(text, pos))?;
    let body = doc.parsed.methods.iter().find(|m| m.start == offset)?;
    let (start, end) = (body.body_start?, body.body_end?);
    let ctx = ClassCtx {
        pkg: doc.parsed.package.clone(),
        imports: doc.parsed.imports.clone(),
        current: doc.cls.clone(),
    };

    let mut groups: HashMap<(String, String), (CallHierarchyItem, Vec<Range>)> = HashMap::new();
    for i in start + 1..end {
        let token = &doc.parsed.tokens[i];
        if token.kind != TokenKind::Ident
            || doc.parsed.tokens.get(i + 1).map(|t| t.text.as_str()) != Some("(")
        {
            continue;
        }

        let callee = if i > 0 && doc.parsed.tokens[i - 1].text == "." {
            expression_before_dot(
                index,
                &doc.parsed.tokens,
                &doc.text,
                i - 1,
                &ctx,
                &doc.parsed.locals,
                token.start,
            )
            .and_then(|base| base.ty.cls)
            .and_then(|cls| index.find_member(&cls, &token.text))
        } else {
            lookup_symbol(index, &token.text, &ctx, &doc.parsed.locals, token.start)
                .and_then(|sym| sym.member)
        };

        let (declaring, member) = match callee {
            Some(c) if c.1.kind == "method" => c,
            _ => continue,
        };
        let callee_target = method_target(index, &declaring, &member);
        let callee_item = match call_item(index, texts, &callee_target) {
            Some(i) => i,
            None => continue,
        };
        let range = Range {
            start: doc.lines.position(&doc.text, token.start),
            end: doc.lines.position(&doc.text, token.end),
        };
        let key = (declaring.fqn.clone(), member.name.clone());
        let entry = groups
            .entry(key)
            .or_insert_with(|| (callee_item, Vec::new()));
        entry.1.push(range);
    }

    let mut out: Vec<CallHierarchyOutgoingCall> = groups
        .into_values()
        .map(|(to, mut from_ranges)| {
            from_ranges.sort_by_key(|r| (r.start.line, r.start.character));
            from_ranges.dedup();
            CallHierarchyOutgoingCall { to, from_ranges }
        })
        .collect();
    out.sort_by(|a, b| a.to.name.cmp(&b.to.name));
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/* --------------------------------------------------------- type hierarchy */

fn type_item(
    index: &ApiIndex,
    texts: &HashMap<Url, String>,
    fqn: &str,
) -> Option<TypeHierarchyItem> {
    let cls = index.by_fqn(fqn)?;
    let (uri, range, selection) = if let (Some(pos), Some(uri)) = (cls.pos, cls.uri.clone()) {
        let text = texts.get(&uri)?;
        let doc = build_state(index, &uri, text);
        let offset = doc.lines.offset(text, pos);
        let end = doc
            .parsed
            .body_end
            .min(doc.parsed.tokens.len().saturating_sub(1));
        (
            uri,
            Range {
                start: pos,
                end: doc.lines.position(
                    text,
                    doc.parsed.tokens.get(end).map(|t| t.end).unwrap_or(offset),
                ),
            },
            Range {
                start: pos,
                end: Position {
                    line: pos.line,
                    character: pos.character + cls.name.chars().count() as u32,
                },
            },
        )
    } else if let (Some(line), Some(uri)) = (cls.decl_line, cls.stub_uri.clone()) {
        let pos = Position {
            line: line - 1,
            character: 0,
        };
        (
            uri,
            Range {
                start: pos,
                end: pos,
            },
            Range {
                start: pos,
                end: pos,
            },
        )
    } else {
        return None;
    };

    Some(TypeHierarchyItem {
        name: cls.name.clone(),
        kind: if cls.kind == "interface" {
            SymbolKind::INTERFACE
        } else {
            SymbolKind::CLASS
        },
        tags: None,
        detail: Some(cls.fqn.clone()),
        uri,
        range,
        selection_range: selection,
        data: serde_json::to_value(Target::Class {
            fqn: cls.fqn.clone(),
        })
        .ok(),
    })
}

pub fn prepare_type_hierarchy(
    index: &ApiIndex,
    doc: &DocState,
    uri: &Url,
    offset: usize,
    texts: &HashMap<Url, String>,
) -> Option<Vec<TypeHierarchyItem>> {
    let (target, _) = target_at(index, doc, uri, offset)?;
    let fqn = match target {
        Target::Class { fqn } => fqn,
        Target::Member { fqn, .. } => fqn,
        _ => return None,
    };
    type_item(index, texts, &fqn).map(|i| vec![i])
}

pub fn type_supertypes(
    index: &ApiIndex,
    texts: &HashMap<Url, String>,
    item: &TypeHierarchyItem,
) -> Option<Vec<TypeHierarchyItem>> {
    let target: Target = serde_json::from_value(item.data.clone()?).ok()?;
    let fqn = match target {
        Target::Class { fqn } => fqn,
        Target::Member { fqn, .. } => fqn,
        _ => return None,
    };
    let cls = index.by_fqn(&fqn)?;
    let mut out = Vec::new();
    if let Some(parent) = &cls.extends {
        if let Some(i) = type_item(index, texts, parent) {
            out.push(i);
        }
    }
    for iface in &cls.implements {
        if let Some(i) = type_item(index, texts, iface) {
            out.push(i);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

pub fn type_subtypes(
    index: &ApiIndex,
    texts: &HashMap<Url, String>,
    item: &TypeHierarchyItem,
) -> Option<Vec<TypeHierarchyItem>> {
    let target: Target = serde_json::from_value(item.data.clone()?).ok()?;
    let fqn = match target {
        Target::Class { fqn } => fqn,
        Target::Member { fqn, .. } => fqn,
        _ => return None,
    };
    let subs: Vec<TypeHierarchyItem> = subtypes_of(index, &fqn)
        .iter()
        .filter_map(|c| type_item(index, texts, &c.fqn))
        .collect();
    if subs.is_empty() {
        None
    } else {
        Some(subs)
    }
}
