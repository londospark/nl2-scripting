//! A semantic checker for NLVM.
//!
//! This is a separate pass from name resolution: it walks method bodies with
//! scopes, checks assignments, calls, returns, conditions, operators, access
//! rules and class-level rules, and reports errors instead of guessing.

use std::collections::{HashMap, HashSet};

use tower_lsp::lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString};

use crate::api::{is_primitive, split_array, ApiIndex, ClassCtx, ClassInfo, MemberInfo, TypeRef};
use crate::features::DocState;
use crate::lexer::{matching_close, Token, TokenKind};
use crate::parser::{parse_type_at, ParsedMethod};
use crate::textutil::range;

pub const CODE_TYPE: &str = "nlvm-type";
pub const CODE_CALL: &str = "nlvm-call";
pub const CODE_UNDEFINED: &str = "nlvm-undefined";
pub const CODE_RETURN: &str = "nlvm-return";
pub const CODE_ACCESS: &str = "nlvm-access";
pub const CODE_DUPLICATE: &str = "nlvm-duplicate";
pub const CODE_ABSTRACT: &str = "nlvm-abstract";
pub const CODE_OVERRIDE: &str = "nlvm-override";
pub const CODE_CONDITION: &str = "nlvm-condition";
pub const CODE_INTERFACE: &str = "nlvm-interface";

pub const CODES: &[&str] = &[
    CODE_TYPE,
    CODE_CALL,
    CODE_UNDEFINED,
    CODE_RETURN,
    CODE_ACCESS,
    CODE_DUPLICATE,
    CODE_ABSTRACT,
    CODE_OVERRIDE,
    CODE_CONDITION,
    CODE_INTERFACE,
];

pub fn is_checker_code(code: &str) -> bool {
    CODES.contains(&code)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeChecking {
    Off,
    Warnings,
    Errors,
}

impl TypeChecking {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "warnings" => Some(Self::Warnings),
            "errors" => Some(Self::Errors),
            _ => None,
        }
    }
}

/// Apply user settings to a complete diagnostic set.
pub fn filter_diagnostics(
    diagnostics: Vec<Diagnostic>,
    tips: bool,
    type_checking: TypeChecking,
    ignored: &HashSet<String>,
) -> Vec<Diagnostic> {
    diagnostics
        .into_iter()
        .filter_map(|mut diag| {
            let code = match &diag.code {
                Some(NumberOrString::String(code)) => code.clone(),
                _ => return Some(diag),
            };
            if ignored.contains(&code) {
                return None;
            }
            if crate::tips::is_tip_code(&code) {
                return if tips { Some(diag) } else { None };
            }
            if is_checker_code(&code) {
                match type_checking {
                    TypeChecking::Off => return None,
                    TypeChecking::Warnings => {
                        diag.severity = Some(DiagnosticSeverity::WARNING);
                    }
                    TypeChecking::Errors => {}
                }
            }
            Some(diag)
        })
        .collect()
}

/// Skip semantic checks while a document is syntactically incomplete, so
/// diagnostics do not flicker on every keystroke.
pub fn syntax_complete(doc: &DocState) -> bool {
    let mut braces = 0i32;
    let mut parens = 0i32;
    let mut brackets = 0i32;
    for token in &doc.parsed.tokens {
        match token.text.as_str() {
            "{" => braces += 1,
            "}" => {
                braces -= 1;
                if braces < 0 {
                    return false;
                }
            }
            "(" => parens += 1,
            ")" => {
                parens -= 1;
                if parens < 0 {
                    return false;
                }
            }
            "[" => brackets += 1,
            "]" => {
                brackets -= 1;
                if brackets < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    if braces != 0 || parens != 0 || brackets != 0 {
        return false;
    }
    match doc.parsed.tokens.last() {
        Some(t) => t.text == ";" || t.text == "}",
        None => true,
    }
}

#[derive(Debug, Clone)]
struct Var {
    ty: TypeRef,
}

#[derive(Debug, Clone)]
struct Expr {
    ty: TypeRef,
    /// True when the expression denotes a class rather than an instance.
    is_type: bool,
}

struct Checker<'a> {
    index: &'a ApiIndex,
    doc: &'a DocState,
    out: Vec<Diagnostic>,
    scopes: Vec<HashMap<String, Var>>,
    current: ClassInfo,
    ret: TypeRef,
    static_ctx: bool,
    loop_depth: usize,
    pos: usize,
    end: usize,
}

pub fn check(index: &ApiIndex, doc: &DocState) -> Vec<Diagnostic> {
    if !syntax_complete(doc) {
        return Vec::new();
    }
    let cls = match &doc.cls {
        Some(c) => c.clone(),
        None => return Vec::new(),
    };
    let mut checker = Checker {
        index,
        doc,
        out: Vec::new(),
        scopes: Vec::new(),
        current: cls.clone(),
        ret: TypeRef {
            raw: "void".into(),
            cls: None,
            array_dims: 0,
        },
        static_ctx: false,
        loop_depth: 0,
        pos: 0,
        end: 0,
    };
    checker.check_class();
    checker.out
}

impl<'a> Checker<'a> {
    fn ctx(&self) -> ClassCtx {
        ClassCtx::of(Some(&self.current))
    }

    fn tokens(&self) -> &[Token] {
        &self.doc.parsed.tokens
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens().get(self.pos)
    }

    fn at(&self, text: &str) -> bool {
        self.peek().map(|t| t.text == text).unwrap_or(false)
    }

    fn bump(&mut self) -> Option<Token> {
        let t = self.tokens().get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn error(&mut self, start: usize, end: usize, code: &str, message: String) {
        self.out.push(Diagnostic {
            range: range(&self.doc.text, &self.doc.lines, start, end),
            severity: Some(DiagnosticSeverity::ERROR),
            source: Some("nl2".into()),
            message,
            code: Some(NumberOrString::String(code.into())),
            ..Default::default()
        });
    }

    fn warning(&mut self, start: usize, end: usize, code: &str, message: String) {
        self.out.push(Diagnostic {
            range: range(&self.doc.text, &self.doc.lines, start, end),
            severity: Some(DiagnosticSeverity::WARNING),
            source: Some("nl2".into()),
            message,
            code: Some(NumberOrString::String(code.into())),
            ..Default::default()
        });
    }

    /* ---------------------------------------------------------- class */

    fn check_class(&mut self) {
        self.final_rules();
        self.interface_rules();

        let fields = self.doc.parsed.fields.clone();
        let mut field_names = HashSet::new();
        for field in &fields {
            let ty = self.resolve_ty(&field.ty, field.start, field.start + field.ty.len());
            if !field_names.insert(field.name.clone()) {
                self.error(
                    field.start,
                    field.start + field.name.len(),
                    CODE_DUPLICATE,
                    format!("Duplicate field `{}`.", field.name),
                );
            }

            // Initializer: find `=` after the field name.
            let name_idx = self.tokens().iter().position(|t| t.start == field.start);
            if let Some(idx) = name_idx {
                let j = idx + 1;
                if self.tokens().get(j).map(|t| t.text.as_str()) == Some("=") {
                    self.pos = j + 1;
                    self.end = self
                        .tokens()
                        .iter()
                        .position(|t| t.start > field.start && t.text == ";")
                        .unwrap_or(self.tokens().len());
                    let init = self.expression(0);
                    if !self.assignable(&init.ty, &ty) {
                        self.error(
                            field.start,
                            field.start + field.name.len(),
                            CODE_TYPE,
                            format!(
                                "Cannot assign `{}` to `{}`.",
                                self.display(&init.ty),
                                self.display(&ty)
                            ),
                        );
                    }
                    let _ = (idx, j);
                }
            }
        }

        let methods = self.doc.parsed.methods.clone();
        let constructors = self.doc.parsed.constructors.clone();
        let mut seen = HashSet::new();
        for method in methods.iter().chain(constructors.iter()) {
            let key = self.signature_key(&method.name, &method.params);
            if !seen.insert(key.clone()) {
                self.error(
                    method.start,
                    method.start + method.name.len(),
                    CODE_DUPLICATE,
                    format!("Duplicate method signature `{}`", key),
                );
            }
            self.check_method(method);
        }
    }

    fn check_method(&mut self, method: &ParsedMethod) {
        let ret = match &method.return_type {
            Some(ty) => self.resolve_ty(ty, method.start, method.start + method.name.len()),
            None => TypeRef {
                raw: "void".into(),
                cls: None,
                array_dims: 0,
            },
        };
        let (start, end) = match (method.body_start, method.body_end) {
            (Some(s), Some(e)) => (s, e),
            _ => return,
        };
        if method.return_type.is_some() && method.modifiers.iter().any(|m| m == "abstract") {
            return;
        }

        self.scopes.clear();
        self.scopes.push(HashMap::new());
        for p in &method.params {
            let ty = self.resolve_ty(&p.ty, p.start, p.start + p.ty.len());
            if let Some(scope) = self.scopes.last_mut() {
                scope.insert(p.name.clone(), Var { ty });
            }
        }
        self.ret = ret.clone();
        self.static_ctx = method.modifiers.iter().any(|m| m == "static");
        self.loop_depth = 0;
        self.pos = start + 1;
        self.end = end;
        self.block_body();

        if !self.ret_is_void() && !returns_on_all_paths(self.tokens(), start + 1, end) {
            self.error(
                method.start,
                method.start + method.name.len(),
                CODE_RETURN,
                "Not all paths return a value.".into(),
            );
        }
    }

    fn ret_is_void(&self) -> bool {
        self.ret.raw == "void" || self.ret.raw == "?"
    }

    /* ------------------------------------------------------ statements */

    fn block_body(&mut self) {
        while self.pos < self.end {
            if self.at("}") {
                return;
            }
            self.statement();
        }
    }

    fn statement(&mut self) {
        if self.at(";") {
            self.bump();
            return;
        }
        if self.at("{") {
            self.scopes.push(HashMap::new());
            self.bump();
            self.block_body();
            if self.at("}") {
                self.bump();
            }
            self.scopes.pop();
            return;
        }
        if self.at("if") {
            self.if_statement();
            return;
        }
        if self.at("while") {
            self.while_statement();
            return;
        }
        if self.at("do") {
            self.do_statement();
            return;
        }
        if self.at("for") {
            self.for_statement();
            return;
        }
        if self.at("switch") {
            self.switch_statement();
            return;
        }
        if self.at("return") {
            self.return_statement();
            return;
        }
        if self.at("break") || self.at("continue") {
            let token = self.bump();
            if self.loop_depth == 0 {
                if let Some(t) = token {
                    self.error(
                        t.start,
                        t.end,
                        CODE_CONDITION,
                        "`break`/`continue` outside a loop or switch.".into(),
                    );
                }
            }
            self.skip_to_statement_end();
            return;
        }
        if self.at("try") || self.at("catch") || self.at("finally") || self.at("throw") {
            self.bump();
            self.skip_to_statement_end();
            return;
        }

        // Local declaration?
        if let Some((ty, next)) = parse_type_at(self.tokens(), self.pos) {
            if self
                .tokens()
                .get(next)
                .map(|t| t.kind == TokenKind::Ident)
                .unwrap_or(false)
            {
                self.declaration(&ty, next);
                return;
            }
        }

        // Expression / assignment statement.
        let lhs = self.expression(0);
        if let Some(op) = self.peek().map(|t| t.text.clone()) {
            if matches!(
                op.as_str(),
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
            ) {
                self.bump();
                let rhs = self.expression(0);
                if op == "=" {
                    if !self.assignable(&rhs.ty, &lhs.ty) {
                        self.error(
                            self.prev_start(),
                            self.prev_end(),
                            CODE_TYPE,
                            format!(
                                "Cannot assign `{}` to `{}`.",
                                self.display(&rhs.ty),
                                self.display(&lhs.ty)
                            ),
                        );
                    }
                } else if !self.numeric(&lhs.ty) || !self.numeric(&rhs.ty) {
                    self.error(
                        self.prev_start(),
                        self.prev_end(),
                        CODE_TYPE,
                        "Compound assignment requires numeric operands.".into(),
                    );
                }
            }
        }
        self.skip_to_statement_end();
    }

    fn prev_start(&self) -> usize {
        self.pos
            .checked_sub(1)
            .and_then(|i| self.tokens().get(i))
            .map(|t| t.start)
            .unwrap_or(0)
    }

    fn prev_end(&self) -> usize {
        self.pos
            .checked_sub(1)
            .and_then(|i| self.tokens().get(i))
            .map(|t| t.end)
            .unwrap_or(0)
    }

    fn declaration(&mut self, ty_str: &str, name_idx: usize) {
        let ty = self.resolve_ty(
            ty_str,
            self.tokens()[name_idx.saturating_sub(1)].start,
            self.tokens()[name_idx].start,
        );
        self.pos = name_idx;
        loop {
            let name = match self.bump() {
                Some(t) if t.kind == TokenKind::Ident => t,
                _ => break,
            };
            if let Some(scope) = self.scopes.last() {
                if scope.contains_key(&name.text) {
                    self.error(
                        name.start,
                        name.end,
                        CODE_DUPLICATE,
                        format!("Duplicate local variable `{}`.", name.text),
                    );
                }
            }
            if let Some(scope) = self.scopes.last_mut() {
                scope.insert(name.text.clone(), Var { ty: ty.clone() });
            }
            if self.at("=") {
                self.bump();
                let init = self.expression(0);
                if !self.assignable(&init.ty, &ty) {
                    self.error(
                        name.start,
                        name.end,
                        CODE_TYPE,
                        format!(
                            "Cannot assign `{}` to `{}`.",
                            self.display(&init.ty),
                            self.display(&ty)
                        ),
                    );
                }
            }
            if self.at(",") {
                self.bump();
                continue;
            }
            break;
        }
        self.skip_to_statement_end();
    }

    fn if_statement(&mut self) {
        self.bump();
        self.condition();
        self.statement();
        if self.at("else") {
            self.bump();
            self.statement();
        }
    }

    fn while_statement(&mut self) {
        self.bump();
        self.condition();
        self.loop_depth += 1;
        self.statement();
        self.loop_depth -= 1;
    }

    fn do_statement(&mut self) {
        self.bump();
        self.loop_depth += 1;
        self.statement();
        self.loop_depth -= 1;
        if self.at("while") {
            self.bump();
            self.condition();
            if self.at(";") {
                self.bump();
            }
        }
    }

    fn for_statement(&mut self) {
        self.bump();
        if !self.at("(") {
            self.skip_statement();
            return;
        }
        self.bump();
        self.scopes.push(HashMap::new());

        // Enhanced for: `for (Type x : values)`
        if let Some((ty, next)) = parse_type_at(self.tokens(), self.pos) {
            let is_enhanced = self
                .tokens()
                .get(next)
                .map(|t| t.kind == TokenKind::Ident)
                .unwrap_or(false)
                && self.tokens().get(next + 1).map(|t| t.text.as_str()) == Some(":");
            if is_enhanced {
                let ty = self.resolve_ty(&ty, self.tokens()[next].start, self.tokens()[next].end);
                self.pos = next;
                let name = self.bump().unwrap();
                if let Some(scope) = self.scopes.last_mut() {
                    scope.insert(name.text.clone(), Var { ty: ty.clone() });
                }
                if self.at(":") {
                    self.bump();
                }
                let iterable = self.expression(0);
                let element = if iterable.ty.array_dims > 0 {
                    TypeRef {
                        raw: split_array(&iterable.ty.raw).0,
                        cls: iterable.ty.cls.clone(),
                        array_dims: iterable.ty.array_dims - 1,
                    }
                } else {
                    if iterable.ty.raw != "?" {
                        self.error(
                            self.prev_start(),
                            self.prev_end(),
                            CODE_TYPE,
                            "Enhanced for requires an array.".into(),
                        );
                    }
                    self.unknown()
                };
                if !self.assignable(&element, &ty) {
                    self.error(
                        name.start,
                        name.end,
                        CODE_TYPE,
                        format!(
                            "Cannot iterate `{}` into `{}`.",
                            self.display(&element),
                            self.display(&ty)
                        ),
                    );
                }
                self.skip_until(")");
                if self.at(")") {
                    self.bump();
                }
                self.loop_depth += 1;
                self.statement();
                self.loop_depth -= 1;
                self.scopes.pop();
                return;
            }
        }

        if !self.at(";") {
            if let Some((ty, next)) = parse_type_at(self.tokens(), self.pos) {
                if self
                    .tokens()
                    .get(next)
                    .map(|t| t.kind == TokenKind::Ident)
                    .unwrap_or(false)
                {
                    self.declaration_in_for(&ty, next);
                } else {
                    let _ = self.expression(0);
                    self.skip_until(";");
                }
            } else {
                let _ = self.expression(0);
                self.skip_until(";");
            }
        }
        if self.at(";") {
            self.bump();
        }

        if !self.at(";") {
            let cond = self.expression(0);
            if !self.bool_type(&cond.ty) {
                self.error(
                    self.prev_start(),
                    self.prev_end(),
                    CODE_CONDITION,
                    "Loop condition must be `bool`.".into(),
                );
            }
        }
        if self.at(";") {
            self.bump();
        }

        if !self.at(")") {
            let _ = self.expression(0);
        }
        if self.at(")") {
            self.bump();
        }

        self.loop_depth += 1;
        self.statement();
        self.loop_depth -= 1;
        self.scopes.pop();
    }

    fn declaration_in_for(&mut self, ty: &str, name_idx: usize) {
        let ty = self.resolve_ty(
            ty,
            self.tokens()[name_idx.saturating_sub(1)].start,
            self.tokens()[name_idx].start,
        );
        self.pos = name_idx;
        loop {
            let name = match self.bump() {
                Some(t) if t.kind == TokenKind::Ident => t,
                _ => break,
            };
            if let Some(scope) = self.scopes.last_mut() {
                scope.insert(name.text.clone(), Var { ty: ty.clone() });
            }
            if self.at("=") {
                self.bump();
                let init = self.expression(0);
                if !self.assignable(&init.ty, &ty) {
                    self.error(
                        name.start,
                        name.end,
                        CODE_TYPE,
                        format!(
                            "Cannot assign `{}` to `{}`.",
                            self.display(&init.ty),
                            self.display(&ty)
                        ),
                    );
                }
            }
            if self.at(",") {
                self.bump();
                continue;
            }
            break;
        }
        self.skip_until(";");
    }

    fn switch_statement(&mut self) {
        self.bump();
        if self.at("(") {
            self.bump();
            let _ = self.expression(0);
            self.skip_until(")");
            if self.at(")") {
                self.bump();
            }
        }
        if !self.at("{") {
            self.statement();
            return;
        }
        self.bump();
        self.loop_depth += 1;
        self.scopes.push(HashMap::new());
        while self.pos < self.end && !self.at("}") {
            if self.at("case") || self.at("default") {
                self.bump();
                if !self.at(":") {
                    let _ = self.expression(0);
                }
                self.skip_until(":");
                if self.at(":") {
                    self.bump();
                }
                continue;
            }
            if self.at("break") || self.at("continue") {
                self.bump();
                self.skip_to_statement_end();
                continue;
            }
            self.statement();
        }
        self.scopes.pop();
        self.loop_depth -= 1;
        if self.at("}") {
            self.bump();
        }
    }

    fn return_statement(&mut self) {
        let token = self.bump().unwrap();
        if self.at(";") {
            self.bump();
            if !self.ret_is_void() {
                self.error(
                    token.start,
                    token.end,
                    CODE_RETURN,
                    "Missing return value.".into(),
                );
            }
            return;
        }
        let value = self.expression(0);
        if self.ret_is_void() {
            self.error(
                token.start,
                token.end,
                CODE_RETURN,
                "Cannot return a value from a void method.".into(),
            );
        } else if !self.assignable(&value.ty, &self.ret) {
            self.error(
                token.start,
                token.end,
                CODE_RETURN,
                format!(
                    "Cannot return `{}` from a method returning `{}`.",
                    self.display(&value.ty),
                    self.display(&self.ret)
                ),
            );
        }
        self.skip_to_statement_end();
    }

    fn condition(&mut self) {
        if !self.at("(") {
            return;
        }
        self.bump();
        let value = self.expression(0);
        if !self.bool_type(&value.ty) {
            self.error(
                self.prev_start(),
                self.prev_end(),
                CODE_CONDITION,
                "Condition must be `bool`.".into(),
            );
        }
        self.skip_until(")");
        if self.at(")") {
            self.bump();
        }
    }

    /* ----------------------------------------------------- expressions */

    fn expression(&mut self, min_prec: u8) -> Expr {
        let value = self.unary();
        let mut left = self.postfix(value);
        while let Some(op) = self.peek().map(|t| t.text.clone()) {
            if op == "?" {
                if min_prec > 0 {
                    break;
                }
                self.bump();
                let then = self.expression(0);
                if self.at(":") {
                    self.bump();
                }
                let other = self.expression(0);
                if !self.bool_type(&left.ty) {
                    self.error(
                        self.prev_start(),
                        self.prev_end(),
                        CODE_CONDITION,
                        "Ternary condition must be `bool`.".into(),
                    );
                }
                left = Expr {
                    ty: self.common_type(&then.ty, &other.ty),
                    is_type: false,
                };
                continue;
            }
            let prec = match Self::precedence(&op) {
                Some(p) if p >= min_prec => p,
                _ => break,
            };
            self.bump();
            let right = self.expression(prec + 1);
            let ty = self.binary(&op, &left.ty, &right.ty);
            left = Expr { ty, is_type: false };
        }
        left
    }

    fn precedence(op: &str) -> Option<u8> {
        Some(match op {
            "||" => 1,
            "&&" => 2,
            "|" => 3,
            "^" => 4,
            "&" => 5,
            "==" | "!=" => 6,
            "<" | ">" | "<=" | ">=" => 7,
            "<<" | ">>" | ">>>" => 8,
            "+" | "-" => 9,
            "*" | "/" | "%" => 10,
            _ => return None,
        })
    }

    fn unary(&mut self) -> Expr {
        let token = match self.peek() {
            Some(t) => t.clone(),
            None => {
                return Expr {
                    ty: self.unknown(),
                    is_type: false,
                }
            }
        };
        match token.text.as_str() {
            "!" => {
                self.bump();
                let value = self.unary();
                if !self.bool_type(&value.ty) {
                    self.error(
                        token.start,
                        token.end,
                        CODE_TYPE,
                        "`!` requires a `bool` operand.".into(),
                    );
                }
                self.prim("bool")
            }
            "-" | "+" => {
                self.bump();
                let value = self.unary();
                if !self.numeric(&value.ty) {
                    self.error(
                        token.start,
                        token.end,
                        CODE_TYPE,
                        "Unary operator requires a numeric operand.".into(),
                    );
                }
                value
            }
            "~" => {
                self.bump();
                let value = self.unary();
                if !self.integral(&value.ty) {
                    self.error(
                        token.start,
                        token.end,
                        CODE_TYPE,
                        "`~` requires an integer operand.".into(),
                    );
                }
                self.prim("int")
            }
            "++" | "--" => {
                self.bump();
                let value = self.unary();
                if !self.numeric(&value.ty) {
                    self.error(
                        token.start,
                        token.end,
                        CODE_TYPE,
                        "`++`/`--` requires a numeric operand.".into(),
                    );
                }
                value
            }
            "(" => {
                // Cast or grouping.
                if let Some(close) = matching_close(self.tokens(), self.pos, "(", ")") {
                    if close == self.pos + 2 {
                        let inner = self.tokens()[self.pos + 1].clone();
                        if self
                            .index
                            .resolve_class(&inner.text, &self.ctx().pkg, &self.ctx().imports)
                            .is_some()
                            || is_primitive(&inner.text)
                        {
                            let cast = self.resolve_ty(&inner.text, inner.start, inner.end);
                            self.pos = close + 1;
                            let _ = self.unary();
                            return Expr {
                                ty: cast,
                                is_type: false,
                            };
                        }
                    }
                }
                self.bump();
                let value = self.expression(0);
                self.skip_until(")");
                if self.at(")") {
                    self.bump();
                }
                value
            }
            "new" => self.new_expression(),
            "true" | "false" => {
                self.bump();
                self.prim("bool")
            }
            "null" => {
                self.bump();
                Expr {
                    ty: TypeRef {
                        raw: "null".into(),
                        cls: None,
                        array_dims: 0,
                    },
                    is_type: false,
                }
            }
            "this" => {
                self.bump();
                if self.static_ctx {
                    self.error(
                        token.start,
                        token.end,
                        CODE_ACCESS,
                        "`this` cannot be used in a static method.".into(),
                    );
                }
                if self.at("(") {
                    let current = self.current.clone();
                    self.constructor_call(&current, false);
                }
                Expr {
                    ty: TypeRef {
                        raw: self.current.fqn.clone(),
                        cls: Some(self.current.clone()),
                        array_dims: 0,
                    },
                    is_type: false,
                }
            }
            "super" => {
                self.bump();
                if self.static_ctx {
                    self.error(
                        token.start,
                        token.end,
                        CODE_ACCESS,
                        "`super` cannot be used in a static method.".into(),
                    );
                }
                let parent = self
                    .current
                    .extends
                    .as_ref()
                    .and_then(|p| self.index.by_fqn(p).cloned())
                    .unwrap_or_else(|| self.current.clone());
                if self.at("(") {
                    self.constructor_call(&parent, false);
                }
                Expr {
                    ty: TypeRef {
                        raw: parent.fqn.clone(),
                        cls: Some(parent),
                        array_dims: 0,
                    },
                    is_type: false,
                }
            }
            _ if token.kind == TokenKind::Number => {
                self.bump();
                self.prim(number_type(&token.text))
            }
            _ if token.kind == TokenKind::Str => {
                self.bump();
                Expr {
                    ty: self.index.resolve_type("nlvm.lang.String", &self.ctx()),
                    is_type: false,
                }
            }
            _ if token.kind == TokenKind::Char => {
                self.bump();
                self.prim("char")
            }
            _ if token.kind == TokenKind::Ident => self.identifier(),
            _ => {
                self.bump();
                Expr {
                    ty: self.unknown(),
                    is_type: false,
                }
            }
        }
    }

    fn identifier(&mut self) -> Expr {
        let token = self.bump().unwrap();
        if self.at("(") {
            return self.method_call(None, &token);
        }

        for scope in self.scopes.iter().rev() {
            if let Some(var) = scope.get(&token.text) {
                return Expr {
                    ty: var.ty.clone(),
                    is_type: false,
                };
            }
        }

        if let Some((declaring, member)) = self.index.find_member(&self.current, &token.text) {
            self.access(&declaring, &member, token.start, token.end);
            if self.static_ctx && !member.is_static() {
                self.error(
                    token.start,
                    token.end,
                    CODE_ACCESS,
                    format!(
                        "Instance member `{}` cannot be used in a static method.",
                        token.text
                    ),
                );
            }
            if member.is_method() {
                self.error(
                    token.start,
                    token.end,
                    CODE_UNDEFINED,
                    format!("Method `{}` must be called with `()`.", token.text),
                );
            }
            return Expr {
                ty: self.member_ty(&declaring, &member),
                is_type: false,
            };
        }

        if let Some(cls) =
            self.index
                .resolve_class(&token.text, &self.ctx().pkg, &self.ctx().imports)
        {
            return Expr {
                ty: TypeRef {
                    raw: cls.fqn.clone(),
                    cls: Some(cls),
                    array_dims: 0,
                },
                is_type: true,
            };
        }

        self.error(
            token.start,
            token.end,
            CODE_UNDEFINED,
            format!("Undefined variable or type `{}`.", token.text),
        );
        Expr {
            ty: self.unknown(),
            is_type: false,
        }
    }

    fn method_call(&mut self, base: Option<&TypeRef>, name: &Token) -> Expr {
        let args = self.arguments();
        let cls = match base {
            Some(ty) => ty.cls.clone(),
            None => Some(self.current.clone()),
        };
        let cls = match cls {
            Some(c) => c,
            None => {
                return Expr {
                    ty: self.unknown(),
                    is_type: false,
                }
            }
        };
        let candidates: Vec<(ClassInfo, MemberInfo)> = self
            .index
            .all_members(&cls)
            .into_iter()
            .filter(|(_, m)| m.is_method() && m.name == name.text)
            .collect();
        if candidates.is_empty() {
            self.error(
                name.start,
                name.end,
                CODE_UNDEFINED,
                format!("Method `{}` not found on `{}`.", name.text, cls.name),
            );
            return Expr {
                ty: self.unknown(),
                is_type: false,
            };
        }
        let chosen = self.choose_overload(&candidates, &args, name);
        let (declaring, member) = chosen.unwrap_or_else(|| candidates[0].clone());
        self.access(&declaring, &member, name.start, name.end);
        if self.static_ctx && !member.is_static() && base.is_none() {
            self.error(
                name.start,
                name.end,
                CODE_ACCESS,
                format!(
                    "Instance method `{}` cannot be called from a static method.",
                    name.text
                ),
            );
        }
        Expr {
            ty: self.member_ty(&declaring, &member),
            is_type: false,
        }
    }

    fn constructor_call(&mut self, cls: &ClassInfo, check_abstract: bool) -> Expr {
        let args = self.arguments();
        if check_abstract
            && (cls.kind == "interface" || cls.modifiers.iter().any(|m| m == "abstract"))
        {
            self.error(
                self.prev_start(),
                self.prev_end(),
                CODE_ABSTRACT,
                format!("Cannot instantiate abstract type `{}`.", cls.name),
            );
        }
        let candidates: Vec<(ClassInfo, MemberInfo)> = cls
            .constructors
            .iter()
            .map(|c| (cls.clone(), c.clone()))
            .collect();
        if candidates.is_empty() {
            if !args.is_empty() {
                self.error(
                    self.prev_start(),
                    self.prev_end(),
                    CODE_CALL,
                    format!(
                        "`{}` has no constructor taking {} argument(s).",
                        cls.name,
                        args.len()
                    ),
                );
            }
        } else {
            let _ = self.choose_overload(
                &candidates,
                &args,
                &Token {
                    kind: TokenKind::Ident,
                    text: cls.name.clone(),
                    start: self.prev_start(),
                    end: self.prev_end(),
                },
            );
        }
        Expr {
            ty: TypeRef {
                raw: cls.fqn.clone(),
                cls: Some(cls.clone()),
                array_dims: 0,
            },
            is_type: false,
        }
    }

    fn array_initializer(&mut self, array: &TypeRef) {
        if !self.at("{") {
            return;
        }
        self.bump();
        let element = TypeRef {
            raw: split_array(&array.raw).0,
            cls: array.cls.clone(),
            array_dims: array.array_dims.saturating_sub(1),
        };
        while !self.at("}") {
            let value = self.expression(0);
            if !self.assignable(&value.ty, &element) {
                self.error(
                    self.prev_start(),
                    self.prev_end(),
                    CODE_TYPE,
                    format!(
                        "Array initializer expects `{}`, got `{}`.",
                        self.display(&element),
                        self.display(&value.ty)
                    ),
                );
            }
            if self.at(",") {
                self.bump();
                continue;
            }
            break;
        }
        self.skip_until("}");
        if self.at("}") {
            self.bump();
        }
    }

    fn new_expression(&mut self) -> Expr {
        self.bump();
        let (ty, next) = match parse_type_at(self.tokens(), self.pos) {
            Some(v) => v,
            None => {
                return Expr {
                    ty: self.unknown(),
                    is_type: false,
                }
            }
        };
        self.pos = next;
        let mut resolved = self.resolve_ty(&ty, self.prev_start(), self.prev_end());

        if self.at("{") && resolved.array_dims > 0 {
            self.array_initializer(&resolved);
            return Expr {
                ty: resolved,
                is_type: false,
            };
        }

        if self.at("[") {
            let mut dims = 0;
            while self.at("[") {
                self.bump();
                if self.at("]") {
                    self.bump();
                } else {
                    let size = self.expression(0);
                    if !self.numeric(&size.ty) {
                        self.error(
                            self.prev_start(),
                            self.prev_end(),
                            CODE_TYPE,
                            "Array size must be numeric.".into(),
                        );
                    }
                    self.skip_until("]");
                    if self.at("]") {
                        self.bump();
                    }
                }
                dims += 1;
            }
            resolved.array_dims += dims;
            self.array_initializer(&resolved);
            return Expr {
                ty: resolved,
                is_type: false,
            };
        }

        if self.at("(") {
            let cls = resolved.cls.clone().unwrap_or_else(|| self.current.clone());
            let _ = self.constructor_call(&cls, true);
        } else {
            self.error(
                self.prev_start(),
                self.prev_end(),
                CODE_CALL,
                "Expected constructor arguments or array dimensions after `new`.".into(),
            );
        }
        Expr {
            ty: resolved,
            is_type: false,
        }
    }

    fn arguments(&mut self) -> Vec<TypeRef> {
        let mut args = Vec::new();
        if !self.at("(") {
            return args;
        }
        self.bump();
        if self.at(")") {
            self.bump();
            return args;
        }
        loop {
            args.push(self.expression(0).ty);
            if self.at(",") {
                self.bump();
                continue;
            }
            break;
        }
        self.skip_until(")");
        if self.at(")") {
            self.bump();
        }
        args
    }

    fn postfix(&mut self, mut expr: Expr) -> Expr {
        loop {
            if self.at(".") {
                self.bump();
                let name = match self.bump() {
                    Some(t) if t.kind == TokenKind::Ident => t,
                    _ => break,
                };
                if self.at("(") {
                    if let Some(cls) = &expr.ty.cls {
                        let base = expr.ty.clone();
                        let _ = cls;
                        expr = self.method_call(Some(&base), &name);
                    } else {
                        self.arguments();
                        expr = Expr {
                            ty: self.unknown(),
                            is_type: false,
                        };
                    }
                    continue;
                }
                if expr.ty.array_dims > 0 && name.text == "length" {
                    expr = self.prim("int");
                    continue;
                }
                let cls = match &expr.ty.cls {
                    Some(c) => c.clone(),
                    None => {
                        self.error(
                            name.start,
                            name.end,
                            CODE_TYPE,
                            "Member access on a non-class value.".into(),
                        );
                        expr = Expr {
                            ty: self.unknown(),
                            is_type: false,
                        };
                        continue;
                    }
                };
                if let Some((declaring, member)) = self.index.find_member(&cls, &name.text) {
                    self.access(&declaring, &member, name.start, name.end);
                    if expr.is_type && !member.is_static() {
                        self.error(
                            name.start,
                            name.end,
                            CODE_ACCESS,
                            format!(
                                "Instance member `{}` cannot be accessed through the class name.",
                                name.text
                            ),
                        );
                    }
                    if member.is_method() {
                        self.error(
                            name.start,
                            name.end,
                            CODE_UNDEFINED,
                            format!("Method `{}` must be called with `()`.", name.text),
                        );
                        expr = Expr {
                            ty: self.unknown(),
                            is_type: false,
                        };
                    } else {
                        expr = Expr {
                            ty: self.member_ty(&declaring, &member),
                            is_type: false,
                        };
                    }
                } else {
                    self.error(
                        name.start,
                        name.end,
                        CODE_UNDEFINED,
                        format!("`{}` has no member `{}`.", cls.name, name.text),
                    );
                    expr = Expr {
                        ty: self.unknown(),
                        is_type: false,
                    };
                }
                continue;
            }

            if self.at("[") {
                self.bump();
                let index = self.expression(0);
                if !self.integral(&index.ty) {
                    self.error(
                        self.prev_start(),
                        self.prev_end(),
                        CODE_TYPE,
                        "Array index must be an integer.".into(),
                    );
                }
                self.skip_until("]");
                if self.at("]") {
                    self.bump();
                }
                if expr.ty.array_dims == 0 {
                    self.error(
                        self.prev_start(),
                        self.prev_end(),
                        CODE_TYPE,
                        format!("`{}` is not an array.", self.display(&expr.ty)),
                    );
                    expr = Expr {
                        ty: self.unknown(),
                        is_type: false,
                    };
                } else {
                    expr = Expr {
                        ty: TypeRef {
                            raw: split_array(&expr.ty.raw).0,
                            cls: expr.ty.cls.clone(),
                            array_dims: expr.ty.array_dims - 1,
                        },
                        is_type: false,
                    };
                }
                continue;
            }

            if self.at("++") || self.at("--") {
                self.bump();
                if !self.numeric(&expr.ty) {
                    self.error(
                        self.prev_start(),
                        self.prev_end(),
                        CODE_TYPE,
                        "`++`/`--` requires a numeric operand.".into(),
                    );
                }
                continue;
            }
            break;
        }
        expr
    }

    /* --------------------------------------------------------- helpers */

    fn resolve_ty(&mut self, ty: &str, start: usize, end: usize) -> TypeRef {
        let (base, _) = split_array(ty);
        if base == "boolean" {
            return self.type_raw("bool");
        }
        if base == "void" || is_primitive(&base) {
            return self.index.resolve_type(ty, &self.ctx());
        }
        let resolved = self.index.resolve_type(ty, &self.ctx());
        if resolved.cls.is_none() {
            self.warning(start, end, CODE_TYPE, format!("Unknown type `{}`.", base));
            if let Some(last) = self.out.last_mut() {
                last.data = Some(serde_json::json!({ "unknownType": base }));
            }
        }
        resolved
    }

    fn prim(&self, name: &str) -> Expr {
        Expr {
            ty: TypeRef {
                raw: name.into(),
                cls: None,
                array_dims: 0,
            },
            is_type: false,
        }
    }

    fn unknown(&self) -> TypeRef {
        TypeRef {
            raw: "?".into(),
            cls: None,
            array_dims: 0,
        }
    }

    fn member_ty(&self, declaring: &ClassInfo, member: &MemberInfo) -> TypeRef {
        self.index.resolve_type(
            member.ty.as_deref().unwrap_or("void"),
            &ClassCtx::of(Some(declaring)),
        )
    }

    fn display(&self, ty: &TypeRef) -> String {
        let base = ty
            .cls
            .as_ref()
            .map(|c| c.name.clone())
            .unwrap_or_else(|| split_array(&ty.raw).0);
        format!("{}{}", base, "[]".repeat(ty.array_dims))
    }

    fn bool_type(&self, ty: &TypeRef) -> bool {
        ty.cls.is_none() && ty.array_dims == 0 && (ty.raw == "bool" || ty.raw == "?")
    }

    fn numeric(&self, ty: &TypeRef) -> bool {
        ty.cls.is_none()
            && ty.array_dims == 0
            && matches!(
                ty.raw.as_str(),
                "byte" | "short" | "int" | "long" | "char" | "float" | "double" | "?"
            )
    }

    fn integral(&self, ty: &TypeRef) -> bool {
        ty.cls.is_none()
            && ty.array_dims == 0
            && matches!(
                ty.raw.as_str(),
                "byte" | "short" | "int" | "long" | "char" | "?"
            )
    }

    fn is_string(&self, ty: &TypeRef) -> bool {
        ty.cls.as_ref().map(|c| c.name == "String").unwrap_or(false)
    }

    fn assignable(&self, from: &TypeRef, to: &TypeRef) -> bool {
        if from.raw == "?" || to.raw == "?" {
            return true;
        }
        if from.raw == "null" {
            return to.cls.is_some() || to.array_dims > 0;
        }
        if to.raw == "void" {
            return from.raw == "void";
        }
        if from.array_dims != to.array_dims {
            return false;
        }
        if from.array_dims > 0 {
            return self.base_assignable(from, to);
        }
        if let (Some(f), Some(t)) = (&from.cls, &to.cls) {
            return f.fqn == t.fqn || self.index.is_subtype_of(f, &t.fqn);
        }
        if from.cls.is_some() || to.cls.is_some() {
            return false;
        }
        let from_base = split_array(&from.raw).0;
        let to_base = split_array(&to.raw).0;
        if from_base == to_base {
            return true;
        }
        match (rank(&from_base), rank(&to_base)) {
            (Some(f), Some(t)) => f <= t,
            _ => false,
        }
    }

    fn base_assignable(&self, from: &TypeRef, to: &TypeRef) -> bool {
        match (&from.cls, &to.cls) {
            (Some(f), Some(t)) => f.fqn == t.fqn || self.index.is_subtype_of(f, &t.fqn),
            (None, None) => {
                let fb = split_array(&from.raw).0;
                let tb = split_array(&to.raw).0;
                fb == tb || matches!((rank(&fb), rank(&tb)), (Some(f), Some(t)) if f <= t)
            }
            _ => false,
        }
    }

    fn common_type(&mut self, a: &TypeRef, b: &TypeRef) -> TypeRef {
        if self.assignable(a, b) {
            return b.clone();
        }
        if self.assignable(b, a) {
            return a.clone();
        }
        if self.numeric(a) && self.numeric(b) {
            let ra = rank(&a.raw).unwrap_or(0);
            let rb = rank(&b.raw).unwrap_or(0);
            return if ra >= rb { a.clone() } else { b.clone() };
        }
        self.error(
            self.prev_start(),
            self.prev_end(),
            CODE_TYPE,
            format!(
                "Incompatible types `{}` and `{}`.",
                self.display(a),
                self.display(b)
            ),
        );
        self.unknown()
    }

    fn binary(&mut self, op: &str, l: &TypeRef, r: &TypeRef) -> TypeRef {
        match op {
            "&&" | "||" => {
                if !self.bool_type(l) || !self.bool_type(r) {
                    self.error(
                        self.prev_start(),
                        self.prev_end(),
                        CODE_TYPE,
                        format!("`{}` requires `bool` operands.", op),
                    );
                }
                self.type_raw("bool")
            }
            "==" | "!=" => {
                let compatible = self.assignable(l, r)
                    || self.assignable(r, l)
                    || (self.numeric(l) && self.numeric(r))
                    || (self.bool_type(l) && self.bool_type(r))
                    || l.raw == "null"
                    || r.raw == "null";
                if !compatible {
                    self.error(
                        self.prev_start(),
                        self.prev_end(),
                        CODE_TYPE,
                        format!(
                            "Cannot compare `{}` with `{}`.",
                            self.display(l),
                            self.display(r)
                        ),
                    );
                }
                self.type_raw("bool")
            }
            "<" | ">" | "<=" | ">=" => {
                if !self.numeric(l) || !self.numeric(r) {
                    self.error(
                        self.prev_start(),
                        self.prev_end(),
                        CODE_TYPE,
                        "Comparison requires numeric operands.".into(),
                    );
                }
                self.type_raw("bool")
            }
            "+" => {
                if self.is_string(l) || self.is_string(r) {
                    self.index.resolve_type("nlvm.lang.String", &self.ctx())
                } else if self.numeric(l) && self.numeric(r) {
                    self.wider(l, r)
                } else {
                    self.error(
                        self.prev_start(),
                        self.prev_end(),
                        CODE_TYPE,
                        format!(
                            "Operator `+` cannot be applied to `{}` and `{}`.",
                            self.display(l),
                            self.display(r)
                        ),
                    );
                    self.unknown()
                }
            }
            "-" | "*" | "/" | "%" => {
                if !self.numeric(l) || !self.numeric(r) {
                    self.error(
                        self.prev_start(),
                        self.prev_end(),
                        CODE_TYPE,
                        format!("Operator `{}` requires numeric operands.", op),
                    );
                    return self.unknown();
                }
                self.wider(l, r)
            }
            "&" | "|" | "^" => {
                if self.bool_type(l) && self.bool_type(r) {
                    self.type_raw("bool")
                } else if self.integral(l) && self.integral(r) {
                    self.wider(l, r)
                } else {
                    self.error(
                        self.prev_start(),
                        self.prev_end(),
                        CODE_TYPE,
                        format!("Operator `{}` requires integer or `bool` operands.", op),
                    );
                    self.unknown()
                }
            }
            "<<" | ">>" | ">>>" => {
                if !self.integral(l) || !self.integral(r) {
                    self.error(
                        self.prev_start(),
                        self.prev_end(),
                        CODE_TYPE,
                        "Shift requires integer operands.".into(),
                    );
                }
                l.clone()
            }
            _ => self.unknown(),
        }
    }

    fn wider(&self, l: &TypeRef, r: &TypeRef) -> TypeRef {
        let rl = rank(&l.raw).unwrap_or(0);
        let rr = rank(&r.raw).unwrap_or(0);
        if rl >= rr {
            l.clone()
        } else {
            r.clone()
        }
    }

    fn type_raw(&self, name: &str) -> TypeRef {
        TypeRef {
            raw: name.into(),
            cls: None,
            array_dims: 0,
        }
    }

    fn access(&mut self, declaring: &ClassInfo, member: &MemberInfo, start: usize, end: usize) {
        if !self
            .index
            .is_accessible(declaring, member, Some(&self.current))
        {
            let level = if member.modifiers.iter().any(|m| m == "private") {
                "private"
            } else if member.modifiers.iter().any(|m| m == "protected") {
                "protected"
            } else {
                "package-private"
            };
            self.error(
                start,
                end,
                CODE_ACCESS,
                format!(
                    "`{}` is {} in `{}` and is not accessible here.",
                    member.name, level, declaring.name
                ),
            );
        }
    }

    fn overload_score(&self, arg: &TypeRef, param: &TypeRef) -> Option<u32> {
        if !self.assignable(arg, param) {
            return None;
        }
        if arg.raw == "?" || param.raw == "?" {
            return Some(0);
        }
        if arg.array_dims > 0 {
            return Some(if self.base_assignable(arg, param) {
                0
            } else {
                1
            });
        }
        if arg.raw == "null" {
            return Some(1);
        }
        match (&arg.cls, &param.cls) {
            (Some(a), Some(p)) => Some(if a.fqn == p.fqn { 0 } else { 1 }),
            (None, None) => {
                let ab = split_array(&arg.raw).0;
                let pb = split_array(&param.raw).0;
                if ab == pb {
                    Some(0)
                } else {
                    match (rank(&ab), rank(&pb)) {
                        (Some(a), Some(p)) if a <= p => Some((p - a) as u32),
                        _ => Some(1),
                    }
                }
            }
            _ => Some(1),
        }
    }

    fn choose_overload(
        &mut self,
        candidates: &[(ClassInfo, MemberInfo)],
        args: &[TypeRef],
        name: &Token,
    ) -> Option<(ClassInfo, MemberInfo)> {
        let mut best: Option<(u32, ClassInfo, MemberInfo)> = None;
        for (declaring, member) in candidates {
            if member.params.len() != args.len() {
                continue;
            }
            let mut score = 0u32;
            let mut ok = true;
            for (p, a) in member.params.iter().zip(args) {
                let pt = self
                    .index
                    .resolve_type(&p.ty, &ClassCtx::of(Some(declaring)));
                match self.overload_score(a, &pt) {
                    Some(s) => score += s,
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok && best.as_ref().map(|(s, _, _)| score < *s).unwrap_or(true) {
                best = Some((score, declaring.clone(), member.clone()));
            }
        }
        if let Some((_, declaring, member)) = best {
            return Some((declaring, member));
        }
        let expected = candidates
            .iter()
            .map(|(_, m)| {
                format!(
                    "{}({})",
                    m.name,
                    m.params
                        .iter()
                        .map(|p| p.ty.clone())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        self.error(
            name.start,
            name.end,
            CODE_CALL,
            format!(
                "No overload of `{}` matches {} argument(s). Expected: {}",
                name.text,
                args.len(),
                expected
            ),
        );
        None
    }

    fn signature_key(&self, name: &str, params: &[crate::parser::ParsedParam]) -> String {
        let types = params
            .iter()
            .map(|p| split_array(&p.ty).0)
            .collect::<Vec<_>>()
            .join(",");
        format!("{}({})", name, types)
    }

    fn skip_until(&mut self, text: &str) {
        while self.pos < self.end && !self.at(text) {
            self.pos += 1;
        }
    }

    fn skip_to_statement_end(&mut self) {
        let mut depth = 0i32;
        while self.pos < self.end {
            match self.tokens()[self.pos].text.as_str() {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => {
                    if depth == 0 {
                        return;
                    }
                    depth -= 1;
                }
                ";" if depth == 0 => {
                    self.pos += 1;
                    return;
                }
                _ => {}
            }
            self.pos += 1;
        }
    }

    fn skip_statement(&mut self) {
        if self.at("{") {
            if let Some(close) = matching_close(self.tokens(), self.pos, "{", "}") {
                self.pos = close + 1;
                return;
            }
        }
        self.skip_to_statement_end();
    }

    fn resolved_key(&self, cls: &ClassInfo, m: &MemberInfo) -> String {
        let ctx = ClassCtx::of(Some(cls));
        let types = m
            .params
            .iter()
            .map(|p| {
                let ty = self.index.resolve_type(&p.ty, &ctx);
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

    fn resolved_key_from_parsed(&self, cls: &ClassInfo, m: &ParsedMethod) -> String {
        let ctx = ClassCtx::of(Some(cls));
        let types = m
            .params
            .iter()
            .map(|p| {
                let ty = self.index.resolve_type(&p.ty, &ctx);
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

    fn ancestors(&self) -> Vec<ClassInfo> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut stack = Vec::new();
        if let Some(p) = &self.current.extends {
            stack.push(p.clone());
        }
        stack.extend(self.current.implements.clone());
        while let Some(fqn) = stack.pop() {
            if !seen.insert(fqn.clone()) {
                continue;
            }
            if let Some(c) = self.index.by_fqn(&fqn).cloned() {
                if let Some(p) = &c.extends {
                    stack.push(p.clone());
                }
                stack.extend(c.implements.clone());
                out.push(c);
            }
        }
        out
    }

    fn final_rules(&mut self) {
        let ancestors = self.ancestors();
        for ancestor in &ancestors {
            if ancestor.modifiers.iter().any(|m| m == "final")
                && self.current.extends.as_deref() == Some(ancestor.fqn.as_str())
            {
                self.error(
                    self.doc.parsed.decl_start,
                    self.doc.parsed.decl_start + self.current.name.len(),
                    CODE_OVERRIDE,
                    format!("Cannot extend final class `{}`.", ancestor.name),
                );
            }
        }
        for method in &self.doc.parsed.methods {
            let key = self.resolved_key_from_parsed(&self.current, method);
            for ancestor in &ancestors {
                for m in &ancestor.methods {
                    if self.resolved_key(ancestor, m) == key
                        && m.modifiers.iter().any(|x| x == "final")
                    {
                        self.error(
                            method.start,
                            method.start + method.name.len(),
                            CODE_OVERRIDE,
                            format!(
                                "Method `{}` overrides a final method in `{}`.",
                                method.name, ancestor.name
                            ),
                        );
                    }
                }
            }
        }
    }

    fn interface_rules(&mut self) {
        if self.current.kind == "interface"
            || self.current.modifiers.iter().any(|m| m == "abstract")
        {
            return;
        }
        let ancestors = self.ancestors();
        let mut inherited = Vec::new();
        for ancestor in &ancestors {
            if ancestor.kind != "interface" {
                inherited.extend(ancestor.methods.iter().cloned());
            }
        }
        let own: Vec<MemberInfo> = self
            .doc
            .parsed
            .methods
            .iter()
            .map(|m| MemberInfo {
                kind: "method".into(),
                name: m.name.clone(),
                ty: m.return_type.clone(),
                modifiers: m.modifiers.clone(),
                params: m
                    .params
                    .iter()
                    .map(|p| crate::api::ParamInfo {
                        ty: p.ty.clone(),
                        name: p.name.clone(),
                        description: String::new(),
                    })
                    .collect(),
                ..Default::default()
            })
            .collect();
        for ancestor in &ancestors {
            if ancestor.kind != "interface" {
                continue;
            }
            for m in &ancestor.methods {
                let key = self.resolved_key(ancestor, m);
                let found = own
                    .iter()
                    .any(|x| self.resolved_key(&self.current, x) == key)
                    || inherited
                        .iter()
                        .any(|x| self.resolved_key(&self.current, x) == key);
                if !found {
                    self.error(
                        self.doc.parsed.decl_start,
                        self.doc.parsed.decl_start + self.current.name.len(),
                        CODE_INTERFACE,
                        format!(
                            "`{}` does not implement `{}.{}`.",
                            self.current.name, ancestor.name, m.name
                        ),
                    );
                    if let Some(last) = self.out.last_mut() {
                        last.data = Some(serde_json::json!({
                            "interface": ancestor.fqn,
                            "method": m.name,
                        }));
                    }
                }
            }
        }
    }
}

fn rank(ty: &str) -> Option<u8> {
    Some(match ty {
        "byte" => 0,
        "short" => 1,
        "char" => 2,
        "int" => 3,
        "long" => 4,
        "float" => 5,
        "double" => 6,
        _ => return None,
    })
}

fn number_type(text: &str) -> &'static str {
    let lower = text.to_ascii_lowercase();
    if lower.ends_with('f') {
        "float"
    } else if lower.ends_with('d') {
        "double"
    } else if lower.ends_with('l') {
        "long"
    } else if lower.contains('.') || lower.contains('e') {
        "double"
    } else {
        "int"
    }
}

/* ------------------------------------------------------- return flow */

/// True when every path through the token range executes a `return`.
fn returns_on_all_paths(tokens: &[Token], start: usize, end: usize) -> bool {
    flow_block(tokens, start, end).0
}

fn flow_block(tokens: &[Token], mut i: usize, end: usize) -> (bool, usize) {
    while i < end {
        if tokens[i].text == "}" {
            return (false, i);
        }
        let (returns, next) = flow_statement(tokens, i, end);
        if returns {
            return (true, next);
        }
        i = next.max(i + 1);
    }
    (false, i)
}

fn flow_statement(tokens: &[Token], i: usize, end: usize) -> (bool, usize) {
    let text = tokens.get(i).map(|t| t.text.as_str()).unwrap_or("");
    match text {
        "{" => {
            if let Some(close) = matching_close(tokens, i, "{", "}") {
                let (returns, _) = flow_block(tokens, i + 1, close);
                (returns, close + 1)
            } else {
                (false, end)
            }
        }
        "if" => {
            let open = match tokens[i..].iter().position(|t| t.text == "(") {
                Some(p) => i + p,
                None => return (false, i + 1),
            };
            let close = match matching_close(tokens, open, "(", ")") {
                Some(c) => c,
                None => return (false, i + 1),
            };
            let (then_returns, mut after) = flow_statement(tokens, close + 1, end);
            let mut else_returns = false;
            if tokens.get(after).map(|t| t.text.as_str()) == Some("else") {
                let (r, next) = flow_statement(tokens, after + 1, end);
                else_returns = r;
                after = next;
            }
            (then_returns && else_returns, after)
        }
        "while" => {
            let body = skip_header(tokens, i, end);
            let (body_returns, after) = flow_statement(tokens, body, end);
            let always = tokens.get(i + 1).map(|t| t.text == "(").unwrap_or(false)
                && tokens.get(i + 2).map(|t| t.text == "true").unwrap_or(false);
            (always && body_returns, after)
        }
        "for" => {
            let body = skip_header(tokens, i, end);
            let (body_returns, after) = flow_statement(tokens, body, end);
            // `for (;;)` has no condition.
            let always = tokens[i..body].iter().filter(|t| t.text == ";").count() == 2
                && !tokens[i..body].iter().any(|t| t.text == "?");
            (always && body_returns, after)
        }
        "do" => {
            let (body_returns, after) = flow_statement(tokens, i + 1, end);
            let mut next = after;
            if tokens.get(next).map(|t| t.text.as_str()) == Some("while") {
                if let Some(open) = tokens[next..].iter().position(|t| t.text == "(") {
                    let open = next + open;
                    if let Some(close) = matching_close(tokens, open, "(", ")") {
                        next = close + 1;
                    }
                }
            }
            if tokens.get(next).map(|t| t.text.as_str()) == Some(";") {
                next += 1;
            }
            (body_returns, next)
        }
        "switch" => {
            let open = match tokens[i..].iter().position(|t| t.text == "{") {
                Some(p) => i + p,
                None => return (false, i + 1),
            };
            let close = match matching_close(tokens, open, "{", "}") {
                Some(c) => c,
                None => return (false, i + 1),
            };
            // Conservative: a switch with a default and at least one return is
            // treated as returning. Under-reporting is safer than a false
            // "missing return" on valid fall-through code.
            let has_default = tokens[open + 1..close].iter().any(|t| t.text == "default");
            let has_return = tokens[open + 1..close].iter().any(|t| t.text == "return");
            (has_default && has_return, close + 1)
        }
        "return" => {
            let mut j = i + 1;
            while j < end && tokens[j].text != ";" && tokens[j].text != "}" {
                j += 1;
            }
            if tokens.get(j).map(|t| t.text.as_str()) == Some(";") {
                j += 1;
            }
            (true, j)
        }
        "break" | "continue" => {
            let mut j = i + 1;
            while j < end && tokens[j].text != ";" && tokens[j].text != "}" {
                j += 1;
            }
            if tokens.get(j).map(|t| t.text.as_str()) == Some(";") {
                j += 1;
            }
            (false, j)
        }
        "try" => {
            let body = if tokens.get(i + 1).map(|t| t.text.as_str()) == Some("{") {
                matching_close(tokens, i + 1, "{", "}").unwrap_or(end)
            } else {
                i + 1
            };
            (false, body + 1)
        }
        _ => {
            // Declaration or expression statement: skip to `;` at depth 0.
            let mut j = i;
            let mut depth = 0i32;
            while j < end {
                match tokens[j].text.as_str() {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => {
                        if depth == 0 {
                            return (false, j);
                        }
                        depth -= 1;
                    }
                    ";" if depth == 0 => {
                        j += 1;
                        break;
                    }
                    _ => {}
                }
                j += 1;
            }
            (false, j)
        }
    }
}

/// Index of the body token after a `while (...)`/`for (...)` header.
fn skip_header(tokens: &[Token], i: usize, end: usize) -> usize {
    let open = match tokens[i..].iter().position(|t| t.text == "(") {
        Some(p) => i + p,
        None => return i + 1,
    };
    match matching_close(tokens, open, "(", ")") {
        Some(close) => (close + 1).min(end),
        None => end,
    }
}
