//! LSP feature implementations.

use std::collections::{HashMap, HashSet};

use tower_lsp::lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CodeActionParams, CompletionItem,
    CompletionItemKind, CreateFile, CreateFileOptions, Diagnostic, DiagnosticSeverity,
    DocumentChangeOperation, DocumentChanges, DocumentSymbol, Documentation, FoldingRange,
    FoldingRangeKind, GotoDefinitionResponse, Hover, HoverContents, InsertTextFormat, Location,
    MarkupContent, MarkupKind, OneOf as LspOneOf, OptionalVersionedTextDocumentIdentifier,
    ParameterInformation, ParameterLabel, Position, Range, ResourceOp, SignatureHelp,
    SignatureInformation, SymbolKind, TextDocumentEdit, TextEdit, Url, WorkspaceEdit,
};

use crate::api::{ApiIndex, ClassCtx, ClassInfo, MemberInfo};
use crate::docs::{class_markdown, member_markdown};
use crate::lexer::{is_primitive, matching_close, token_at, token_index_at, Token, TokenKind};
use crate::parser::ParsedScript;
use crate::resolve::{
    expression_before_dot, lookup_symbol, members_for_completion, visible_locals, Origin,
    SymbolInfo,
};
use crate::textutil::{range, LineIndex};

pub struct DocState {
    pub text: String,
    pub parsed: ParsedScript,
    pub cls: Option<ClassInfo>,
    pub lines: LineIndex,
}

impl DocState {
    pub fn new(text: String, parsed: ParsedScript, cls: Option<ClassInfo>) -> Self {
        let lines = LineIndex::new(&text);
        Self {
            text,
            parsed,
            cls,
            lines,
        }
    }
}

fn md(value: String) -> MarkupContent {
    MarkupContent {
        kind: MarkupKind::Markdown,
        value,
    }
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn word_start(text: &str, offset: usize) -> usize {
    let mut i = offset.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    while i > 0 {
        let c = text[..i].chars().next_back().unwrap_or(' ');
        if !is_ident_char(c) {
            break;
        }
        i -= c.len_utf8();
    }
    i
}

fn prev_word(text: &str, offset: usize) -> Option<&str> {
    let trimmed = text[..offset].trim_end_matches([' ', '\t', '\n', '\r']);
    let end = trimmed.len();
    let mut start = end;
    while start > 0 {
        let c = trimmed[..start].chars().next_back()?;
        if !is_ident_char(c) {
            break;
        }
        start -= c.len_utf8();
    }
    if start < end {
        Some(&trimmed[start..end])
    } else {
        None
    }
}

/* ------------------------------------------------------------- completion */

struct Group {
    name: String,
    kind: String,
    cls: ClassInfo,
    members: Vec<MemberInfo>,
}

fn group_members(list: Vec<(ClassInfo, MemberInfo)>) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    let mut index: HashMap<(String, String), usize> = HashMap::new();
    for (cls, member) in list {
        let key = (member.kind.clone(), member.name.clone());
        if let Some(&i) = index.get(&key) {
            groups[i].members.push(member);
        } else {
            index.insert(key, groups.len());
            groups.push(Group {
                name: member.name.clone(),
                kind: member.kind.clone(),
                cls,
                members: vec![member],
            });
        }
    }
    groups
}

fn member_item(group: &Group) -> CompletionItem {
    let first = &group.members[0];
    let is_field = group.kind == "field";

    let documentation = if group.members.len() == 1 {
        member_markdown(first, Some(&group.cls))
    } else {
        let mut docs = group
            .members
            .iter()
            .map(|m| format!("```nlvm\n{}\n```", m.signature()))
            .collect::<Vec<_>>()
            .join("\n\n");
        if !first.description.is_empty() {
            docs.push_str("\n\n");
            docs.push_str(&first.description);
        }
        docs
    };

    let detail = if is_field {
        format!(
            "{} {}",
            first.ty.clone().unwrap_or_else(|| "?".into()),
            group.name
        )
    } else if group.members.len() > 1 {
        format!("{} overloads", group.members.len())
    } else {
        first.signature()
    };

    CompletionItem {
        label: group.name.clone(),
        kind: Some(if is_field {
            CompletionItemKind::FIELD
        } else {
            CompletionItemKind::METHOD
        }),
        detail: Some(detail),
        documentation: Some(Documentation::MarkupContent(md(documentation))),
        insert_text: Some(if is_field {
            group.name.clone()
        } else {
            format!("{}($0)", group.name)
        }),
        insert_text_format: Some(InsertTextFormat::SNIPPET),
        sort_text: Some(format!(
            "{}{}",
            if is_field { "1" } else { "2" },
            group.name
        )),
        filter_text: Some(group.name.clone()),
        ..Default::default()
    }
}

fn import_edit(index: &ApiIndex, doc: &DocState, cls: &ClassInfo) -> Option<TextEdit> {
    if cls.package.is_empty() || cls.package == "nlvm.lang" || cls.package == doc.parsed.package {
        return None;
    }
    if doc
        .parsed
        .imports
        .iter()
        .any(|i| i == &cls.fqn || i == &format!("{}.*", cls.package))
    {
        return None;
    }
    let (offset, new_text) = if let Some((_, end)) = import_range(doc) {
        (end, format!("\nimport {};", cls.fqn))
    } else if let Some(i) = doc.parsed.tokens.iter().position(|t| t.text == "package") {
        let mut j = i;
        while j < doc.parsed.tokens.len() && doc.parsed.tokens[j].text != ";" {
            j += 1;
        }
        let end = doc.parsed.tokens.get(j).map(|t| t.end).unwrap_or(0);
        (end, format!("\nimport {};", cls.fqn))
    } else {
        (0, format!("import {};\n\n", cls.fqn))
    };
    let _ = index;
    Some(TextEdit {
        range: Range {
            start: doc.lines.position(&doc.text, offset),
            end: doc.lines.position(&doc.text, offset),
        },
        new_text,
    })
}

fn class_item(cls: &ClassInfo, import: Option<TextEdit>) -> CompletionItem {
    CompletionItem {
        label: cls.name.clone(),
        kind: Some(CompletionItemKind::CLASS),
        detail: Some(cls.fqn.clone()),
        documentation: Some(Documentation::MarkupContent(md(class_markdown(cls)))),
        insert_text: Some(cls.name.clone()),
        additional_text_edits: import.map(|edit| vec![edit]),
        sort_text: Some(format!("3{}", cls.name)),
        filter_text: Some(cls.name.clone()),
        ..Default::default()
    }
}

fn keyword_item(word: &str) -> CompletionItem {
    CompletionItem {
        label: word.into(),
        kind: Some(CompletionItemKind::KEYWORD),
        detail: Some("keyword".into()),
        insert_text: Some(word.into()),
        sort_text: Some(format!("4{}", word)),
        ..Default::default()
    }
}

pub fn completions(index: &ApiIndex, doc: &DocState, offset: usize) -> Vec<CompletionItem> {
    let text = &doc.text;
    let ws = word_start(text, offset);
    let before_word = &text[..ws];
    let trimmed = before_word.trim_end_matches([' ', '\t']);

    let line_start = text[..ws].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let current_line = &text[line_start..ws];
    if current_line.trim_start().starts_with("import")
        && current_line
            .trim_start()
            .trim_start_matches("import")
            .trim()
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '*')
    {
        let mut items = Vec::new();
        let mut pkgs: HashSet<String> = HashSet::new();
        for cls in index.all() {
            items.push(CompletionItem {
                label: cls.fqn.clone(),
                kind: Some(CompletionItemKind::CLASS),
                detail: Some(cls.fqn.clone()),
                documentation: Some(Documentation::MarkupContent(md(class_markdown(cls)))),
                insert_text: Some(cls.fqn.clone()),
                sort_text: Some(format!("0{}", cls.fqn)),
                ..Default::default()
            });
            if pkgs.insert(cls.package.clone()) {
                items.push(CompletionItem {
                    label: format!("{}.*", cls.package),
                    kind: Some(CompletionItemKind::MODULE),
                    detail: Some("package".into()),
                    insert_text: Some(format!("{}.*", cls.package)),
                    sort_text: Some(format!("1{}", cls.package)),
                    ..Default::default()
                });
            }
        }
        return items;
    }

    if matches!(prev_word(text, ws), Some("new" | "extends" | "implements")) {
        return index
            .all()
            .map(|cls| class_item(cls, import_edit(index, doc, cls)))
            .collect();
    }

    let ctx = ClassCtx {
        pkg: doc.parsed.package.clone(),
        imports: doc.parsed.imports.clone(),
        current: doc.cls.clone(),
    };

    if trimmed.ends_with('.') {
        let dot_pos = trimmed.len() - 1;
        let mut dot_index = None;
        for i in (0..doc.parsed.tokens.len()).rev() {
            let t = &doc.parsed.tokens[i];
            if t.text == "." && t.start <= dot_pos {
                dot_index = Some(i);
                break;
            }
            if t.end > dot_pos {
                continue;
            }
            if !text[t.end..dot_pos].trim().is_empty() {
                break;
            }
        }
        let dot_index = match dot_index {
            Some(i) => i,
            None => return Vec::new(),
        };
        let base = match expression_before_dot(
            index,
            &doc.parsed.tokens,
            text,
            dot_index,
            &ctx,
            &doc.parsed.locals,
            offset,
        ) {
            Some(b) => b,
            None => return Vec::new(),
        };

        let mut items = Vec::new();
        if base.ty.array_dims > 0 {
            items.push(CompletionItem {
                label: "length".into(),
                kind: Some(CompletionItemKind::FIELD),
                detail: Some("int length".into()),
                insert_text: Some("length".into()),
                sort_text: Some("0length".into()),
                ..Default::default()
            });
        }
        for group in group_members(members_for_completion(
            index,
            &base.ty,
            base.static_ref,
            doc.cls.as_ref(),
        )) {
            items.push(member_item(&group));
        }
        return items;
    }

    let mut items = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for local in visible_locals(&doc.parsed.locals, offset) {
        if let Some(l) = doc.parsed.locals.iter().find(|l| l.name == local.name) {
            let _ = l;
        }
        if !seen.insert(local.name.clone()) {
            continue;
        }
        items.push(CompletionItem {
            label: local.name.clone(),
            kind: Some(CompletionItemKind::VARIABLE),
            detail: Some(local.ty.clone()),
            insert_text: Some(local.name.clone()),
            sort_text: Some(format!("0{}", local.name)),
            ..Default::default()
        });
    }

    let in_body = doc
        .cls
        .as_ref()
        .map(|_| in_class_body(&doc.parsed, offset))
        .unwrap_or(false);

    if let Some(cls) = &doc.cls {
        let members: Vec<(ClassInfo, MemberInfo)> = if in_body {
            cls.fields
                .iter()
                .chain(cls.methods.iter())
                .map(|m| (cls.clone(), m.clone()))
                .collect()
        } else {
            index.all_members(cls)
        };
        let accessible: Vec<_> = members
            .into_iter()
            .filter(|(declaring, member)| index.is_accessible(declaring, member, Some(cls)))
            .collect();
        for group in group_members(accessible) {
            if !seen.insert(group.name.clone()) {
                continue;
            }
            items.push(member_item(&group));
        }
        items.push(CompletionItem {
            label: "this".into(),
            kind: Some(CompletionItemKind::KEYWORD),
            detail: Some(cls.name.clone()),
            insert_text: Some("this".into()),
            sort_text: Some("1this".into()),
            ..Default::default()
        });
        if let Some(parent) = &cls.extends {
            items.push(CompletionItem {
                label: "super".into(),
                kind: Some(CompletionItemKind::KEYWORD),
                detail: Some(parent.clone()),
                insert_text: Some("super".into()),
                sort_text: Some("1super".into()),
                ..Default::default()
            });
        }
    }

    if let Some(cls) = &doc.cls {
        if in_body {
            for item in override_items(index, cls) {
                if seen.insert(item.label.clone()) {
                    items.push(item);
                }
            }
        }
    }

    for cls in index.all() {
        if !seen.insert(cls.name.clone()) {
            continue;
        }
        items.push(class_item(cls, import_edit(index, doc, cls)));
    }

    for word in [
        "bool",
        "byte",
        "short",
        "int",
        "long",
        "char",
        "float",
        "double",
        "void",
        "if",
        "else",
        "for",
        "while",
        "do",
        "switch",
        "case",
        "default",
        "break",
        "continue",
        "return",
        "new",
        "class",
        "interface",
        "extends",
        "implements",
        "import",
        "package",
        "public",
        "private",
        "protected",
        "static",
        "final",
        "abstract",
        "this",
        "super",
        "null",
        "true",
        "false",
    ] {
        items.push(keyword_item(word));
    }

    items
}

fn in_class_body(parsed: &ParsedScript, offset: usize) -> bool {
    let idx = match token_index_at(&parsed.tokens, offset) {
        Some(i) => i,
        None => return false,
    };
    let mut depth = 0i32;
    for token in parsed.tokens.iter().take(idx + 1) {
        match token.text.as_str() {
            "{" => depth += 1,
            "}" => depth -= 1,
            _ => {}
        }
    }
    depth == 1
}

fn ancestor_classes(index: &ApiIndex, cls: &ClassInfo) -> Vec<ClassInfo> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut stack = Vec::new();
    if let Some(parent) = &cls.extends {
        stack.push(parent.clone());
    }
    stack.extend(cls.implements.clone());
    while let Some(fqn) = stack.pop() {
        if !seen.insert(fqn.clone()) {
            continue;
        }
        if let Some(ancestor) = index.by_fqn(&fqn).cloned() {
            if let Some(parent) = &ancestor.extends {
                stack.push(parent.clone());
            }
            stack.extend(ancestor.implements.clone());
            out.push(ancestor);
        }
    }
    out
}

fn override_items(index: &ApiIndex, cls: &ClassInfo) -> Vec<CompletionItem> {
    let mut items = Vec::new();
    let mut own: HashSet<(String, usize)> = cls
        .methods
        .iter()
        .map(|m| (m.name.clone(), m.params.len()))
        .collect();

    for ancestor in ancestor_classes(index, cls) {
        if ancestor.fqn == "nlvm.lang.Object" {
            continue;
        }
        for method in &ancestor.methods {
            if method.is_static()
                || method
                    .modifiers
                    .iter()
                    .any(|m| m == "private" || m == "final")
                || !own.insert((method.name.clone(), method.params.len()))
            {
                continue;
            }
            let ret = method.ty.clone().unwrap_or_else(|| "void".into());
            let params = method
                .params
                .iter()
                .map(|p| format!("{} {}", p.ty, p.name))
                .collect::<Vec<_>>()
                .join(", ");
            let body = match ret.as_str() {
                "void" => "        $0\n".to_string(),
                "bool" => "        $0\n        return false;\n".to_string(),
                "byte" | "short" | "int" | "long" | "char" | "float" | "double" => {
                    "        $0\n        return 0;\n".to_string()
                }
                _ => "        $0\n        return null;\n".to_string(),
            };
            items.push(CompletionItem {
                label: method.name.clone(),
                kind: Some(CompletionItemKind::METHOD),
                detail: Some(format!("override from {}", ancestor.name)),
                documentation: Some(Documentation::MarkupContent(md(member_markdown(
                    method,
                    Some(&ancestor),
                )))),
                insert_text: Some(format!(
                    "public {} {}({}) {{\n{}}}",
                    ret, method.name, params, body
                )),
                insert_text_format: Some(InsertTextFormat::SNIPPET),
                sort_text: Some(format!("5override{}", method.name)),
                filter_text: Some(method.name.clone()),
                ..Default::default()
            });
        }
    }
    items
}

/* ------------------------------------------------------------------ hover */

fn symbol_hover(
    sym: &SymbolInfo,
    text: &str,
    index: &LineIndex,
) -> Option<(String, Option<Range>)> {
    let _ = (text, index);
    match sym.origin {
        Origin::Class => sym.ty.cls.as_ref().map(|c| (class_markdown(c), None)),
        Origin::Local | Origin::This | Origin::Super => {
            Some((format!("`{}` — local variable", sym.ty.display()), None))
        }
        _ => sym
            .member
            .as_ref()
            .map(|(cls, m)| (member_markdown(m, Some(cls)), None)),
    }
}

pub fn hover(index: &ApiIndex, doc: &DocState, offset: usize) -> Option<Hover> {
    let tokens = &doc.parsed.tokens;
    let idx = token_at(tokens, offset).or_else(|| token_at(tokens, offset.saturating_sub(1)))?;
    let token = &tokens[idx];
    if token.kind != TokenKind::Ident && token.kind != TokenKind::Keyword {
        return None;
    }

    let ctx = ClassCtx {
        pkg: doc.parsed.package.clone(),
        imports: doc.parsed.imports.clone(),
        current: doc.cls.clone(),
    };
    let token_range = range(&doc.text, &doc.lines, token.start, token.end);

    if idx > 0 && tokens[idx - 1].text == "." {
        let base = expression_before_dot(
            index,
            tokens,
            &doc.text,
            idx - 1,
            &ctx,
            &doc.parsed.locals,
            offset,
        )?;
        if let Some(cls) = &base.ty.cls {
            if let Some((declaring, member)) = index.find_member(cls, &token.text) {
                if index.is_accessible(&declaring, &member, doc.cls.as_ref()) {
                    return Some(Hover {
                        contents: HoverContents::Markup(md(member_markdown(
                            &member,
                            Some(&declaring),
                        ))),
                        range: Some(token_range),
                    });
                }
                return None;
            }
        }
        // Incomplete code such as `obj.` followed by another token: fall
        // through so keywords and locals still get documentation.
    }

    if let Some(sym) = lookup_symbol(index, &token.text, &ctx, &doc.parsed.locals, offset) {
        if let Some((declaring, member)) = &sym.member {
            if !index.is_accessible(declaring, member, doc.cls.as_ref()) {
                return None;
            }
        }
        if let Some((value, _)) = symbol_hover(&sym, &doc.text, &doc.lines) {
            return Some(Hover {
                contents: HoverContents::Markup(md(value)),
                range: Some(token_range),
            });
        }
    }

    if let Some(cls) = index.resolve_class(&token.text, &ctx.pkg, &ctx.imports) {
        return Some(Hover {
            contents: HoverContents::Markup(md(class_markdown(&cls))),
            range: Some(token_range),
        });
    }

    if is_primitive(&token.text) {
        return Some(Hover {
            contents: HoverContents::Markup(md(format!("`{}` — built-in type", token.text))),
            range: Some(token_range),
        });
    }

    if token.text == "boolean" {
        return Some(Hover {
            contents: HoverContents::Markup(md(
                "`boolean` — Java spelling; NLVM uses `bool`".to_string()
            )),
            range: Some(token_range),
        });
    }

    None
}

/* --------------------------------------------------------- signature help */

fn format_param(ty: &str, name: &str) -> String {
    if name.is_empty() {
        ty.to_string()
    } else {
        format!("{} {}", ty, name)
    }
}

fn signatures_for(name: &str, members: &[MemberInfo]) -> Vec<SignatureInformation> {
    members
        .iter()
        .map(|member| {
            let params: Vec<ParameterInformation> = member
                .params
                .iter()
                .map(|p| ParameterInformation {
                    label: ParameterLabel::Simple(format_param(&p.ty, &p.name)),
                    documentation: None,
                })
                .collect();
            let label = format!(
                "{}({})",
                name,
                params
                    .iter()
                    .map(|p| match &p.label {
                        ParameterLabel::Simple(s) => s.clone(),
                        ParameterLabel::LabelOffsets(_) => String::new(),
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            SignatureInformation {
                label,
                documentation: Some(Documentation::MarkupContent(md(member_markdown(
                    member, None,
                )))),
                parameters: Some(params),
                active_parameter: None,
            }
        })
        .collect()
}

pub fn signature_help(index: &ApiIndex, doc: &DocState, offset: usize) -> Option<SignatureHelp> {
    let tokens = &doc.parsed.tokens;
    let start_idx = token_index_at(tokens, offset)?;

    let mut open = None;
    let mut depth = 0i32;
    let mut i = start_idx as isize;
    while i >= 0 {
        let t = &tokens[i as usize].text;
        if t == ")" {
            depth += 1;
        } else if t == "(" {
            depth -= 1;
            if depth < 0 {
                open = Some(i as usize);
                break;
            }
        }
        i -= 1;
    }
    let open = open?;

    let mut commas = 0;
    let mut inner = 0i32;
    for t in tokens.iter().take(start_idx + 1).skip(open + 1) {
        match t.text.as_str() {
            "(" | "[" | "{" => inner += 1,
            ")" | "]" | "}" => inner -= 1,
            "," if inner == 0 => commas += 1,
            _ => {}
        }
    }

    if open == 0 || tokens[open - 1].kind != TokenKind::Ident {
        return None;
    }
    let name = tokens[open - 1].text.clone();
    let ctx = ClassCtx {
        pkg: doc.parsed.package.clone(),
        imports: doc.parsed.imports.clone(),
        current: doc.cls.clone(),
    };

    let mut candidates: Vec<MemberInfo> = Vec::new();

    if open >= 2 && tokens[open - 2].text == "new" {
        if let Some(cls) = index.resolve_class(&name, &ctx.pkg, &ctx.imports) {
            candidates = cls
                .constructors
                .iter()
                .filter(|c| index.is_accessible(&cls, c, doc.cls.as_ref()))
                .cloned()
                .collect();
        }
    } else if open >= 2 && tokens[open - 2].text == "." {
        if let Some(base) = expression_before_dot(
            index,
            tokens,
            &doc.text,
            open - 2,
            &ctx,
            &doc.parsed.locals,
            offset,
        ) {
            if let Some(cls) = &base.ty.cls {
                candidates = index
                    .all_members(cls)
                    .into_iter()
                    .filter(|(declaring, m)| {
                        m.is_method()
                            && m.name == name
                            && index.is_accessible(declaring, m, doc.cls.as_ref())
                    })
                    .map(|(_, m)| m)
                    .collect();
            }
        }
    } else if let Some(cls) = &doc.cls {
        if name == cls.name {
            candidates = cls
                .constructors
                .iter()
                .filter(|c| index.is_accessible(cls, c, Some(cls)))
                .cloned()
                .collect();
        } else {
            candidates = index
                .all_members(cls)
                .into_iter()
                .filter(|(declaring, m)| {
                    m.is_method() && m.name == name && index.is_accessible(declaring, m, Some(cls))
                })
                .map(|(_, m)| m)
                .collect();
        }
    }

    if candidates.is_empty() {
        return None;
    }

    let has_args = tokens
        .iter()
        .take(start_idx + 1)
        .skip(open + 1)
        .any(|t| t.text != ",");
    let arg_count = if has_args { commas + 1 } else { 0 };
    let chosen = candidates
        .iter()
        .position(|c| c.params.len() == arg_count)
        .or_else(|| candidates.iter().position(|c| c.params.len() > arg_count))
        .unwrap_or(0);
    let active = commas.min(candidates[chosen].params.len().saturating_sub(1)) as u32;
    Some(SignatureHelp {
        signatures: signatures_for(&name, &candidates),
        active_signature: Some(chosen as u32),
        active_parameter: Some(active),
    })
}

/* ------------------------------------------------------------ diagnostics */

pub fn diagnostics(index: &ApiIndex, doc: &DocState) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for token in &doc.parsed.tokens {
        if token.text == "boolean" {
            out.push(Diagnostic {
                range: range(&doc.text, &doc.lines, token.start, token.end),
                severity: Some(DiagnosticSeverity::WARNING),
                source: Some("nl2".into()),
                message: "NLVM uses 'bool' instead of Java's 'boolean'.".into(),
                code: Some(tower_lsp::lsp_types::NumberOrString::String(
                    crate::tips::CODE_BOOL.into(),
                )),
                ..Default::default()
            });
        }
    }

    let mut depth = 0i32;
    let mut first_unmatched: Option<&Token> = None;
    for token in &doc.parsed.tokens {
        match token.text.as_str() {
            "{" => depth += 1,
            "}" => {
                depth -= 1;
                if depth < 0 && first_unmatched.is_none() {
                    first_unmatched = Some(token);
                }
            }
            _ => {}
        }
    }
    if depth > 0 {
        if let Some(last) = doc.parsed.tokens.last() {
            out.push(Diagnostic {
                range: range(&doc.text, &doc.lines, last.end, last.end),
                severity: Some(DiagnosticSeverity::ERROR),
                source: Some("nl2".into()),
                message: "Unclosed '{'.".into(),
                ..Default::default()
            });
        }
    } else if let Some(token) = first_unmatched {
        out.push(Diagnostic {
            range: range(&doc.text, &doc.lines, token.start, token.end),
            severity: Some(DiagnosticSeverity::ERROR),
            source: Some("nl2".into()),
            message: "Unmatched '}'.".into(),
            ..Default::default()
        });
    }
    out.extend(crate::checker::check(index, doc));
    out.extend(crate::tips::additional(index, doc));
    out.retain(|d| !crate::tips::suppressed(doc, d));
    out
}

/* -------------------------------------------------------------- symbols */

#[allow(deprecated)]
pub fn document_symbols(doc: &DocState) -> Vec<DocumentSymbol> {
    let parsed = &doc.parsed;
    let name = match &parsed.name {
        Some(n) => n,
        None => return Vec::new(),
    };
    let class_range = range(&doc.text, &doc.lines, parsed.decl_start, doc.text.len());
    let selection = range(
        &doc.text,
        &doc.lines,
        parsed.decl_start,
        parsed.decl_start + name.len(),
    );

    let mut children = Vec::new();
    for field in &parsed.fields {
        children.push(DocumentSymbol {
            name: field.name.clone(),
            detail: Some(field.ty.clone()),
            kind: SymbolKind::FIELD,
            tags: None,
            deprecated: None,
            range: range(
                &doc.text,
                &doc.lines,
                field.start,
                field.start + field.name.len(),
            ),
            selection_range: range(
                &doc.text,
                &doc.lines,
                field.start,
                field.start + field.name.len(),
            ),
            children: None,
        });
    }
    for method in &parsed.methods {
        let end = method
            .body_end
            .map(|i| parsed.tokens[i].end)
            .unwrap_or(method.start + method.name.len());
        children.push(DocumentSymbol {
            name: method.name.clone(),
            detail: Some(format!(
                "{}(...)",
                method.return_type.clone().unwrap_or_default()
            )),
            kind: SymbolKind::METHOD,
            tags: None,
            deprecated: None,
            range: range(&doc.text, &doc.lines, method.start, end),
            selection_range: range(
                &doc.text,
                &doc.lines,
                method.start,
                method.start + method.name.len(),
            ),
            children: None,
        });
    }
    for ctor in &parsed.constructors {
        let end = ctor
            .body_end
            .map(|i| parsed.tokens[i].end)
            .unwrap_or(ctor.start + ctor.name.len());
        children.push(DocumentSymbol {
            name: ctor.name.clone(),
            detail: Some("(...)".into()),
            kind: SymbolKind::CONSTRUCTOR,
            tags: None,
            deprecated: None,
            range: range(&doc.text, &doc.lines, ctor.start, end),
            selection_range: range(
                &doc.text,
                &doc.lines,
                ctor.start,
                ctor.start + ctor.name.len(),
            ),
            children: None,
        });
    }

    vec![DocumentSymbol {
        name: name.clone(),
        detail: Some(parsed.kind.clone().unwrap_or_else(|| "class".into())),
        kind: if parsed.kind.as_deref() == Some("interface") {
            SymbolKind::INTERFACE
        } else {
            SymbolKind::CLASS
        },
        tags: None,
        deprecated: None,
        range: class_range,
        selection_range: selection,
        children: Some(children),
    }]
}

/* ----------------------------------------------------------- definition */

fn member_location(declaring: &ClassInfo, member: &MemberInfo) -> Option<Location> {
    if let (Some(pos), Some(uri)) = (member.pos, declaring.uri.clone()) {
        return Some(Location {
            uri,
            range: Range {
                start: pos,
                end: pos,
            },
        });
    }
    if let (Some(line), Some(uri)) = (member.line, declaring.stub_uri.clone()) {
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

pub fn definition(
    index: &ApiIndex,
    doc: &DocState,
    uri: &tower_lsp::lsp_types::Url,
    offset: usize,
) -> Option<GotoDefinitionResponse> {
    let tokens = &doc.parsed.tokens;
    let idx = token_at(tokens, offset).or_else(|| token_at(tokens, offset.saturating_sub(1)))?;
    let token = &tokens[idx];
    if token.kind != TokenKind::Ident && token.kind != TokenKind::Keyword {
        return None;
    }
    let ctx = ClassCtx {
        pkg: doc.parsed.package.clone(),
        imports: doc.parsed.imports.clone(),
        current: doc.cls.clone(),
    };

    if idx > 0 && tokens[idx - 1].text == "." {
        let base = expression_before_dot(
            index,
            tokens,
            &doc.text,
            idx - 1,
            &ctx,
            &doc.parsed.locals,
            offset,
        )?;
        if let Some(cls) = &base.ty.cls {
            if let Some((declaring, member)) = index.find_member(cls, &token.text) {
                if let Some(loc) = member_location(&declaring, &member) {
                    return Some(GotoDefinitionResponse::Scalar(loc));
                }
            }
        }
        return None;
    }

    if let Some(sym) = lookup_symbol(index, &token.text, &ctx, &doc.parsed.locals, offset) {
        if let Some((declaring, member)) = &sym.member {
            if let Some(loc) = member_location(declaring, member) {
                return Some(GotoDefinitionResponse::Scalar(loc));
            }
        }
        if let Some(cls) = &sym.ty.cls {
            if let Some(loc) = class_location(cls) {
                return Some(GotoDefinitionResponse::Scalar(loc));
            }
        }
        if sym.origin == Origin::Local {
            if let Some(local) = doc.parsed.locals.iter().find(|l| l.name == token.text) {
                return Some(GotoDefinitionResponse::Scalar(Location {
                    uri: uri.clone(),
                    range: range(
                        &doc.text,
                        &doc.lines,
                        local.start,
                        local.start + local.name.len(),
                    ),
                }));
            }
        }
    }

    if let Some(cls) = index.resolve_class(&token.text, &ctx.pkg, &ctx.imports) {
        if let Some(loc) = class_location(&cls) {
            return Some(GotoDefinitionResponse::Scalar(loc));
        }
    }
    None
}

/* ------------------------------------------------------- semantic tokens */

pub const TOKEN_TYPES: &[&str] = &[
    "namespace",
    "class",
    "interface",
    "method",
    "property",
    "variable",
    "parameter",
    "keyword",
    "number",
    "string",
    "type",
];

pub const TOKEN_MODIFIERS: &[&str] = &["declaration", "static", "readonly"];

pub fn semantic_tokens(
    index: &ApiIndex,
    doc: &DocState,
) -> Vec<tower_lsp::lsp_types::SemanticToken> {
    let tokens = &doc.parsed.tokens;
    let ctx = ClassCtx {
        pkg: doc.parsed.package.clone(),
        imports: doc.parsed.imports.clone(),
        current: doc.cls.clone(),
    };
    let mut absolute: Vec<(u32, u32, u32, u32, u32)> = Vec::new();

    for (i, token) in tokens.iter().enumerate() {
        let (token_type, modifiers): (&str, Vec<u32>) = match token.kind {
            TokenKind::Keyword => {
                if is_primitive(&token.text) {
                    ("type", vec![])
                } else {
                    ("keyword", vec![])
                }
            }
            TokenKind::Number => ("number", vec![]),
            TokenKind::Str | TokenKind::Char => ("string", vec![]),
            TokenKind::Punct => continue,
            TokenKind::Ident => {
                let is_call = tokens.get(i + 1).map(|t| t.text.as_str()) == Some("(");
                let prev_dot = i > 0 && tokens[i - 1].text == ".";
                if prev_dot {
                    if let Some(base) = expression_before_dot(
                        index,
                        tokens,
                        &doc.text,
                        i - 1,
                        &ctx,
                        &doc.parsed.locals,
                        token.start,
                    ) {
                        if let Some(cls) = &base.ty.cls {
                            if let Some((_, member)) = index.find_member(cls, &token.text) {
                                let tt = if member.is_field() {
                                    "property"
                                } else {
                                    "method"
                                };
                                let mut mods = Vec::new();
                                if member.is_static() {
                                    mods.push(1);
                                }
                                (tt, mods)
                            } else {
                                ("variable", vec![])
                            }
                        } else {
                            ("variable", vec![])
                        }
                    } else {
                        ("variable", vec![])
                    }
                } else if doc
                    .parsed
                    .locals
                    .iter()
                    .any(|l| l.name == token.text && l.start == token.start)
                {
                    ("parameter", vec![0])
                } else if is_call {
                    ("method", vec![])
                } else if token
                    .text
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_uppercase())
                    .unwrap_or(false)
                {
                    ("class", vec![])
                } else {
                    ("variable", vec![])
                }
            }
        };

        let type_index = TOKEN_TYPES
            .iter()
            .position(|t| *t == token_type)
            .unwrap_or(0) as u32;
        let mod_bits = modifiers.iter().fold(0u32, |acc, m| acc | (1 << m));
        let pos = doc.lines.position(&doc.text, token.start);
        let end = doc.lines.position(&doc.text, token.end);
        absolute.push((
            pos.line,
            pos.character,
            end.character.saturating_sub(pos.character),
            type_index,
            mod_bits,
        ));
    }

    let mut out = Vec::with_capacity(absolute.len());
    let mut prev_line = 0u32;
    let mut prev_start = 0u32;
    for (line, start, length, token_type, mods) in absolute {
        let delta_line = line.saturating_sub(prev_line);
        let delta_start = if delta_line == 0 {
            start.saturating_sub(prev_start)
        } else {
            start
        };
        out.push(tower_lsp::lsp_types::SemanticToken {
            delta_line,
            delta_start,
            length,
            token_type,
            token_modifiers_bitset: mods,
        });
        prev_line = line;
        prev_start = start;
    }
    out
}

/* -------------------------------------------------------------- folding */

pub fn folding_ranges(doc: &DocState) -> Vec<FoldingRange> {
    let mut out: Vec<FoldingRange> = Vec::new();
    let tokens = &doc.parsed.tokens;

    for (i, token) in tokens.iter().enumerate() {
        if token.text != "{" {
            continue;
        }
        if let Some(close) = matching_close(tokens, i, "{", "}") {
            let start = doc.lines.position(&doc.text, token.start).line;
            let end = doc.lines.position(&doc.text, tokens[close].end).line;
            if end > start {
                out.push(FoldingRange {
                    start_line: start,
                    start_character: None,
                    end_line: end,
                    end_character: None,
                    kind: Some(FoldingRangeKind::Region),
                    collapsed_text: None,
                });
            }
        }
    }

    // Block comments, respecting strings and line comments.
    let mut state = 0u8; // 0 normal, 1 string, 2 char, 3 line comment, 4 block comment
    let mut block_start: Option<usize> = None;
    let bytes = doc.text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match state {
            0 => {
                if c == b'"' {
                    state = 1;
                } else if c == b'\'' {
                    state = 2;
                } else if c == b'/' && bytes.get(i + 1) == Some(&b'/') {
                    state = 3;
                } else if c == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    state = 4;
                    block_start = Some(i);
                    i += 1;
                }
            }
            1 => {
                if c == b'\\' {
                    i += 1;
                } else if c == b'"' {
                    state = 0;
                }
            }
            2 => {
                if c == b'\\' {
                    i += 1;
                } else if c == b'\'' {
                    state = 0;
                }
            }
            3 => {
                if c == b'\n' {
                    state = 0;
                }
            }
            4 if c == b'*' && bytes.get(i + 1) == Some(&b'/') => {
                if let Some(start) = block_start {
                    let start_line = doc.lines.position(&doc.text, start).line;
                    let end_line = doc.lines.position(&doc.text, i + 1).line;
                    if end_line > start_line {
                        out.push(FoldingRange {
                            start_line,
                            start_character: None,
                            end_line,
                            end_character: None,
                            kind: Some(FoldingRangeKind::Comment),
                            collapsed_text: None,
                        });
                    }
                }
                state = 0;
                block_start = None;
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }

    out.sort_by_key(|f| (f.start_line, f.end_line));
    out.dedup_by(|a, b| a.start_line == b.start_line && a.end_line == b.end_line);
    out
}

/* ---------------------------------------------------------- code actions */

pub fn code_actions(
    index: &ApiIndex,
    doc: &DocState,
    uri: &Url,
    params: &CodeActionParams,
    texts: &HashMap<Url, String>,
) -> Vec<CodeActionOrCommand> {
    let mut out: Vec<CodeActionOrCommand> = Vec::new();

    for diag in &params.context.diagnostics {
        let code = match &diag.code {
            Some(tower_lsp::lsp_types::NumberOrString::String(s)) => s.as_str(),
            _ => continue,
        };
        match code {
            crate::tips::CODE_BOOL => {
                push_fix(
                    &mut out,
                    uri,
                    diag,
                    "Change 'boolean' to 'bool'".to_string(),
                    TextEdit {
                        range: diag.range,
                        new_text: "bool".into(),
                    },
                );
            }
            crate::tips::CODE_STATIC_FINAL => {
                push_fix(
                    &mut out,
                    uri,
                    diag,
                    "Add 'static'".to_string(),
                    TextEdit {
                        range: Range {
                            start: diag.range.start,
                            end: diag.range.start,
                        },
                        new_text: "static ".into(),
                    },
                );
            }
            crate::tips::CODE_STATIC_METHOD | crate::tips::CODE_FINAL_METHOD => {
                let keyword = if code == crate::tips::CODE_STATIC_METHOD {
                    "static "
                } else {
                    "final "
                };
                if let Some(pos) = insert_position(diag) {
                    push_fix(
                        &mut out,
                        uri,
                        diag,
                        if code == crate::tips::CODE_STATIC_METHOD {
                            "Make method 'static'".to_string()
                        } else {
                            "Make method 'final'".to_string()
                        },
                        TextEdit {
                            range: Range {
                                start: pos,
                                end: pos,
                            },
                            new_text: keyword.into(),
                        },
                    );
                }
            }
            crate::tips::CODE_ATAN2 => {
                if let Some(edit) = atan2_edit(doc, diag.range) {
                    push_fix(&mut out, uri, diag, "Use Math.atan2".to_string(), edit);
                }
            }
            crate::checker::CODE_TYPE => {
                if let Some(name) = diag
                    .data
                    .as_ref()
                    .and_then(|d| d.get("unknownType"))
                    .and_then(|v| v.as_str())
                {
                    if let Some(cls) = index.unique_by_name(name) {
                        if let Some(edit) = import_edit(index, doc, &cls) {
                            push_fix(&mut out, uri, diag, format!("Import '{}'", cls.fqn), edit);
                        }
                    }
                }
            }
            crate::checker::CODE_INTERFACE => {
                if let Some(edit) = interface_edit(index, doc, diag) {
                    push_fix_preferred(
                        &mut out,
                        uri,
                        diag,
                        "Implement interface method".to_string(),
                        edit,
                    );
                }
            }
            crate::tips::CODE_NEW_LOOP => {
                if let Some(edit) = float_overload_edit(index, doc, diag) {
                    push_fix(&mut out, uri, diag, "Use float overload".to_string(), edit);
                }
            }
            crate::tips::CODE_SWITCH => {
                if let Some(edit) = switch_edit(doc, diag.range) {
                    push_fix(&mut out, uri, diag, "Convert to switch".to_string(), edit);
                }
            }
            crate::tips::CODE_32BIT => {
                if let Some((edits, label)) = width_edits(doc, diag.range) {
                    push_fix_edits(&mut out, uri, diag, label, edits);
                }
            }
            crate::tips::CODE_MULTI_CLASS => {
                if let Some(action) = move_class_action(index, doc, uri, diag, texts) {
                    out.push(CodeActionOrCommand::CodeAction(action));
                }
            }
            _ => {}
        }

        if crate::tips::is_tip_code(code) {
            push_fix(
                &mut out,
                uri,
                diag,
                "Suppress this hint".to_string(),
                suppress_edit(doc, diag),
            );
        }
    }

    if let Some(action) = organize_imports(index, doc, uri) {
        out.push(CodeActionOrCommand::CodeAction(action));
    }

    out
}

fn insert_position(diag: &Diagnostic) -> Option<Position> {
    let value = diag.data.as_ref()?.get("insert")?.clone();
    serde_json::from_value(value).ok()
}

fn push_fix_edits(
    out: &mut Vec<CodeActionOrCommand>,
    uri: &Url,
    diag: &Diagnostic,
    title: String,
    edits: Vec<TextEdit>,
) {
    let mut changes = HashMap::new();
    changes.insert(uri.clone(), edits);
    out.push(CodeActionOrCommand::CodeAction(CodeAction {
        title,
        kind: Some(CodeActionKind::QUICKFIX),
        diagnostics: Some(vec![diag.clone()]),
        edit: Some(WorkspaceEdit {
            changes: Some(changes),
            document_changes: None,
            change_annotations: None,
        }),
        is_preferred: Some(false),
        ..Default::default()
    }));
}

fn push_fix(
    out: &mut Vec<CodeActionOrCommand>,
    uri: &Url,
    diag: &Diagnostic,
    title: String,
    edit: TextEdit,
) {
    push_fix_edits(out, uri, diag, title, vec![edit]);
}

fn push_fix_preferred(
    out: &mut Vec<CodeActionOrCommand>,
    uri: &Url,
    diag: &Diagnostic,
    title: String,
    edit: TextEdit,
) {
    push_fix_edits(out, uri, diag, title, vec![edit]);
    if let Some(CodeActionOrCommand::CodeAction(action)) = out.last_mut() {
        action.is_preferred = Some(true);
    }
}

fn interface_edit(index: &ApiIndex, doc: &DocState, diag: &Diagnostic) -> Option<TextEdit> {
    let iface_fqn = diag.data.as_ref()?.get("interface")?.as_str()?;
    let method_name = diag.data.as_ref()?.get("method")?.as_str()?;
    let iface = index.by_fqn(iface_fqn)?;
    let method = iface.methods.iter().find(|m| m.name == method_name)?;
    let ret = method.ty.clone().unwrap_or_else(|| "void".into());
    let params = method
        .params
        .iter()
        .map(|p| {
            if p.name.is_empty() {
                p.ty.clone()
            } else {
                format!("{} {}", p.ty, p.name)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let body = match ret.as_str() {
        "void" => String::new(),
        "bool" => "return false;".into(),
        "byte" | "short" | "int" | "long" | "char" | "float" | "double" => "return 0;".into(),
        _ => "return null;".into(),
    };
    let mut text = format!("\n    public {} {}({}) {{\n", ret, method.name, params);
    if !body.is_empty() {
        text.push_str(&format!("        {}\n", body));
    }
    text.push_str("    }\n");

    let close = doc.parsed.tokens.get(doc.parsed.body_end)?;
    let pos = doc.lines.position(&doc.text, close.start);
    Some(TextEdit {
        range: Range {
            start: pos,
            end: pos,
        },
        new_text: text,
    })
}

fn count_args(tokens: &[Token], open: usize, close: usize) -> usize {
    let mut depth = 0i32;
    let mut commas = 0usize;
    let mut any = false;
    for token in &tokens[open + 1..close] {
        match token.text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            "," if depth == 0 => commas += 1,
            _ => {}
        }
        if token.text != "," {
            any = true;
        }
    }
    if any {
        commas + 1
    } else {
        0
    }
}

/// `setTranslation(new Vector3f(x, y, z))` → `setTranslation(x, y, z)` when
/// the target has a matching float overload. This is the tips-page advice and
/// is safe because it removes an allocation without reusing mutable state.
fn float_overload_edit(index: &ApiIndex, doc: &DocState, diag: &Diagnostic) -> Option<TextEdit> {
    let start = doc.lines.offset(&doc.text, diag.range.start);
    let new_idx = token_at(&doc.parsed.tokens, start)?;
    let tokens = &doc.parsed.tokens;
    if tokens.get(new_idx).map(|t| t.text.as_str()) != Some("new")
        || tokens.get(new_idx + 1).map(|t| t.text.as_str()) != Some("Vector3f")
        || tokens.get(new_idx + 2).map(|t| t.text.as_str()) != Some("(")
    {
        return None;
    }
    let ctor_close = matching_close(tokens, new_idx + 2, "(", ")")?;
    if tokens.get(ctor_close + 1).map(|t| t.text.as_str()) != Some(")") {
        return None;
    }
    if new_idx == 0 || tokens.get(new_idx - 1).map(|t| t.text.as_str()) != Some("(") {
        return None;
    }
    let name_idx = new_idx.checked_sub(2)?;
    let name = tokens.get(name_idx)?;
    if name.kind != TokenKind::Ident {
        return None;
    }
    let argc = count_args(tokens, new_idx + 2, ctor_close);
    if argc == 0 {
        return None;
    }

    let ctx = ClassCtx {
        pkg: doc.parsed.package.clone(),
        imports: doc.parsed.imports.clone(),
        current: doc.cls.clone(),
    };
    let cls = if name_idx > 0 && tokens[name_idx - 1].text == "." {
        expression_before_dot(
            index,
            tokens,
            &doc.text,
            name_idx - 1,
            &ctx,
            &doc.parsed.locals,
            start,
        )?
        .ty
        .cls?
    } else {
        doc.cls.clone()?
    };

    let has_float = index
        .all_members(&cls)
        .into_iter()
        .any(|(declaring, method)| {
            method.is_method()
                && method.name == name.text
                && method.params.len() == argc
                && method.params.iter().all(|p| {
                    let ty = index.resolve_type(&p.ty, &ClassCtx::of(Some(&declaring)));
                    ty.cls.is_none() && ty.array_dims == 0 && ty.raw == "float"
                })
        });
    if !has_float {
        return None;
    }

    let args = doc.text[tokens[new_idx + 2].end..tokens[ctor_close].start]
        .trim()
        .to_string();
    if args.is_empty() {
        return None;
    }
    Some(TextEdit {
        range: range(
            &doc.text,
            &doc.lines,
            tokens[new_idx].start,
            tokens[ctor_close].end,
        ),
        new_text: args,
    })
}

fn suppress_edit(doc: &DocState, diag: &Diagnostic) -> TextEdit {
    let offset = doc.lines.offset(&doc.text, diag.range.start);
    let line_start = doc.text[..offset.min(doc.text.len())]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let indent: String = doc.text[line_start..offset]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    let pos = doc.lines.position(&doc.text, line_start);
    TextEdit {
        range: Range {
            start: pos,
            end: pos,
        },
        new_text: format!("{}// nl2: ignore-next-line\n", indent),
    }
}

fn width_edits(doc: &DocState, diag_range: Range) -> Option<(Vec<TextEdit>, String)> {
    let start = doc.lines.offset(&doc.text, diag_range.start);
    let idx = token_at(&doc.parsed.tokens, start)?;
    let token = &doc.parsed.tokens[idx];
    let (new_type, is_double) = match token.text.as_str() {
        "double" => ("float", true),
        "long" => ("int", false),
        _ => return None,
    };
    let mut edits = vec![TextEdit {
        range: diag_range,
        new_text: new_type.into(),
    }];

    let mut j = idx + 1;
    let mut depth = 0i32;
    while j < doc.parsed.tokens.len() {
        match doc.parsed.tokens[j].text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            ";" | "," if depth == 0 => break,
            "=" if depth == 0 => {
                if let Some(lit) = doc.parsed.tokens.get(j + 1) {
                    if lit.kind == TokenKind::Number {
                        let lower = lit.text.to_ascii_lowercase();
                        let new_text = if is_double {
                            if lower.ends_with('f') {
                                None
                            } else if lower.ends_with('d') {
                                Some(format!("{}f", &lit.text[..lit.text.len() - 1]))
                            } else if lower.contains('.') || lower.contains('e') {
                                Some(format!("{}f", lit.text))
                            } else {
                                None
                            }
                        } else if lower.ends_with('l') {
                            Some(lit.text[..lit.text.len() - 1].to_string())
                        } else {
                            None
                        };
                        if let Some(new_text) = new_text {
                            edits.push(TextEdit {
                                range: range(&doc.text, &doc.lines, lit.start, lit.end),
                                new_text,
                            });
                        }
                    }
                }
                break;
            }
            _ => {}
        }
        j += 1;
    }
    Some((edits, format!("Change to '{}'", new_type)))
}

fn switch_edit(doc: &DocState, diag_range: Range) -> Option<TextEdit> {
    let start = doc.lines.offset(&doc.text, diag_range.start);
    let end = doc.lines.offset(&doc.text, diag_range.end);
    let tokens: Vec<Token> = doc
        .parsed
        .tokens
        .iter()
        .filter(|t| t.start >= start && t.end <= end)
        .cloned()
        .collect();
    if tokens.is_empty() {
        return None;
    }

    let mut i = 0usize;
    let mut branches: Vec<(String, String)> = Vec::new();
    let mut expr: Option<String> = None;
    let mut default_body: Option<String> = None;

    while i < tokens.len() {
        if tokens[i].text == "else" {
            i += 1;
        }
        if i >= tokens.len() || tokens[i].text != "if" {
            return None;
        }
        i += 1;
        if tokens.get(i).map(|t| t.text.as_str()) != Some("(") {
            return None;
        }
        let open = i;
        let close = matching_close(&tokens, open, "(", ")")?;
        let mut eq = None;
        let mut depth = 0i32;
        for (j, token) in tokens.iter().enumerate().take(close).skip(open + 1) {
            match token.text.as_str() {
                "(" | "[" => depth += 1,
                ")" | "]" => depth -= 1,
                "==" if depth == 0 => {
                    eq = Some(j);
                    break;
                }
                _ => {}
            }
        }
        let eq = eq?;
        let this_expr = doc.text[tokens[open].end..tokens[eq].start]
            .trim()
            .to_string();
        let literal = doc.text[tokens[eq].end..tokens[close].start]
            .trim()
            .to_string();
        if this_expr.is_empty() || literal.is_empty() {
            return None;
        }
        match &expr {
            Some(existing) if existing != &this_expr => return None,
            None => expr = Some(this_expr),
            _ => {}
        }
        i = close + 1;
        if tokens.get(i).map(|t| t.text.as_str()) != Some("{") {
            return None;
        }
        let body_open = i;
        let body_close = matching_close(&tokens, body_open, "{", "}")?;
        let body = doc.text[tokens[body_open].end..tokens[body_close].start]
            .trim()
            .to_string();
        branches.push((literal, body));
        i = body_close + 1;
        if tokens.get(i).map(|t| t.text.as_str()) == Some("else") {
            if tokens.get(i + 1).map(|t| t.text.as_str()) == Some("if") {
                i += 1;
                continue;
            }
            if tokens.get(i + 1).map(|t| t.text.as_str()) == Some("{") {
                let open = i + 1;
                let close = matching_close(&tokens, open, "{", "}")?;
                default_body = Some(
                    doc.text[tokens[open].end..tokens[close].start]
                        .trim()
                        .to_string(),
                );
            } else {
                return None;
            }
        }
        break;
    }
    let expr = expr?;
    let total = branches.len() + usize::from(default_body.is_some());
    if total < 3 {
        return None;
    }

    let line_start = doc.text[..tokens[0].start]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let indent: String = doc.text[line_start..tokens[0].start]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();

    let mut out = format!("switch ({}) {{\n", expr);
    for (literal, body) in branches {
        out.push_str(&format!("{}case {}:\n", indent, literal));
        for line in body.lines() {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str(&format!("{}    break;\n", indent));
    }
    if let Some(body) = default_body {
        out.push_str(&format!("{}default:\n", indent));
        for line in body.lines() {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str(&format!("{}}}", indent));
    Some(TextEdit {
        range: diag_range,
        new_text: out,
    })
}

fn atan2_edit(doc: &DocState, range: Range) -> Option<TextEdit> {
    let start = doc.lines.offset(&doc.text, range.start);
    let end = doc.lines.offset(&doc.text, range.end);
    let call = doc.text.get(start..end)?.trim();
    let inner = call.strip_prefix("Math.atan(")?;
    let inner = inner.strip_suffix(')')?;

    let mut depth = 0i32;
    let mut split = None;
    for (i, c) in inner.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            '/' if depth == 0 => {
                split = Some(i);
                break;
            }
            _ => {}
        }
    }
    let split = split?;
    let (lhs, rhs) = (&inner[..split], &inner[split + 1..]);
    let lhs = lhs.trim();
    let rhs = rhs.trim();
    if lhs.is_empty() || rhs.is_empty() {
        return None;
    }
    Some(TextEdit {
        range,
        new_text: format!("Math.atan2({}, {})", lhs, rhs),
    })
}

fn line_start(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0)
}

fn line_end(text: &str, offset: usize) -> usize {
    text[offset.min(text.len())..]
        .find('\n')
        .map(|i| offset + i + 1)
        .unwrap_or(text.len())
}

fn used_identifiers(doc: &DocState, from: usize, to: usize) -> HashSet<String> {
    doc.parsed
        .tokens
        .iter()
        .filter(|t| t.start >= from && t.end <= to && t.kind == TokenKind::Ident)
        .map(|t| t.text.clone())
        .collect()
}

/// Imports from `imports` that are actually used by `used`.
fn pruned_imports(index: &ApiIndex, imports: &[String], used: &HashSet<String>) -> Vec<String> {
    let mut explicit = Vec::new();
    let mut wildcard = Vec::new();
    for imp in imports {
        if let Some(pkg) = imp.strip_suffix(".*") {
            let needed = used
                .iter()
                .any(|name| index.by_fqn(&format!("{}.{}", pkg, name)).is_some());
            if needed {
                wildcard.push(imp.clone());
            }
        } else {
            let simple = imp.rsplit('.').next().unwrap_or(imp);
            if used.contains(simple) {
                explicit.push(imp.clone());
            }
        }
    }
    explicit.sort();
    explicit.dedup();
    wildcard.sort();
    wildcard.dedup();
    explicit.into_iter().chain(wildcard).collect()
}

fn import_range(doc: &DocState) -> Option<(usize, usize)> {
    let tokens = &doc.parsed.tokens;
    let first = tokens.iter().position(|t| t.text == "import")?;
    let last = tokens.iter().rposition(|t| t.text == "import")?;
    let mut end = last;
    while end < tokens.len() && tokens[end].text != ";" {
        end += 1;
    }
    let end_offset = tokens.get(end).map(|t| t.end).unwrap_or(doc.text.len());
    Some((line_start(&doc.text, tokens[first].start), end_offset))
}

fn organize_imports(index: &ApiIndex, doc: &DocState, uri: &Url) -> Option<CodeAction> {
    let pkg = doc
        .cls
        .as_ref()
        .map(|c| c.package.clone())
        .unwrap_or_else(|| doc.parsed.package.clone());

    // Used names, excluding package/import statements.
    let skip: Vec<(usize, usize)> = {
        let mut ranges = Vec::new();
        if let Some((s, e)) = import_range(doc) {
            ranges.push((s, e));
        }
        if let Some(t) = doc.parsed.tokens.iter().position(|t| t.text == "package") {
            let mut j = t;
            while j < doc.parsed.tokens.len() && doc.parsed.tokens[j].text != ";" {
                j += 1;
            }
            if let Some(semi) = doc.parsed.tokens.get(j) {
                ranges.push((line_start(&doc.text, doc.parsed.tokens[t].start), semi.end));
            }
        }
        ranges
    };
    let mut used = HashSet::new();
    for token in &doc.parsed.tokens {
        if token.kind != TokenKind::Ident {
            continue;
        }
        if skip
            .iter()
            .any(|(s, e)| token.start >= *s && token.end <= *e)
        {
            continue;
        }
        used.insert(token.text.clone());
    }

    let mut kept = pruned_imports(index, &doc.parsed.imports, &used);

    // Add imports for unambiguous class names that are used unqualified.
    let explicit_simple: HashSet<String> = kept
        .iter()
        .filter(|i| !i.ends_with(".*"))
        .map(|i| i.rsplit('.').next().unwrap_or(i).to_string())
        .collect();
    let wildcard_pkgs: Vec<String> = kept
        .iter()
        .filter_map(|i| i.strip_suffix(".*").map(|p| p.to_string()))
        .collect();
    let ctx = ClassCtx {
        pkg: doc.parsed.package.clone(),
        imports: doc.parsed.imports.clone(),
        current: doc.cls.clone(),
    };
    let mut missing = Vec::new();
    for name in &used {
        if !name
            .chars()
            .next()
            .map(|c| c.is_ascii_uppercase())
            .unwrap_or(false)
        {
            continue;
        }
        if explicit_simple.contains(name) || name == &pkg {
            continue;
        }
        if wildcard_pkgs
            .iter()
            .any(|p| index.by_fqn(&format!("{}.{}", p, name)).is_some())
        {
            continue;
        }
        let class = match lookup_symbol(index, name, &ctx, &doc.parsed.locals, 0) {
            Some(sym) if sym.origin == Origin::Class => sym.ty.cls,
            Some(_) => None,
            None => index.unique_by_name(name),
        };
        if let Some(class) = class {
            if class.package != pkg && class.package != "nlvm.lang" {
                missing.push(class.fqn);
            }
        }
    }
    missing.sort();
    missing.dedup();
    for fqn in missing {
        let simple = fqn.rsplit('.').next().unwrap_or(&fqn).to_string();
        if !explicit_simple.contains(&simple) && !kept.contains(&fqn) {
            kept.push(fqn);
        }
    }

    let new_lines: Vec<String> = kept.iter().map(|i| format!("import {};", i)).collect();
    let old_lines: Vec<String> = doc
        .parsed
        .imports
        .iter()
        .map(|i| format!("import {};", i))
        .collect();

    if new_lines.is_empty() && old_lines.is_empty() {
        return None;
    }
    if new_lines == old_lines {
        return None;
    }

    let edit = if let Some((start, end)) = import_range(doc) {
        TextEdit {
            range: Range {
                start: doc.lines.position(&doc.text, start),
                end: doc.lines.position(&doc.text, end),
            },
            new_text: new_lines.join("\n"),
        }
    } else {
        // Insert after the package declaration, or at the top of the file.
        let insert = doc
            .parsed
            .tokens
            .iter()
            .position(|t| t.text == "package")
            .and_then(|i| {
                let mut j = i;
                while j < doc.parsed.tokens.len() && doc.parsed.tokens[j].text != ";" {
                    j += 1;
                }
                doc.parsed.tokens.get(j).map(|t| line_end(&doc.text, t.end))
            })
            .unwrap_or(0);
        TextEdit {
            range: Range {
                start: doc.lines.position(&doc.text, insert),
                end: doc.lines.position(&doc.text, insert),
            },
            new_text: format!("\n{}\n", new_lines.join("\n")),
        }
    };

    let mut changes = HashMap::new();
    changes.insert(uri.clone(), vec![edit]);
    Some(CodeAction {
        title: "Organize imports".into(),
        kind: Some(CodeActionKind::SOURCE_ORGANIZE_IMPORTS),
        diagnostics: None,
        edit: Some(WorkspaceEdit {
            changes: Some(changes),
            document_changes: None,
            change_annotations: None,
        }),
        is_preferred: Some(false),
        ..Default::default()
    })
}

fn move_class_action(
    index: &ApiIndex,
    doc: &DocState,
    uri: &Url,
    diag: &Diagnostic,
    texts: &HashMap<Url, String>,
) -> Option<CodeAction> {
    let offset = doc.lines.offset(&doc.text, diag.range.start);
    let idx = token_at(&doc.parsed.tokens, offset)
        .or_else(|| token_at(&doc.parsed.tokens, offset.saturating_sub(1)))?;
    let keyword = &doc.parsed.tokens[idx];
    if keyword.text != "class" && keyword.text != "interface" {
        return None;
    }
    let name_token = doc.parsed.tokens.get(idx + 1)?;
    if name_token.kind != TokenKind::Ident {
        return None;
    }
    let name = name_token.text.clone();

    let open = doc.parsed.tokens[idx..]
        .iter()
        .position(|t| t.text == "{")
        .map(|p| idx + p)?;
    let close = matching_close(&doc.parsed.tokens, open, "{", "}")?;

    let start = line_start(&doc.text, keyword.start);
    let end = line_end(&doc.text, doc.parsed.tokens[close].end);
    let class_text = doc.text.get(start..end)?.trim_end().to_string();

    let used = used_identifiers(doc, keyword.start, doc.parsed.tokens[close].end);
    let imports = pruned_imports(index, &doc.parsed.imports, &used);

    let mut content = String::new();
    if !doc.parsed.package.is_empty() {
        content.push_str(&format!("package {};\n\n", doc.parsed.package));
    }
    if !imports.is_empty() {
        for imp in &imports {
            content.push_str(&format!("import {};\n", imp));
        }
        content.push('\n');
    }
    content.push_str(&class_text);
    content.push('\n');

    let new_uri = uri.join(&format!("{}.nlvm", name)).ok()?;
    if texts.contains_key(&new_uri)
        || new_uri
            .to_file_path()
            .ok()
            .map(|p| p.exists())
            .unwrap_or(false)
    {
        return None;
    }

    let new_file = TextDocumentEdit {
        text_document: OptionalVersionedTextDocumentIdentifier {
            uri: new_uri.clone(),
            version: None,
        },
        edits: vec![LspOneOf::Left(TextEdit {
            range: Range {
                start: Position {
                    line: 0,
                    character: 0,
                },
                end: Position {
                    line: 0,
                    character: 0,
                },
            },
            new_text: content,
        })],
    };
    let source_edit = TextDocumentEdit {
        text_document: OptionalVersionedTextDocumentIdentifier {
            uri: uri.clone(),
            version: None,
        },
        edits: vec![LspOneOf::Left(TextEdit {
            range: Range {
                start: doc.lines.position(&doc.text, start),
                end: doc.lines.position(&doc.text, end),
            },
            new_text: String::new(),
        })],
    };

    Some(CodeAction {
        title: format!("Move class '{}' to {}.nlvm", name, name),
        kind: Some(CodeActionKind::QUICKFIX),
        diagnostics: Some(vec![diag.clone()]),
        edit: Some(WorkspaceEdit {
            changes: None,
            document_changes: Some(DocumentChanges::Operations(vec![
                DocumentChangeOperation::Op(ResourceOp::Create(CreateFile {
                    uri: new_uri.clone(),
                    options: Some(CreateFileOptions {
                        overwrite: Some(false),
                        ignore_if_exists: Some(false),
                    }),
                    annotation_id: None,
                })),
                DocumentChangeOperation::Edit(new_file),
                DocumentChangeOperation::Edit(source_edit),
            ])),
            change_annotations: None,
        }),
        is_preferred: Some(true),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::parse_api;
    use crate::parser::parse_script;
    use crate::workspace::class_info;
    use tower_lsp::lsp_types::Url;

    #[test]
    fn member_completion_works() {
        let index = ApiIndex::new(parse_api(include_str!("../../../data/api.json")));
        let text = "package test;\nimport com.nolimitscoaster.*;\npublic class MyScript extends Script {\n  private SceneObject obj;\n  public void f() {\n    obj.\n  }\n}\n";
        let parsed = parse_script(text);
        let uri = Url::parse("file:///tmp/MyScript.nlvm").unwrap();
        let cls = class_info(&index, &parsed, &uri, text);
        let doc = DocState::new(text.to_string(), parsed, cls);
        let offset = text.find("obj.").unwrap() + 4;
        let items = completions(&index, &doc, offset);
        let labels: Vec<String> = items.iter().map(|i| i.label.clone()).collect();
        eprintln!("items: {:?}", labels);
        assert!(
            labels.iter().any(|l| l == "setTranslation"),
            "missing setTranslation: {:?}",
            labels
        );
    }

    #[test]
    fn full_source_member_completion() {
        let index = ApiIndex::new(parse_api(include_str!("../../../data/api.json")));
        let text = "package test;\n\nimport com.nolimitscoaster.*;\n\npublic class MyScript extends Script {\n    private int counter = 0;\n    private SceneObject obj;\n\n    public bool onInit() {\n        Coaster c = sim.getCoaster();\n        Train t = c.getTrain(0);\n        obj = sim.getSceneObjectAt(0);\n        obj.\n        boolean flag = true;\n        return true;\n    }\n}\n";
        let parsed = parse_script(text);
        let uri = Url::parse("file:///tmp/nlvm-smoke/MyScript.nlvm").unwrap();
        let cls = class_info(&index, &parsed, &uri, text);
        let doc = DocState::new(text.to_string(), parsed, cls);
        let offset = text.find("obj.\n").unwrap() + 4;
        let items = completions(&index, &doc, offset);
        let labels: Vec<String> = items.iter().map(|i| i.label.clone()).collect();
        eprintln!(
            "full items ({}): {:?}",
            labels.len(),
            &labels[..labels.len().min(8)]
        );
        assert!(
            labels.iter().any(|l| l == "setTranslation"),
            "missing: {:?}",
            labels
        );
    }
}
