//! Name resolution and a small expression type inferencer.

use crate::api::{ApiIndex, ClassCtx, ClassInfo, MemberInfo, TypeRef};
use crate::lexer::{matching_close, matching_open, Token, TokenKind};
use crate::parser::{parse_type_at, LocalDecl};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Local,
    Field,
    Class,
    This,
    Super,
}

#[derive(Debug, Clone)]
pub struct SymbolInfo {
    pub ty: TypeRef,
    pub static_ref: bool,
    pub origin: Origin,
    pub member: Option<(ClassInfo, MemberInfo)>,
    /// Start offset of the local/parameter declaration this resolved to.
    pub local_start: Option<usize>,
}

pub fn visible_locals(locals: &[LocalDecl], offset: usize) -> Vec<&LocalDecl> {
    let mut out: Vec<&LocalDecl> = locals
        .iter()
        .filter(|l| l.start < offset && l.scope_start <= offset && offset <= l.scope_end)
        .collect();
    out.sort_by_key(|l| l.start);
    out
}

pub fn lookup_symbol(
    index: &ApiIndex,
    name: &str,
    ctx: &ClassCtx,
    locals: &[LocalDecl],
    offset: usize,
) -> Option<SymbolInfo> {
    if name == "this" {
        if let Some(current) = &ctx.current {
            return Some(SymbolInfo {
                ty: TypeRef {
                    raw: current.fqn.clone(),
                    cls: Some(current.clone()),
                    array_dims: 0,
                },
                static_ref: false,
                origin: Origin::This,
                member: None,
                local_start: None,
            });
        }
    }
    if name == "super" {
        if let Some(current) = &ctx.current {
            if let Some(parent_name) = &current.extends {
                if let Some(parent) =
                    index.resolve_class(parent_name, &current.package, &current.imports)
                {
                    return Some(SymbolInfo {
                        ty: TypeRef {
                            raw: parent.fqn.clone(),
                            cls: Some(parent),
                            array_dims: 0,
                        },
                        static_ref: false,
                        origin: Origin::Super,
                        member: None,
                        local_start: None,
                    });
                }
            }
        }
    }

    let visible = visible_locals(locals, offset);
    for local in visible.iter().rev() {
        if local.name == name {
            return Some(SymbolInfo {
                ty: index.resolve_type(&local.ty, ctx),
                static_ref: false,
                origin: Origin::Local,
                member: None,
                local_start: Some(local.start),
            });
        }
    }

    if let Some(current) = &ctx.current {
        if let Some((declaring, member)) = index.find_member(current, name) {
            let ty = index.resolve_type(
                member.ty.as_deref().unwrap_or("void"),
                &ClassCtx::of(Some(&declaring)),
            );
            return Some(SymbolInfo {
                ty,
                static_ref: false,
                origin: Origin::Field,
                member: Some((declaring, member)),
                local_start: None,
            });
        }
    }

    if let Some(cls) = index.resolve_class(name, &ctx.pkg, &ctx.imports) {
        return Some(SymbolInfo {
            ty: TypeRef {
                raw: cls.fqn.clone(),
                cls: Some(cls),
                array_dims: 0,
            },
            static_ref: true,
            origin: Origin::Class,
            member: None,
            local_start: None,
        });
    }
    None
}

struct Evaluator<'a> {
    tokens: &'a [Token],
    i: usize,
    end: usize,
    index: &'a ApiIndex,
    ctx: &'a ClassCtx,
    locals: &'a [LocalDecl],
    offset: usize,
}

impl<'a> Evaluator<'a> {
    fn peek(&self, off: usize) -> Option<&'a Token> {
        let idx = self.i + off;
        if idx < self.end {
            self.tokens.get(idx)
        } else {
            None
        }
    }

    fn eval(mut self) -> Option<TypeRef> {
        let value = self.primary()?;
        self.suffixes(value)
    }

    fn primary(&mut self) -> Option<TypeRef> {
        let tok = self.peek(0)?.clone();

        if tok.text == "new" {
            self.i += 1;
            let (ty, next) = parse_type_at(self.tokens, self.i)?;
            self.i = next;
            let mut dims = 0;
            while self.peek(0).map(|t| t.text.as_str()) == Some("[") {
                if let Some(close) = matching_close(self.tokens, self.i, "[", "]") {
                    self.i = close + 1;
                    dims += 1;
                } else {
                    self.i = self.end;
                    break;
                }
            }
            if self.peek(0).map(|t| t.text.as_str()) == Some("(") {
                if let Some(close) = matching_close(self.tokens, self.i, "(", ")") {
                    self.i = close + 1;
                } else {
                    self.i = self.end;
                }
            }
            let mut resolved = self.index.resolve_type(&ty, self.ctx);
            resolved.array_dims += dims;
            return Some(resolved);
        }

        if tok.text == "(" {
            let close = matching_close(self.tokens, self.i, "(", ")")?;
            let inner_len = close.saturating_sub(self.i + 1);
            let after = self.tokens.get(close + 1);
            if inner_len == 1 && after.is_some_and(starts_operand) {
                let inner = &self.tokens[self.i + 1];
                if let Some(sym) =
                    lookup_symbol(self.index, &inner.text, self.ctx, self.locals, self.offset)
                {
                    self.i = close + 1;
                    return Some(sym.ty);
                }
            }
            self.i += 1;
            let value = self.primary()?;
            let value = self.suffixes(value);
            if self.peek(0).map(|t| t.text.as_str()) == Some(")") {
                self.i += 1;
            }
            return value;
        }

        match tok.kind {
            TokenKind::Str => {
                self.i += 1;
                return Some(self.index.resolve_type("nlvm.lang.String", self.ctx));
            }
            TokenKind::Char => {
                self.i += 1;
                return Some(TypeRef {
                    raw: "char".into(),
                    cls: None,
                    array_dims: 0,
                });
            }
            TokenKind::Number => {
                self.i += 1;
                return Some(TypeRef {
                    raw: number_type(&tok.text).into(),
                    cls: None,
                    array_dims: 0,
                });
            }
            _ => {}
        }

        if tok.text == "true" || tok.text == "false" {
            self.i += 1;
            return Some(TypeRef {
                raw: "bool".into(),
                cls: None,
                array_dims: 0,
            });
        }
        if tok.text == "null" {
            self.i += 1;
            return Some(TypeRef {
                raw: "null".into(),
                cls: None,
                array_dims: 0,
            });
        }
        if tok.kind == TokenKind::Ident || tok.text == "this" || tok.text == "super" {
            self.i += 1;
            return lookup_symbol(self.index, &tok.text, self.ctx, self.locals, self.offset)
                .map(|s| s.ty);
        }
        None
    }

    fn suffixes(&mut self, mut value: TypeRef) -> Option<TypeRef> {
        loop {
            let tok = match self.peek(0) {
                Some(t) => t,
                None => return Some(value),
            };
            if tok.text == "(" {
                // Method call / constructor argument list: return type is
                // already known, so just consume it.
                if let Some(close) = matching_close(self.tokens, self.i, "(", ")") {
                    self.i = close + 1;
                } else {
                    self.i = self.end;
                }
                continue;
            }
            if tok.text == "." {
                let name = self.peek(1)?;
                if name.kind != TokenKind::Ident {
                    return Some(value);
                }
                let name = name.text.clone();
                self.i += 2;
                value = self.member_of(&value, &name);
                continue;
            }
            if tok.text == "[" {
                if let Some(close) = matching_close(self.tokens, self.i, "[", "]") {
                    self.i = close + 1;
                } else {
                    self.i = self.end;
                }
                if value.array_dims > 0 {
                    value.array_dims -= 1;
                } else {
                    value = TypeRef {
                        raw: "?".into(),
                        cls: None,
                        array_dims: 0,
                    };
                }
                continue;
            }
            return Some(value);
        }
    }

    fn member_of(&self, base: &TypeRef, name: &str) -> TypeRef {
        let cls = match &base.cls {
            Some(c) => c,
            None => {
                return TypeRef {
                    raw: "?".into(),
                    cls: None,
                    array_dims: 0,
                }
            }
        };
        match self.index.find_member(cls, name) {
            Some((declaring, member)) => {
                if member.is_constructor() {
                    TypeRef {
                        raw: declaring.fqn.clone(),
                        cls: Some(declaring),
                        array_dims: 0,
                    }
                } else {
                    self.index.resolve_type(
                        member.ty.as_deref().unwrap_or("void"),
                        &ClassCtx::of(Some(&declaring)),
                    )
                }
            }
            None => TypeRef {
                raw: "?".into(),
                cls: None,
                array_dims: 0,
            },
        }
    }
}

fn starts_operand(tok: &Token) -> bool {
    tok.kind == TokenKind::Ident
        || matches!(
            tok.kind,
            TokenKind::Str | TokenKind::Char | TokenKind::Number
        )
        || matches!(
            tok.text.as_str(),
            "(" | "new" | "this" | "super" | "true" | "false"
        )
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

pub fn evaluate_expression(
    index: &ApiIndex,
    tokens: &[Token],
    start: usize,
    end: usize,
    ctx: &ClassCtx,
    locals: &[LocalDecl],
    offset: usize,
) -> Option<TypeRef> {
    if start >= end {
        return None;
    }
    Evaluator {
        tokens,
        i: start,
        end,
        index,
        ctx,
        locals,
        offset,
    }
    .eval()
}

pub fn find_expression_start(tokens: &[Token], text: &str, end: usize) -> usize {
    let mut i = end as isize;
    let mut guard = 0;
    while i >= 0 && guard < 1000 {
        guard += 1;
        let idx = i as usize;
        let tok = &tokens[idx];

        if tok.text == ")" {
            if let Some(open) = matching_open(tokens, idx, "(", ")") {
                if open > 0 {
                    let before = &tokens[open - 1];
                    if before.kind == TokenKind::Ident
                        || before.text == "this"
                        || before.text == "super"
                    {
                        i = (open - 1) as isize;
                        continue;
                    }
                }
                return open;
            }
            return idx;
        }

        if tok.text == "]" {
            if let Some(open) = matching_open(tokens, idx, "[", "]") {
                if open == 0 {
                    return 0;
                }
                i = (open - 1) as isize;
                continue;
            }
            return idx;
        }

        if tok.kind == TokenKind::Ident || tok.text == "this" || tok.text == "super" {
            if idx > 0 && tokens[idx - 1].text == "." {
                // Don't chain across a line break: a dangling `obj.` at the
                // end of one line must not swallow the next statement.
                let dot = &tokens[idx - 1];
                let gap = text.get(dot.end..tok.start).unwrap_or("");
                if gap.contains('\n') {
                    return idx;
                }
                i -= 2;
                continue;
            }
            return idx;
        }

        return idx;
    }
    0
}

#[derive(Debug, Clone)]
pub struct BeforeDot {
    pub ty: TypeRef,
    pub static_ref: bool,
}

pub fn expression_before_dot(
    index: &ApiIndex,
    tokens: &[Token],
    text: &str,
    dot_index: usize,
    ctx: &ClassCtx,
    locals: &[LocalDecl],
    offset: usize,
) -> Option<BeforeDot> {
    if dot_index == 0 {
        return None;
    }
    let end = dot_index - 1;
    let start = find_expression_start(tokens, text, end);

    if end == start {
        let tok = &tokens[start];
        if let Some(sym) = lookup_symbol(index, &tok.text, ctx, locals, offset) {
            return Some(BeforeDot {
                ty: sym.ty,
                static_ref: sym.static_ref,
            });
        }
    }

    let ty = evaluate_expression(index, tokens, start, end + 1, ctx, locals, offset)?;
    Some(BeforeDot {
        ty,
        static_ref: false,
    })
}

pub fn members_for_completion(
    index: &ApiIndex,
    ty: &TypeRef,
    want_static: bool,
    current: Option<&ClassInfo>,
) -> Vec<(ClassInfo, MemberInfo)> {
    let cls = match &ty.cls {
        Some(c) => c,
        None => return Vec::new(),
    };
    index
        .all_members(cls)
        .into_iter()
        .filter(|(declaring, m)| {
            let static_ok = if want_static {
                m.is_static()
            } else {
                !m.is_static()
            };
            static_ok && index.is_accessible(declaring, m, current)
        })
        .collect()
}
