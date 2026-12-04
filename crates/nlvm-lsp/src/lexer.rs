//! Error-tolerant tokenizer for NLVM (a Java-like language).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Ident,
    Keyword,
    Number,
    Str,
    Char,
    Punct,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub kind: TokenKind,
    pub text: String,
    pub start: usize,
    pub end: usize,
}

pub fn is_keyword(word: &str) -> bool {
    matches!(
        word,
        "abstract"
            | "break"
            | "bool"
            | "byte"
            | "case"
            | "char"
            | "class"
            | "continue"
            | "default"
            | "do"
            | "double"
            | "else"
            | "extends"
            | "final"
            | "float"
            | "for"
            | "if"
            | "implements"
            | "import"
            | "int"
            | "interface"
            | "long"
            | "native"
            | "new"
            | "null"
            | "package"
            | "private"
            | "protected"
            | "public"
            | "return"
            | "short"
            | "static"
            | "super"
            | "switch"
            | "this"
            | "true"
            | "false"
            | "void"
            | "while"
    )
}

pub fn is_modifier(word: &str) -> bool {
    matches!(
        word,
        "public" | "protected" | "private" | "static" | "final" | "abstract" | "native"
    )
}

pub fn is_primitive(word: &str) -> bool {
    matches!(
        word,
        "bool" | "byte" | "short" | "int" | "long" | "char" | "float" | "double" | "void"
    )
}

const MULTI_OPS: &[&str] = &[
    ">>>=", "<<=", ">>=", ">>>", "==", "!=", "<=", ">=", "&&", "||", "++", "--", "+=", "-=", "*=",
    "/=", "%=", "&=", "|=", "^=", "<<", ">>", "->", "::",
];

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_part(c: char) -> bool {
    is_ident_start(c) || c.is_ascii_digit()
}

struct Cursor<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn peek(&self) -> Option<char> {
        self.text[self.pos..].chars().next()
    }
    fn peek_at(&self, n: usize) -> Option<char> {
        self.text[self.pos..].chars().nth(n)
    }
    fn bump(&mut self) {
        if let Some(c) = self.peek() {
            self.pos += c.len_utf8();
        }
    }
    fn starts_with(&self, s: &str) -> bool {
        self.text[self.pos..].starts_with(s)
    }
}

pub fn tokenize(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut cur = Cursor { text, pos: 0 };

    while let Some(ch) = cur.peek() {
        if ch.is_whitespace() || ch == '\u{feff}' {
            cur.bump();
            continue;
        }

        if cur.starts_with("//") {
            while let Some(c) = cur.peek() {
                if c == '\n' {
                    break;
                }
                cur.bump();
            }
            continue;
        }
        if cur.starts_with("/*") {
            cur.bump();
            cur.bump();
            while cur.peek().is_some() && !cur.starts_with("*/") {
                cur.bump();
            }
            if cur.starts_with("*/") {
                cur.bump();
                cur.bump();
            }
            continue;
        }

        if ch == '"' {
            let start = cur.pos;
            cur.bump();
            while let Some(c) = cur.peek() {
                if c == '\\' {
                    cur.bump();
                    cur.bump();
                    continue;
                }
                if c == '"' || c == '\n' {
                    if c == '"' {
                        cur.bump();
                    }
                    break;
                }
                cur.bump();
            }
            tokens.push(Token {
                kind: TokenKind::Str,
                text: text[start..cur.pos].to_string(),
                start,
                end: cur.pos,
            });
            continue;
        }

        if ch == '\'' {
            let start = cur.pos;
            cur.bump();
            while let Some(c) = cur.peek() {
                if c == '\\' {
                    cur.bump();
                    cur.bump();
                    continue;
                }
                if c == '\'' || c == '\n' {
                    if c == '\'' {
                        cur.bump();
                    }
                    break;
                }
                cur.bump();
            }
            tokens.push(Token {
                kind: TokenKind::Char,
                text: text[start..cur.pos].to_string(),
                start,
                end: cur.pos,
            });
            continue;
        }

        if ch.is_ascii_digit() || (ch == '.' && cur.peek_at(1).is_some_and(|c| c.is_ascii_digit()))
        {
            let start = cur.pos;
            if ch == '0' && matches!(cur.peek_at(1), Some('x') | Some('X')) {
                cur.bump();
                cur.bump();
                while let Some(c) = cur.peek() {
                    if !(c.is_ascii_hexdigit() || c == '_') {
                        break;
                    }
                    cur.bump();
                }
            } else {
                while let Some(c) = cur.peek() {
                    if !(c.is_ascii_digit() || c == '_') {
                        break;
                    }
                    cur.bump();
                }
                if cur.peek() == Some('.') {
                    match cur.peek_at(1) {
                        Some(c) if c.is_ascii_digit() => {
                            cur.bump();
                            while let Some(c) = cur.peek() {
                                if !(c.is_ascii_digit() || c == '_') {
                                    break;
                                }
                                cur.bump();
                            }
                        }
                        // `0.f`, `1.d`, `1.` and `1.e3` are valid literals.
                        Some('f' | 'F' | 'd' | 'D' | 'e' | 'E') | None => cur.bump(),
                        Some(c) if !is_ident_start(c) && c != '.' => cur.bump(),
                        _ => {}
                    }
                }
                if matches!(cur.peek(), Some('e') | Some('E')) {
                    cur.bump();
                    if matches!(cur.peek(), Some('+') | Some('-')) {
                        cur.bump();
                    }
                    while let Some(c) = cur.peek() {
                        if !c.is_ascii_digit() {
                            break;
                        }
                        cur.bump();
                    }
                }
            }
            while let Some(c) = cur.peek() {
                if !matches!(c, 'f' | 'F' | 'd' | 'D' | 'l' | 'L') {
                    break;
                }
                cur.bump();
            }
            tokens.push(Token {
                kind: TokenKind::Number,
                text: text[start..cur.pos].to_string(),
                start,
                end: cur.pos,
            });
            continue;
        }

        if is_ident_start(ch) {
            let start = cur.pos;
            cur.bump();
            while let Some(c) = cur.peek() {
                if !is_ident_part(c) {
                    break;
                }
                cur.bump();
            }
            let word = &text[start..cur.pos];
            tokens.push(Token {
                kind: if is_keyword(word) {
                    TokenKind::Keyword
                } else {
                    TokenKind::Ident
                },
                text: word.to_string(),
                start,
                end: cur.pos,
            });
            continue;
        }

        let mut matched = None;
        for op in MULTI_OPS {
            if cur.starts_with(op) {
                matched = Some(*op);
                break;
            }
        }
        let start = cur.pos;
        if let Some(op) = matched {
            for _ in 0..op.chars().count() {
                cur.bump();
            }
        } else {
            cur.bump();
        }
        tokens.push(Token {
            kind: TokenKind::Punct,
            text: text[start..cur.pos].to_string(),
            start,
            end: cur.pos,
        });
    }

    tokens
}

/// Index of the token whose range ends at or before `offset`.
pub fn token_index_at(tokens: &[Token], offset: usize) -> Option<usize> {
    if tokens.is_empty() {
        return None;
    }
    let mut lo = 0usize;
    let mut hi = tokens.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        if tokens[mid].end <= offset {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == 0 {
        None
    } else {
        Some(lo - 1)
    }
}

/// Index of the token containing `offset` (start <= offset < end).
pub fn token_at(tokens: &[Token], offset: usize) -> Option<usize> {
    if tokens.is_empty() {
        return None;
    }
    let mut lo = 0usize;
    let mut hi = tokens.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        if tokens[mid].end <= offset {
            lo = mid + 1;
        } else if tokens[mid].start > offset {
            hi = mid;
        } else {
            return Some(mid);
        }
    }
    None
}

pub fn matching_open(tokens: &[Token], close_idx: usize, open: &str, close: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = close_idx as isize;
    while i >= 0 {
        let t = &tokens[i as usize].text;
        if t == close {
            depth += 1;
        } else if t == open {
            depth -= 1;
            if depth == 0 {
                return Some(i as usize);
            }
        }
        i -= 1;
    }
    None
}

pub fn matching_close(tokens: &[Token], open_idx: usize, open: &str, close: &str) -> Option<usize> {
    let mut depth = 0i32;
    for (i, token) in tokens.iter().enumerate().skip(open_idx) {
        if token.text == open {
            depth += 1;
        } else if token.text == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}
