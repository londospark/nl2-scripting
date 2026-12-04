//! Forgiving structural parser for NLVM source files.

use crate::lexer::{is_modifier, is_primitive, matching_close, tokenize, Token, TokenKind};

#[derive(Debug, Clone)]
pub struct ParsedParam {
    pub name: String,
    pub ty: String,
    pub start: usize,
}

#[derive(Debug, Clone)]
pub struct ParsedField {
    pub name: String,
    pub ty: String,
    pub modifiers: Vec<String>,
    pub start: usize,
    pub has_init: bool,
    pub doc: String,
}

#[derive(Debug, Clone)]
pub struct ParsedMethod {
    pub name: String,
    pub return_type: Option<String>,
    pub params: Vec<ParsedParam>,
    pub modifiers: Vec<String>,
    pub start: usize,
    pub body_start: Option<usize>,
    pub body_end: Option<usize>,
    pub doc: String,
}

#[derive(Debug, Clone)]
pub struct LocalDecl {
    pub name: String,
    pub ty: String,
    pub start: usize,
    pub scope_start: usize,
    pub scope_end: usize,
}

#[derive(Debug, Clone, Default)]
pub struct ParsedScript {
    pub tokens: Vec<Token>,
    pub package: String,
    pub imports: Vec<String>,
    pub name: Option<String>,
    pub kind: Option<String>,
    pub modifiers: Vec<String>,
    pub extends_raw: Option<String>,
    pub extends_raw_list: Vec<String>,
    pub implements_raw: Vec<String>,
    pub doc: String,
    pub header_start: usize,
    pub decl_start: usize,
    pub body_start: Option<usize>,
    pub body_end: usize,
    pub fields: Vec<ParsedField>,
    pub methods: Vec<ParsedMethod>,
    pub constructors: Vec<ParsedMethod>,
    pub locals: Vec<LocalDecl>,
}

fn is_statement_start(text: &str) -> bool {
    matches!(text, "{" | "}" | ";" | "(" | "," | ":")
}

pub fn parse_type_at(tokens: &[Token], i: usize) -> Option<(String, usize)> {
    let first = tokens.get(i)?;
    if !(first.kind == TokenKind::Ident || is_primitive(&first.text)) {
        return None;
    }
    let mut ty = first.text.clone();
    let mut j = i + 1;

    while tokens.get(j).map(|t| t.text.as_str()) == Some(".")
        && tokens.get(j + 1).map(|t| t.kind) == Some(TokenKind::Ident)
    {
        ty.push('.');
        ty.push_str(&tokens[j + 1].text);
        j += 2;
    }

    while tokens.get(j).map(|t| t.text.as_str()) == Some("[")
        && tokens.get(j + 1).map(|t| t.text.as_str()) == Some("]")
    {
        ty.push_str("[]");
        j += 2;
    }

    Some((ty, j))
}

fn skip_initializer(tokens: &[Token], mut i: usize, end: usize) -> usize {
    let mut depth = 0i32;
    while i < end {
        match tokens[i].text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
            }
            "," | ";" if depth == 0 => return i,
            _ => {}
        }
        i += 1;
    }
    end
}

fn split_comma_list(tokens: &[Token], from: usize, to: usize) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut depth = 0i32;
    let mut start = from;
    for (i, token) in tokens.iter().enumerate().take(to).skip(from) {
        match token.text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            "," if depth == 0 => {
                ranges.push((start, i));
                start = i + 1;
            }
            _ => {}
        }
    }
    ranges.push((start, to));
    ranges
}

fn parse_params(tokens: &[Token], open: usize, close: usize) -> Vec<ParsedParam> {
    let mut params = Vec::new();
    for (from, to) in split_comma_list(tokens, open + 1, close) {
        if from >= to {
            continue;
        }
        if let Some((ty, next)) = parse_type_at(tokens, from) {
            let (name, start) = if next < to && tokens[next].kind == TokenKind::Ident {
                (tokens[next].text.clone(), tokens[next].start)
            } else {
                (String::new(), tokens[from].start)
            };
            params.push(ParsedParam { name, ty, start });
        }
    }
    params
}

fn join_name(tokens: &[Token], from: usize, to: usize) -> Option<String> {
    let mut out = String::new();
    for t in &tokens[from..to] {
        if t.kind != TokenKind::Ident && t.text != "." {
            return None;
        }
        out.push_str(&t.text);
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn enclosing_block(tokens: &[Token], index: usize) -> (usize, usize) {
    let mut i = index as isize;
    while i >= 0 {
        let idx = i as usize;
        if tokens[idx].text == "{" {
            if let Some(close) = matching_close(tokens, idx, "{", "}") {
                if close > index {
                    return (tokens[idx].start, tokens[close].end);
                }
            }
        }
        i -= 1;
    }
    (0, usize::MAX)
}

fn doc_before(text: &str, offset: usize) -> String {
    let before = &text[..offset.min(text.len())];
    let trimmed = before.trim_end();
    if !trimmed.ends_with("*/") {
        return String::new();
    }
    let start = match trimmed.rfind("/**") {
        Some(i) => i,
        None => return String::new(),
    };
    let body = &trimmed[start + 3..trimmed.len() - 2];
    let mut lines = Vec::new();
    for line in body.lines() {
        let line = line.trim();
        let line = line.strip_prefix('*').unwrap_or(line).trim();
        if !line.is_empty() {
            lines.push(line.to_string());
        }
    }
    lines.join("\n")
}

pub fn parse_script(text: &str) -> ParsedScript {
    let tokens = tokenize(text);
    let mut result = ParsedScript {
        body_end: tokens.len(),
        ..Default::default()
    };
    result.tokens = tokens;

    let mut class_index: Option<usize> = None;
    {
        let toks = &result.tokens;
        let mut i = 0;
        while i < toks.len() {
            let t = &toks[i];
            match t.text.as_str() {
                "package" => {
                    let mut j = i + 1;
                    let mut name = String::new();
                    while j < toks.len() && toks[j].text != ";" {
                        name.push_str(&toks[j].text);
                        j += 1;
                    }
                    result.package = name;
                    i = j;
                }
                "import" => {
                    let mut j = i + 1;
                    let mut name = String::new();
                    while j < toks.len() && toks[j].text != ";" {
                        name.push_str(&toks[j].text);
                        j += 1;
                    }
                    if !name.is_empty() {
                        result.imports.push(name);
                    }
                    i = j;
                }
                "class" | "interface" => {
                    let mut depth = 0i32;
                    for tok in &toks[..i] {
                        match tok.text.as_str() {
                            "{" => depth += 1,
                            "}" => depth -= 1,
                            _ => {}
                        }
                    }
                    if depth == 0 {
                        class_index = Some(i);
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    let i = match class_index {
        Some(i) => i,
        None => return result,
    };

    result.kind = Some(result.tokens[i].text.clone());
    result.decl_start = result
        .tokens
        .get(i + 1)
        .map(|t| t.start)
        .unwrap_or(result.tokens[i].start);
    if let Some(t) = result.tokens.get(i + 1) {
        if t.kind == TokenKind::Ident {
            result.name = Some(t.text.clone());
        }
    }
    let mut k = i as isize - 1;
    let mut header_start = result.tokens[i].start;
    while k >= 0 && is_modifier(&result.tokens[k as usize].text) {
        header_start = result.tokens[k as usize].start;
        result
            .modifiers
            .insert(0, result.tokens[k as usize].text.clone());
        k -= 1;
    }
    result.header_start = header_start;
    result.doc = doc_before(text, header_start);

    let mut j = i + 2;
    let mut mode: Option<&str> = None;
    let mut extends_parts: Vec<String> = Vec::new();
    let mut implements_parts: Vec<String> = Vec::new();
    let mut part_start: Option<usize> = None;

    while j < result.tokens.len() && result.tokens[j].text != "{" {
        let word = result.tokens[j].text.clone();
        if word == "extends" || word == "implements" {
            if let Some(ps) = part_start.take() {
                if let Some(name) = join_name(&result.tokens, ps, j) {
                    if mode == Some("extends") {
                        extends_parts.push(name);
                    } else {
                        implements_parts.push(name);
                    }
                }
            }
            mode = Some(if word == "extends" {
                "extends"
            } else {
                "implements"
            });
        } else if word == "," {
            if let Some(ps) = part_start.take() {
                if let Some(name) = join_name(&result.tokens, ps, j) {
                    if mode == Some("extends") {
                        extends_parts.push(name);
                    } else {
                        implements_parts.push(name);
                    }
                }
            }
        } else if part_start.is_none() && mode.is_some() {
            part_start = Some(j);
        }
        j += 1;
    }
    if let Some(ps) = part_start {
        if let Some(name) = join_name(&result.tokens, ps, j) {
            if mode == Some("extends") {
                extends_parts.push(name);
            } else {
                implements_parts.push(name);
            }
        }
    }
    result.extends_raw = extends_parts.first().cloned();
    result.extends_raw_list = extends_parts;
    result.implements_raw = implements_parts;

    if j >= result.tokens.len() {
        return result;
    }
    let body_start = j;
    let body_end = matching_close(&result.tokens, j, "{", "}").unwrap_or(result.tokens.len());
    result.body_start = Some(body_start);
    result.body_end = body_end;

    let class_name = result.name.clone().unwrap_or_default();
    let mut i = body_start + 1;

    while i < body_end {
        if result.tokens[i].text == ";" {
            i += 1;
            continue;
        }

        let member_start = result.tokens[i].start;
        let mut mods: Vec<String> = Vec::new();
        while i < body_end && is_modifier(&result.tokens[i].text) {
            mods.push(result.tokens[i].text.clone());
            i += 1;
        }

        // Constructor.
        if i + 1 < body_end
            && result.tokens[i].kind == TokenKind::Ident
            && result.tokens[i].text == class_name
            && result.tokens[i + 1].text == "("
        {
            let open = i + 1;
            let close = match matching_close(&result.tokens, open, "(", ")") {
                Some(c) => c,
                None => break,
            };
            let start = result.tokens[i].start;
            let params = parse_params(&result.tokens, open, close);
            let mut after = close + 1;
            let mut body_start_m = None;
            let mut body_end_m = None;
            if result.tokens.get(after).map(|t| t.text.as_str()) == Some("{") {
                body_start_m = Some(after);
                body_end_m = matching_close(&result.tokens, after, "{", "}");
                after = body_end_m.map(|e| e + 1).unwrap_or(after + 1);
            } else if result.tokens.get(after).map(|t| t.text.as_str()) == Some(";") {
                after += 1;
            }
            result.constructors.push(ParsedMethod {
                name: class_name.clone(),
                return_type: None,
                params,
                modifiers: mods,
                start,
                body_start: body_start_m,
                body_end: body_end_m,
                doc: doc_before(text, member_start),
            });
            i = after;
            continue;
        }

        let (ty, next) = match parse_type_at(&result.tokens, i) {
            Some(v) => v,
            None => {
                i = skip_initializer(&result.tokens, i, body_end) + 1;
                continue;
            }
        };

        let name_tok = match result.tokens.get(next) {
            Some(t) if t.kind == TokenKind::Ident => t.clone(),
            _ => {
                i = skip_initializer(&result.tokens, next, body_end) + 1;
                continue;
            }
        };

        let member_name = name_tok.text.clone();
        let start = name_tok.start;
        i = next + 1;

        if result.tokens.get(i).map(|t| t.text.as_str()) == Some("(") {
            let close = match matching_close(&result.tokens, i, "(", ")") {
                Some(c) => c,
                None => break,
            };
            let params = parse_params(&result.tokens, i, close);
            let mut after = close + 1;
            let mut body_start_m = None;
            let mut body_end_m = None;
            if result.tokens.get(after).map(|t| t.text.as_str()) == Some("{") {
                body_start_m = Some(after);
                body_end_m = matching_close(&result.tokens, after, "{", "}");
                after = body_end_m.map(|e| e + 1).unwrap_or(after + 1);
            } else if result.tokens.get(after).map(|t| t.text.as_str()) == Some(";") {
                after += 1;
            }
            result.methods.push(ParsedMethod {
                name: member_name,
                return_type: Some(ty),
                params,
                modifiers: mods,
                start,
                body_start: body_start_m,
                body_end: body_end_m,
                doc: doc_before(text, member_start),
            });
            i = after;
            continue;
        }

        // Field declaration(s).
        let mut current_type = ty;
        let mut decl_name: Option<Token> = Some(name_tok);
        let mut j = next;
        loop {
            let name = match &decl_name {
                Some(t) if t.kind == TokenKind::Ident => t.clone(),
                _ => break,
            };
            j += 1;
            while result.tokens.get(j).map(|t| t.text.as_str()) == Some("[")
                && result.tokens.get(j + 1).map(|t| t.text.as_str()) == Some("]")
            {
                current_type.push_str("[]");
                j += 2;
            }
            let has_init = result.tokens.get(j).map(|t| t.text.as_str()) == Some("=");
            result.fields.push(ParsedField {
                name: name.text.clone(),
                ty: current_type.clone(),
                modifiers: mods.clone(),
                start: name.start,
                has_init,
                doc: doc_before(text, member_start),
            });
            if has_init {
                j = skip_initializer(&result.tokens, j, body_end);
            }
            if result.tokens.get(j).map(|t| t.text.as_str()) == Some(",") {
                j += 1;
                decl_name = result.tokens.get(j).cloned();
                continue;
            }
            if result.tokens.get(j).map(|t| t.text.as_str()) == Some(";") {
                j += 1;
            }
            break;
        }
        i = j;
    }

    // Locals and parameters.
    let methods = result.methods.clone();
    for method in &methods {
        let (body_start, body_end) = match (method.body_start, method.body_end) {
            (Some(s), Some(e)) => (s, e),
            _ => continue,
        };
        let scope = (result.tokens[body_start].start, result.tokens[body_end].end);
        for p in &method.params {
            result.locals.push(LocalDecl {
                name: p.name.clone(),
                ty: p.ty.clone(),
                start: p.start,
                scope_start: scope.0,
                scope_end: scope.1,
            });
        }
        let mut out = Vec::new();
        collect_locals(&result.tokens, body_start + 1, body_end, scope, &mut out);
        result.locals.extend(out);
    }

    result
}

fn collect_locals(
    tokens: &[Token],
    from: usize,
    to: usize,
    method_scope: (usize, usize),
    out: &mut Vec<LocalDecl>,
) {
    let mut i = from;
    while i < to {
        let prev = if i == 0 {
            "{".to_string()
        } else {
            tokens[i - 1].text.clone()
        };
        if !is_statement_start(&prev) {
            i += 1;
            continue;
        }
        let (ty, next) = match parse_type_at(tokens, i) {
            Some(v) => v,
            None => {
                i += 1;
                continue;
            }
        };
        let name = match tokens.get(next) {
            Some(t) if t.kind == TokenKind::Ident => t.clone(),
            _ => {
                i += 1;
                continue;
            }
        };
        let after = tokens.get(next + 1).map(|t| t.text.as_str()).unwrap_or("");
        if !matches!(after, "=" | ";" | "," | ")" | ":") {
            i += 1;
            continue;
        }
        let block = enclosing_block(tokens, i);
        out.push(LocalDecl {
            name: name.text.clone(),
            ty,
            start: name.start,
            scope_start: block.0.max(method_scope.0),
            scope_end: block.1.min(method_scope.1),
        });
        i = next + 1;
    }
}
