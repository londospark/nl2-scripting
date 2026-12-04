//! Diagnostics derived from the NLVM language reference and the "Tips and
//! Tricks" page.
//!
//! Everything here is a hint unless it is a hard language violation. The
//! performance rules are heuristics from the official page, so they are
//! deliberately non-blocking.

use tower_lsp::lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString, Position};

use crate::api::{ApiIndex, ClassCtx};
use crate::features::DocState;
use crate::lexer::{is_modifier, is_primitive, matching_close, Token, TokenKind};
use crate::parser::ParsedMethod;
use crate::resolve::lookup_symbol;
use crate::textutil::range;

pub const CODE_BOOL: &str = "nlvm-bool";
pub const CODE_STATIC_FINAL: &str = "nlvm-static-final";
pub const CODE_32BIT: &str = "nlvm-prefer-32bit";
pub const CODE_ATAN2: &str = "nlvm-atan2";
pub const CODE_SWITCH: &str = "nlvm-switch";
pub const CODE_NEW_LOOP: &str = "nlvm-new-in-loop";
pub const CODE_STATIC_METHOD: &str = "nlvm-static-method";
pub const CODE_FINAL_METHOD: &str = "nlvm-final-method";
pub const CODE_IDENT: &str = "nlvm-identifier";
pub const CODE_NESTED_CLASS: &str = "nlvm-nested-class";
pub const CODE_MULTI_CLASS: &str = "nlvm-multiple-classes";
pub const CODE_UNSUPPORTED: &str = "nlvm-unsupported";
pub const CODE_ANONYMOUS: &str = "nlvm-anonymous-class";
pub const CODE_GENERICS: &str = "nlvm-generics";

/// True for the non-blocking performance/style hints (which can be disabled).
pub fn is_tip_code(code: &str) -> bool {
    matches!(
        code,
        CODE_STATIC_FINAL
            | CODE_32BIT
            | CODE_ATAN2
            | CODE_SWITCH
            | CODE_NEW_LOOP
            | CODE_STATIC_METHOD
            | CODE_FINAL_METHOD
    )
}

fn hint(doc: &DocState, start: usize, end: usize, code: &str, message: &str) -> Diagnostic {
    Diagnostic {
        range: range(&doc.text, &doc.lines, start, end),
        severity: Some(DiagnosticSeverity::HINT),
        source: Some("nl2".into()),
        message: message.into(),
        code: Some(NumberOrString::String(code.into())),
        ..Default::default()
    }
}

fn error(doc: &DocState, start: usize, end: usize, code: &str, message: &str) -> Diagnostic {
    Diagnostic {
        range: range(&doc.text, &doc.lines, start, end),
        severity: Some(DiagnosticSeverity::ERROR),
        source: Some("nl2".into()),
        message: message.into(),
        code: Some(NumberOrString::String(code.into())),
        ..Default::default()
    }
}

fn method_token(doc: &DocState, method: &ParsedMethod) -> Option<usize> {
    doc.parsed
        .tokens
        .iter()
        .position(|t| t.start == method.start)
}

fn insert_position(doc: &DocState, offset: usize) -> Position {
    doc.lines.position(&doc.text, offset)
}

/// Start of a member declaration: walk back over `[]`, the type, then
/// modifiers. Used for "add static/final here" fixes.
fn declaration_start(tokens: &[Token], name_start: usize) -> usize {
    let idx = match tokens.iter().position(|t| t.start == name_start) {
        Some(i) => i,
        None => return name_start,
    };
    let mut i = idx as isize - 1;
    while i >= 0 {
        let t = &tokens[i as usize];
        if t.text == "]" {
            i -= 2;
            continue;
        }
        if t.kind == TokenKind::Ident || is_primitive(&t.text) || t.text == "." {
            i -= 1;
            continue;
        }
        break;
    }
    let mut start = tokens
        .get((i + 1).max(0) as usize)
        .map(|t| t.start)
        .unwrap_or(name_start);
    while i >= 0 && is_modifier(&tokens[i as usize].text) {
        start = tokens[i as usize].start;
        i -= 1;
    }
    start
}

fn modifier_token_before(tokens: &[Token], name_start: usize, modifier: &str) -> Option<Token> {
    let idx = tokens.iter().position(|t| t.start == name_start)?;
    for i in (0..idx).rev() {
        let t = &tokens[i];
        if t.text == ";" || t.text == "{" || t.text == "}" {
            break;
        }
        if t.text == modifier {
            return Some(t.clone());
        }
    }
    None
}

/// True when the diagnostic line (or the line above) carries
/// `nl2: ignore` / `nl2-ignore`.
pub fn suppressed(doc: &DocState, diag: &Diagnostic) -> bool {
    let code = match &diag.code {
        Some(NumberOrString::String(c)) => c.as_str(),
        _ => "",
    };
    let line = diag.range.start.line as usize;
    for candidate in [line.saturating_sub(1), line] {
        if let Some(text) = doc.text.lines().nth(candidate) {
            if let Some(pos) = text.find("nl2: ignore").or_else(|| text.find("nl2-ignore")) {
                let tail = &text[pos..];
                if tail.contains("nlvm-") {
                    if tail.contains(code) {
                        return true;
                    }
                } else {
                    return true;
                }
            }
        }
    }
    false
}

pub fn additional(index: &ApiIndex, doc: &DocState) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    language_rules(doc, &mut out);
    performance_rules(index, doc, &mut out);
    out
}

/* ---------------------------------------------------------- language rules */

fn language_rules(doc: &DocState, out: &mut Vec<Diagnostic>) {
    let tokens = &doc.parsed.tokens;

    // Characters that can never appear in NLVM identifiers.
    for token in tokens {
        if token.kind != TokenKind::Punct {
            continue;
        }
        if token.text == "$" {
            out.push(error(
                doc,
                token.start,
                token.end,
                CODE_IDENT,
                "'$' is not allowed in NLVM identifiers.",
            ));
        } else if !token.text.is_ascii() {
            out.push(error(
                doc,
                token.start,
                token.end,
                CODE_IDENT,
                "Non-ASCII characters are not allowed in NLVM identifiers.",
            ));
        }
    }

    // Identifiers may not start with a digit: `2Test` lexes as `2` + `Test`.
    for pair in tokens.windows(2) {
        if pair[0].kind == TokenKind::Number
            && pair[0].end == pair[1].start
            && pair[1].kind == TokenKind::Ident
        {
            out.push(error(
                doc,
                pair[0].start,
                pair[1].end,
                CODE_IDENT,
                "Identifiers cannot start with a digit.",
            ));
        }
    }

    // Unsupported constructs listed explicitly by the language reference.
    for token in tokens {
        let word = token.text.as_str();
        let reason = match word {
            "try" | "catch" | "finally" | "throw" | "throws" => {
                Some("NLVM has no exception throwing or handling.")
            }
            "enum" => Some("NLVM has no enums."),
            _ => None,
        };
        if let Some(reason) = reason {
            out.push(error(doc, token.start, token.end, CODE_UNSUPPORTED, reason));
        }
    }

    // Nested and multiple classes; NLVM allows exactly one class per file.
    let mut depth = 0i32;
    let mut top_level_classes = 0;
    for (i, token) in tokens.iter().enumerate() {
        match token.text.as_str() {
            "{" => depth += 1,
            "}" => depth -= 1,
            "class" | "interface" => {
                if depth > 0 {
                    out.push(error(
                        doc,
                        token.start,
                        token.end,
                        CODE_NESTED_CLASS,
                        "NLVM does not allow nested classes; each file declares exactly one class.",
                    ));
                } else {
                    top_level_classes += 1;
                    if top_level_classes > 1 {
                        out.push(error(
                            doc,
                            token.start,
                            token.end,
                            CODE_MULTI_CLASS,
                            "NLVM allows exactly one class per file.",
                        ));
                    }
                    // Generics in the class header.
                    let mut j = i + 1;
                    while j < tokens.len() && tokens[j].text != "{" {
                        if tokens[j].text == "<" {
                            out.push(error(
                                doc,
                                tokens[j].start,
                                tokens[j].end,
                                CODE_GENERICS,
                                "NLVM does not support generics.",
                            ));
                            break;
                        }
                        j += 1;
                    }
                }
            }
            _ => {}
        }
    }

    // Anonymous classes: `new Foo() { ... }`.
    for (i, token) in tokens.iter().enumerate() {
        if token.text != "new" {
            continue;
        }
        let open = match tokens
            .get(i + 1..)
            .and_then(|rest| rest.iter().position(|t| t.text == "(").map(|p| p + i + 1))
        {
            Some(o) => o,
            None => continue,
        };
        if let Some(close) = matching_close(tokens, open, "(", ")") {
            if tokens.get(close + 1).map(|t| t.text.as_str()) == Some("{") {
                out.push(error(
                    doc,
                    token.start,
                    tokens[close + 1].end,
                    CODE_ANONYMOUS,
                    "NLVM does not support anonymous classes.",
                ));
            }
        }
    }
}

/* ------------------------------------------------------- performance rules */

fn performance_rules(index: &ApiIndex, doc: &DocState, out: &mut Vec<Diagnostic>) {
    let tokens = &doc.parsed.tokens;

    // Constants should be static final.
    for field in &doc.parsed.fields {
        let is_final = field.modifiers.iter().any(|m| m == "final");
        let is_static = field.modifiers.iter().any(|m| m == "static");
        if is_final && !is_static && field.has_init {
            if let Some(tok) = modifier_token_before(tokens, field.start, "final") {
                out.push(hint(
                    doc,
                    tok.start,
                    tok.end,
                    CODE_STATIC_FINAL,
                    "Declare constants as 'static final'; they are accessed faster.",
                ));
            }
        }
    }

    // 64-bit types are slower than the 32-bit ones.
    for token in tokens {
        if token.text == "double" || token.text == "long" {
            out.push(hint(
                doc,
                token.start,
                token.end,
                CODE_32BIT,
                "Prefer 'float'/'int' unless you need 64-bit precision; the engine is optimised for 32-bit types.",
            ));
        }
    }

    // Math.atan(x / y) → Math.atan2(x, y)
    for (i, token) in tokens.iter().enumerate() {
        if token.text != "atan" || i < 2 {
            continue;
        }
        if tokens[i - 1].text != "." || tokens[i - 2].text != "Math" {
            continue;
        }
        if tokens.get(i + 1).map(|t| t.text.as_str()) != Some("(") {
            continue;
        }
        if let Some(close) = matching_close(tokens, i + 1, "(", ")") {
            let has_div = tokens[i + 2..close].iter().any(|t| t.text == "/");
            if has_div {
                out.push(hint(
                    doc,
                    tokens[i - 2].start,
                    tokens[close].end,
                    CODE_ATAN2,
                    "Prefer Math.atan2(x, y) over Math.atan(x / y): faster and safe when y is near zero.",
                ));
            }
        }
    }

    // Three or more if / else-if branches.
    let mut chains_reported = 0usize;
    for (i, token) in tokens.iter().enumerate() {
        if token.text != "if" {
            continue;
        }
        if i > 0 && tokens[i - 1].text == "else" {
            continue;
        }
        let (len, end_token) = if_chain(tokens, i);
        if len >= 3 {
            out.push(hint(
                doc,
                token.start,
                tokens[end_token].end,
                CODE_SWITCH,
                "Prefer a switch over three or more if/else-if branches; it is faster.",
            ));
            chains_reported += 1;
        }
    }
    let _ = chains_reported;

    // Allocation inside a loop or in a per-frame callback.
    let loops = loop_bodies(tokens);
    let per_frame: Vec<(usize, usize)> = doc
        .parsed
        .methods
        .iter()
        .filter(|m| m.name == "onNextFrame" || m.name == "onLateUpdate")
        .filter_map(|m| {
            let (s, e) = (m.body_start?, m.body_end?);
            Some((tokens[s].start, tokens[e].end))
        })
        .collect();

    let mut reported_new = Vec::new();
    for token in tokens {
        if token.text != "new" {
            continue;
        }
        let in_loop = loops
            .iter()
            .any(|(s, e)| *s <= token.start && token.end <= *e);
        let in_frame = per_frame
            .iter()
            .any(|(s, e)| *s <= token.start && token.end <= *e);
        if (in_loop || in_frame) && !reported_new.contains(&token.start) {
            reported_new.push(token.start);
            out.push(hint(
                doc,
                token.start,
                token.end,
                CODE_NEW_LOOP,
                if in_loop {
                    "Avoid 'new' inside loops; reuse objects to reduce garbage-collector work."
                } else {
                    "Avoid 'new' in per-frame callbacks; cache and reuse objects in onInit."
                },
            ));
        }
    }

    // Method could be static / final.
    for method in &doc.parsed.methods {
        if method.modifiers.iter().any(|m| m == "static") {
            continue;
        }
        if ancestor_has_method(index, doc, &method.name) {
            continue;
        }
        if instance_free(index, doc, method) {
            if let Some(tok) = method_token(doc, method) {
                let insert = declaration_start(tokens, method.start);
                out.push(Diagnostic {
                    data: Some(serde_json::json!({
                        "fix": "add-static",
                        "insert": insert_position(doc, insert),
                    })),
                    ..hint(
                        doc,
                        tok,
                        tokens.get(tok).map(|t| t.end).unwrap_or(doc.text.len()),
                        CODE_STATIC_METHOD,
                        "This method does not use instance state; declaring it 'static' is faster.",
                    )
                });
            }
        } else if method.modifiers.iter().any(|m| m == "public")
            && !method.modifiers.iter().any(|m| m == "final")
            && !class_is_extended(index, doc)
        {
            if let Some(tok) = method_token(doc, method) {
                let insert = declaration_start(tokens, method.start);
                out.push(Diagnostic {
                    data: Some(serde_json::json!({
                        "fix": "add-final",
                        "insert": insert_position(doc, insert),
                    })),
                    ..hint(
                        doc,
                        tok,
                        doc.parsed.tokens[tok].end,
                        CODE_FINAL_METHOD,
                        "Declare public non-static methods 'final' when they are not overridden; dispatch is faster.",
                    )
                });
            }
        }
    }
}

fn if_chain(tokens: &[Token], if_idx: usize) -> (usize, usize) {
    let mut count = 0;
    let mut current = Some(if_idx);
    let mut end = if_idx;
    while let Some(idx) = current {
        count += 1;
        let open = match tokens[idx..].iter().position(|t| t.text == "(") {
            Some(p) => idx + p,
            None => break,
        };
        let close = match matching_close(tokens, open, "(", ")") {
            Some(c) => c,
            None => break,
        };
        let body_start = close + 1;
        let after_body = if tokens.get(body_start).map(|t| t.text.as_str()) == Some("{") {
            matching_close(tokens, body_start, "{", "}").map(|i| i + 1)
        } else {
            let mut j = body_start;
            let mut depth = 0i32;
            while j < tokens.len() {
                match tokens[j].text.as_str() {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => depth -= 1,
                    ";" if depth == 0 => {
                        j += 1;
                        break;
                    }
                    _ => {}
                }
                j += 1;
            }
            Some(j)
        };
        let after = match after_body {
            Some(i) if i < tokens.len() => i,
            _ => break,
        };
        if tokens[after].text == "else" {
            match tokens.get(after + 1).map(|t| t.text.as_str()) {
                Some("if") => {
                    current = Some(after + 1);
                    end = after.saturating_sub(1);
                    continue;
                }
                Some("{") => {
                    count += 1;
                    end = matching_close(tokens, after + 1, "{", "}").unwrap_or(after + 1);
                    break;
                }
                _ => break,
            }
        }
        end = after.saturating_sub(1);
        break;
    }
    (count, end)
}

/// Byte ranges of `for`/`while` bodies.
fn loop_bodies(tokens: &[Token]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        if token.text != "for" && token.text != "while" {
            continue;
        }
        let open = match tokens.get(i + 1).map(|t| t.text.as_str()) {
            Some("(") => i + 1,
            _ => continue,
        };
        let close = match matching_close(tokens, open, "(", ")") {
            Some(c) => c,
            None => continue,
        };
        let body = close + 1;
        if tokens.get(body).map(|t| t.text.as_str()) == Some("{") {
            if let Some(end) = matching_close(tokens, body, "{", "}") {
                out.push((tokens[body].start, tokens[end].end));
            }
        } else if let Some(t) = tokens.get(body) {
            let mut j = body;
            let mut depth = 0i32;
            while j < tokens.len() {
                match tokens[j].text.as_str() {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => depth -= 1,
                    ";" if depth == 0 => {
                        out.push((t.start, tokens[j].end));
                        break;
                    }
                    _ => {}
                }
                j += 1;
            }
        }
    }
    out
}

fn ancestor_has_method(index: &ApiIndex, doc: &DocState, name: &str) -> bool {
    let cls = match &doc.cls {
        Some(c) => c,
        None => return false,
    };
    let mut stack: Vec<String> = Vec::new();
    if let Some(p) = &cls.extends {
        stack.push(p.clone());
    }
    stack.extend(cls.implements.clone());

    let mut seen = std::collections::HashSet::new();
    while let Some(fqn) = stack.pop() {
        if !seen.insert(fqn.clone()) {
            continue;
        }
        let ancestor = match index
            .by_fqn(&fqn)
            .cloned()
            .or_else(|| index.find_by_name(&fqn, &[]))
        {
            Some(a) => a,
            // An unresolved ancestor could define this method; be conservative.
            None => return true,
        };
        if ancestor.methods.iter().any(|m| m.name == name) {
            return true;
        }
        if let Some(p) = &ancestor.extends {
            stack.push(p.clone());
        }
        stack.extend(ancestor.implements.clone());
    }
    false
}

fn class_is_extended(index: &ApiIndex, doc: &DocState) -> bool {
    let cls = match &doc.cls {
        Some(c) => c,
        None => return false,
    };
    index.all().any(|c| {
        c.uri.is_some()
            && (c.extends.as_deref() == Some(cls.fqn.as_str())
                || c.extends.as_deref() == Some(cls.name.as_str()))
    })
}

fn instance_free(index: &ApiIndex, doc: &DocState, method: &ParsedMethod) -> bool {
    let cls = match &doc.cls {
        Some(c) => c,
        None => return true,
    };
    let (body_start, body_end) = match (method.body_start, method.body_end) {
        (Some(s), Some(e)) => (s, e),
        _ => return false,
    };
    let ctx = ClassCtx::of(Some(cls));
    let tokens = &doc.parsed.tokens;

    for i in body_start + 1..body_end {
        let token = &tokens[i];
        if token.text == "this" || token.text == "super" {
            return false;
        }
        if token.kind != TokenKind::Ident {
            continue;
        }
        if i > 0 && tokens[i - 1].text == "." {
            // Only `this.x` / `super.x` reach instance state; `other.x` does not.
            if i >= 2 && (tokens[i - 2].text == "this" || tokens[i - 2].text == "super") {
                if let Some((_, member)) = index.find_member(cls, &token.text) {
                    if !member.is_static() {
                        return false;
                    }
                }
            }
            continue;
        }
        if let Some(sym) = lookup_symbol(index, &token.text, &ctx, &doc.parsed.locals, token.start)
        {
            if let Some((_, member)) = &sym.member {
                if !member.is_static() {
                    return false;
                }
            }
        }
    }
    true
}
