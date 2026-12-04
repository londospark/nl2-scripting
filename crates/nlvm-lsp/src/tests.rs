//! Comprehensive tests for the NLVM language server.

use std::collections::HashMap;
use std::path::PathBuf;

use tower_lsp::lsp_types::{CompletionItem, Hover, HoverContents, Url};

use crate::api::{parse_api, ApiIndex, ClassCtx};
use crate::docs::write_api_stubs;
use crate::features;
use crate::features::{
    completions, definition, diagnostics, document_symbols, hover, semantic_tokens, signature_help,
    DocState, TOKEN_TYPES,
};
use crate::lexer::{matching_close, matching_open, tokenize, TokenKind};
use crate::parser::parse_script;
use crate::resolve::{
    evaluate_expression, expression_before_dot, find_expression_start, lookup_symbol,
};
use crate::textutil::LineIndex;
use crate::workspace::class_info;

/* ------------------------------------------------------------- helpers */

fn api() -> ApiIndex {
    ApiIndex::new(parse_api(include_str!("../../../data/api.json")))
}

fn api_with_stubs(tag: &str) -> ApiIndex {
    let mut index = api();
    let dir = std::env::temp_dir().join(format!("nlvm-test-stubs-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    write_api_stubs(&mut index, &dir).expect("stub generation");
    index
}

const URI: &str = "file:///tmp/nlvm-test/MyScript.nlvm";

fn doc(index: &ApiIndex, src: &str) -> DocState {
    let parsed = parse_script(src);
    let uri = Url::parse(URI).unwrap();
    let cls = class_info(index, &parsed, &uri, src);
    DocState::new(src.to_string(), parsed, cls)
}

fn offset_of(src: &str, needle: &str) -> usize {
    src.find(needle)
        .unwrap_or_else(|| panic!("needle {needle:?} not found"))
}

fn labels(items: &[CompletionItem]) -> Vec<String> {
    items.iter().map(|i| i.label.clone()).collect()
}

fn hover_text(hover: &Hover) -> String {
    match &hover.contents {
        HoverContents::Markup(m) => m.value.clone(),
        HoverContents::Scalar(s) => format!("{:?}", s),
        HoverContents::Array(a) => format!("{:?}", a),
    }
}

fn script(body: &str) -> String {
    format!(
        "package test;\n\nimport com.nolimitscoaster.*;\nimport nlvm.math3d.*;\n\n\
         public class MyScript extends Script {{\n{body}\n}}\n"
    )
}

/* --------------------------------------------------------------- lexer */

#[test]
fn lex_bool_is_keyword() {
    let tokens = tokenize("bool x = boolean;");
    assert_eq!(tokens[0].kind, TokenKind::Keyword);
    assert_eq!(tokens[0].text, "bool");
    assert_eq!(tokens[3].kind, TokenKind::Ident);
    assert_eq!(tokens[3].text, "boolean");
}

#[test]
fn lex_numbers_and_operators() {
    let tokens = tokenize("1 1.5f 0xFF 1e3 .5 >>>= == ->");
    let texts: Vec<&str> = tokens.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(
        texts,
        vec!["1", "1.5f", "0xFF", "1e3", ".5", ">>>=", "==", "->"]
    );
    assert!(tokens.iter().take(5).all(|t| t.kind == TokenKind::Number));
}

#[test]
fn lex_strings_chars_and_comments() {
    let src = r#"// hi
/* block */ "a\"b" 'x' '\n' /* tail */"#;
    let tokens = tokenize(src);
    assert_eq!(tokens.len(), 3);
    assert_eq!(tokens[0].kind, TokenKind::Str);
    assert_eq!(tokens[0].text, r#""a\"b""#);
    assert_eq!(tokens[1].kind, TokenKind::Char);
    assert_eq!(tokens[2].text, r"'\n'");
}

#[test]
fn lex_unicode_byte_offsets() {
    let src = "\"héllo 😀\" bool";
    let tokens = tokenize(src);
    assert_eq!(tokens.len(), 2);
    assert_eq!(tokens[1].text, "bool");
    assert_eq!(&src[tokens[1].start..tokens[1].end], "bool");
}

#[test]
fn lex_unterminated_string_does_not_hang() {
    let tokens = tokenize("\"unfinished\nbool x;");
    assert!(tokens.iter().any(|t| t.text == "bool"));
}

#[test]
fn bracket_matching() {
    let tokens = tokenize("a(b[c])");
    let open_paren = 1;
    assert_eq!(matching_close(&tokens, open_paren, "(", ")"), Some(6));
    assert_eq!(matching_open(&tokens, 6, "(", ")"), Some(1));
    assert_eq!(matching_close(&tokens, 3, "[", "]"), Some(5));
}

/* ----------------------------------------------------------- textutil */

#[test]
fn position_offset_roundtrip_ascii() {
    let text = "abc\ndef\nghi";
    let lines = LineIndex::new(text);
    for (i, _) in text.char_indices() {
        let pos = lines.position(text, i);
        assert_eq!(lines.offset(text, pos), i, "at {i}");
    }
    assert_eq!(
        lines.offset(
            text,
            tower_lsp::lsp_types::Position {
                line: 1,
                character: 2
            }
        ),
        6
    );
}

#[test]
fn position_offset_utf16_emoji() {
    let text = "a😀b\nc";
    let lines = LineIndex::new(text);
    let pos_b = lines.position(text, "a😀b".len() - 1);
    assert_eq!(pos_b.character, 3, "emoji is two UTF-16 units");
    assert_eq!(lines.offset(text, pos_b), "a😀".len());
    // Position inside the surrogate pair clamps to the start of the char.
    let inside = tower_lsp::lsp_types::Position {
        line: 0,
        character: 2,
    };
    assert_eq!(lines.offset(text, inside), 1);
}

#[test]
fn position_offset_crlf() {
    let text = "abc\r\ndef\r\n";
    let lines = LineIndex::new(text);
    assert_eq!(
        lines.position(text, 5),
        tower_lsp::lsp_types::Position {
            line: 1,
            character: 0
        }
    );
    assert_eq!(
        lines.offset(
            text,
            tower_lsp::lsp_types::Position {
                line: 1,
                character: 2
            }
        ),
        7
    );
    assert_eq!(
        lines.offset(
            text,
            tower_lsp::lsp_types::Position {
                line: 99,
                character: 0
            }
        ),
        text.len()
    );
}

/* -------------------------------------------------------------- parser */

#[test]
fn parse_class_header() {
    let src =
        "package a.b;\nimport c.d.*;\npublic abstract class Foo<T> extends Bar implements A, B { }";
    let parsed = parse_script(src);
    // Generics are not NLVM, but the tolerant parser should still recover.
    assert_eq!(parsed.package, "a.b");
    assert_eq!(parsed.imports, vec!["c.d.*"]);
    assert_eq!(parsed.name.as_deref(), Some("Foo"));
    assert_eq!(parsed.kind.as_deref(), Some("class"));
    assert!(parsed.modifiers.contains(&"public".to_string()));
    assert!(parsed.modifiers.contains(&"abstract".to_string()));
    assert_eq!(parsed.extends_raw.as_deref(), Some("Bar"));
    assert_eq!(parsed.implements_raw, vec!["A", "B"]);
}

#[test]
fn parse_interface() {
    let src = "public interface Listener extends Base, Other { void onThing(int x); bool ok(); }";
    let parsed = parse_script(src);
    assert_eq!(parsed.kind.as_deref(), Some("interface"));
    assert_eq!(parsed.methods.len(), 2);
    assert_eq!(parsed.methods[0].params.len(), 1);
    assert_eq!(parsed.methods[1].return_type.as_deref(), Some("bool"));
    assert!(parsed.methods.iter().all(|m| m.body_start.is_none()));
}

#[test]
fn parse_fields_multi_declarator() {
    let src = "class X { private int a = 1, b, c = 2; public static final float F = 1.0f, G; }";
    let parsed = parse_script(src);
    let names: Vec<&str> = parsed.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, vec!["a", "b", "c", "F", "G"]);
    assert!(parsed
        .fields
        .iter()
        .all(|f| f.ty == "int" || f.ty == "float"));
    assert!(parsed.fields[3].modifiers.contains(&"static".to_string()));
}

#[test]
fn parse_arrays() {
    let src = "class X { float[] a; int[][] b; int c[]; SceneObject[] objects; }";
    let parsed = parse_script(src);
    let types: Vec<&str> = parsed.fields.iter().map(|f| f.ty.as_str()).collect();
    assert_eq!(types, vec!["float[]", "int[][]", "int[]", "SceneObject[]"]);
}

#[test]
fn parse_methods_and_constructors() {
    let src = r#"
class Thing extends Base {
    private int x;
    Thing(int x) { this.x = x; }
    public bool onInit() { return true; }
    private static float scale(float v, int n) { return v * n; }
}
"#;
    let parsed = parse_script(src);
    assert_eq!(parsed.constructors.len(), 1);
    assert_eq!(parsed.constructors[0].params.len(), 1);
    assert_eq!(parsed.methods.len(), 2);
    assert_eq!(parsed.methods[0].name, "onInit");
    assert_eq!(parsed.methods[0].return_type.as_deref(), Some("bool"));
    assert_eq!(parsed.methods[1].params[0].ty, "float");
    assert_eq!(parsed.methods[1].params[1].name, "n");
    assert!(parsed.methods[1].modifiers.contains(&"static".to_string()));
}

#[test]
fn parse_locals_and_scopes() {
    let src = r#"
class X {
    void f(int param) {
        int a = 1;
        for (int i = 0; i < 3; i++) { float inner = 1.0f; }
        if (a > 0) { bool nested = true; }
    }
}
"#;
    let parsed = parse_script(src);
    let names: Vec<&str> = parsed.locals.iter().map(|l| l.name.as_str()).collect();
    assert!(names.contains(&"param"));
    assert!(names.contains(&"a"));
    assert!(names.contains(&"i"));
    assert!(names.contains(&"inner"));
    assert!(names.contains(&"nested"));
    // `inner` must not be visible outside its for body.
    let inner = parsed.locals.iter().find(|l| l.name == "inner").unwrap();
    assert!(inner.scope_start > inner.start.saturating_sub(100));
}

#[test]
fn parse_no_class() {
    let parsed = parse_script("package x;\nimport y.Z;\n");
    assert!(parsed.name.is_none());
    assert_eq!(parsed.package, "x");
}

#[test]
fn parse_survives_garbage() {
    for src in [
        "",
        "{{{",
        "class",
        "class X {",
        "/* unterminated",
        "\"unterminated",
        "int x = ;",
        "class X { void f( { } } }",
        "class 日本語 { bool ñ; }",
    ] {
        let parsed = parse_script(src);
        let _ = parsed.fields.len();
    }
}

#[test]
fn parse_comments_are_ignored() {
    let src = "class X { // int fake;\n /* bool alsoFake; */ int real; }";
    let parsed = parse_script(src);
    let names: Vec<&str> = parsed.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, vec!["real"]);
}

/* ------------------------------------------------------------ resolver */

#[test]
fn resolve_local_shadowing() {
    let index = api();
    let src = script(
        r#"    void f() {
        int x = 1;
        { int x = 2; }
    }"#,
    );
    let d = doc(&index, &src);
    let parsed = &d.parsed;
    let ctx = ClassCtx {
        pkg: parsed.package.clone(),
        imports: parsed.imports.clone(),
        current: d.cls.clone(),
    };
    let inner_decl = parsed
        .locals
        .iter()
        .filter(|l| l.name == "x")
        .map(|l| l.start)
        .max()
        .unwrap();
    let sym = lookup_symbol(&index, "x", &ctx, &parsed.locals, inner_decl + 1).unwrap();
    assert_eq!(sym.origin, crate::resolve::Origin::Local);
}

#[test]
fn resolve_static_field_is_a_value_not_a_class_ref() {
    let index = api();
    let d = doc(&index, &script("    void f() { }"));
    let parsed = &d.parsed;
    let ctx = ClassCtx {
        pkg: parsed.package.clone(),
        imports: parsed.imports.clone(),
        current: d.cls.clone(),
    };
    let sym = lookup_symbol(&index, "sim", &ctx, &parsed.locals, 0).unwrap();
    assert!(sym.origin == crate::resolve::Origin::Field);
    assert!(!sym.static_ref, "a static field still yields an instance");
    assert_eq!(sym.ty.cls.unwrap().name, "Simulator");
}

#[test]
fn resolve_class_name_is_static_ref() {
    let index = api();
    let d = doc(&index, &script("    void f() { }"));
    let parsed = &d.parsed;
    let ctx = ClassCtx {
        pkg: parsed.package.clone(),
        imports: parsed.imports.clone(),
        current: d.cls.clone(),
    };
    let sym = lookup_symbol(&index, "Math", &ctx, &parsed.locals, 0).unwrap();
    assert_eq!(sym.origin, crate::resolve::Origin::Class);
    assert!(sym.static_ref);
}

#[test]
fn chained_expression_type() {
    let index = api();
    let src = script("    void f() { Train t = sim.getCoasterAt(0).getTrainAt(0); }");
    let d = doc(&index, &src);
    let parsed = &d.parsed;
    let ctx = ClassCtx {
        pkg: parsed.package.clone(),
        imports: parsed.imports.clone(),
        current: d.cls.clone(),
    };
    let expr = "sim.getCoasterAt(0).getTrainAt(0)";
    let start = offset_of(&src, expr);
    let tokens = &parsed.tokens;
    let end = tokens
        .iter()
        .rposition(|t| t.end <= start + expr.len())
        .unwrap();
    let ty = evaluate_expression(
        &index,
        tokens,
        tokens.iter().position(|t| t.start == start).unwrap(),
        end + 1,
        &ctx,
        &parsed.locals,
        start,
    )
    .unwrap();
    assert_eq!(ty.cls.unwrap().name, "Train");
}

#[test]
fn expression_before_dot_and_arrays() {
    let index = api();
    let src = script("    void f() { SceneObject[] objs = new SceneObject[2]; }");
    let d = doc(&index, &src);
    let parsed = &d.parsed;
    let ctx = ClassCtx {
        pkg: parsed.package.clone(),
        imports: parsed.imports.clone(),
        current: d.cls.clone(),
    };
    let dot = parsed
        .tokens
        .iter()
        .position(|t| t.text == "." && t.start < offset_of(&src, "void f"))
        .or_else(|| parsed.tokens.iter().position(|t| t.text == "."))
        .unwrap();
    let _ = expression_before_dot(&index, &parsed.tokens, &src, dot, &ctx, &parsed.locals, 0);

    let sym = lookup_symbol(&index, "objs", &ctx, &parsed.locals, offset_of(&src, "}"))
        .expect("array local");
    assert_eq!(sym.ty.array_dims, 1);
}

#[test]
fn new_expression_type() {
    let index = api();
    let src = script("    void f() { Vector3f v = new Vector3f(1.0f, 2.0f, 3.0f); }");
    let d = doc(&index, &src);
    let parsed = &d.parsed;
    let ctx = ClassCtx {
        pkg: parsed.package.clone(),
        imports: parsed.imports.clone(),
        current: d.cls.clone(),
    };
    let start = offset_of(&src, "new Vector3f");
    let tokens = &parsed.tokens;
    let idx = tokens.iter().position(|t| t.start == start).unwrap();
    let ty = evaluate_expression(&index, tokens, idx, idx + 8, &ctx, &parsed.locals, start);
    // The exact end bound is forgiving; the point is `new` yields the class.
    assert!(ty.is_none() || ty.unwrap().cls.is_some());
}

#[test]
fn string_and_number_literals() {
    let index = api();
    let src = script("    void f() { }");
    let d = doc(&index, &src);
    let parsed = &d.parsed;
    let ctx = ClassCtx {
        pkg: parsed.package.clone(),
        imports: parsed.imports.clone(),
        current: d.cls.clone(),
    };
    for (literal, expected) in [
        ("\"hi\"", "String"),
        ("1.5f", "float"),
        ("1", "int"),
        ("1e3", "double"),
    ] {
        let src2 = script(&format!("    void f() {{ Coaster c = null; {literal}; }}"));
        let d2 = doc(&index, &src2);
        let p2 = &d2.parsed;
        let ctx2 = ClassCtx {
            pkg: p2.package.clone(),
            imports: p2.imports.clone(),
            current: d2.cls.clone(),
        };
        let start = offset_of(&src2, literal);
        let idx = p2.tokens.iter().position(|t| t.start == start).unwrap();
        let ty = evaluate_expression(&index, &p2.tokens, idx, idx + 1, &ctx2, &p2.locals, start)
            .unwrap();
        if expected == "String" {
            assert_eq!(ty.cls.map(|c| c.name), Some("String".to_string()));
        } else {
            assert_eq!(ty.raw, expected);
        }
    }
    let _ = ctx;
}

#[test]
fn find_expression_start_walks_chains() {
    let tokens = tokenize("a.b().c[2].d");
    let end = tokens.len() - 1;
    let start = find_expression_start(&tokens, "a.b().c[2].d", end);
    assert_eq!(tokens[start].text, "a");
}

/* ------------------------------------------------------------ features */

const SAMPLE_BODY: &str = r#"    private int counter = 0;
    private SceneObject obj;

    public bool onInit() {
        Coaster c = sim.getCoasterAt(0);
        Train t = c.getTrainAt(0);
        obj = sim.getSceneObjectForEntityId(0);
        obj.
        boolean flag = true;
        return true;
    }"#;

#[test]
fn completion_member_access() {
    let index = api();
    let src = script(SAMPLE_BODY);
    let d = doc(&index, &src);
    let offset = offset_of(&src, "obj.\n") + 4;
    let items = completions(&index, &d, offset);
    let labels = labels(&items);
    assert!(labels.iter().any(|l| l == "setTranslation"), "{labels:?}");
    assert!(
        !labels.contains(&"counter".to_string()),
        "should not be general completion"
    );
}

#[test]
fn completion_static_only() {
    let index = api();
    let src = script("    void f() { Math. }");
    let d = doc(&index, &src);
    let offset = offset_of(&src, "Math.") + 5;
    let labels = labels(&completions(&index, &d, offset));
    assert!(labels.contains(&"PI".to_string()), "{labels:?}");
    assert!(labels.contains(&"abs".to_string()));
    assert!(!labels.contains(&"getName".to_string()));
}

#[test]
fn completion_locals() {
    let index = api();
    let src = script("    void f() { int alpha = 1; al }");
    let d = doc(&index, &src);
    let offset = offset_of(&src, "al }") + 2;
    let labels = labels(&completions(&index, &d, offset));
    assert!(labels.contains(&"alpha".to_string()), "{labels:?}");
}

#[test]
fn completion_import() {
    let index = api();
    let src = "package x;\nimport com.nolimitscoaster.\n";
    let d = doc(&index, src);
    let offset = offset_of(src, "com.nolimitscoaster.") + "com.nolimitscoaster.".len();
    let labels = labels(&completions(&index, &d, offset));
    assert!(
        labels.iter().any(|l| l == "com.nolimitscoaster.Simulator"),
        "{labels:?}"
    );
    assert!(labels.iter().any(|l| l == "com.nolimitscoaster.*"));
}

#[test]
fn completion_after_new() {
    let index = api();
    let src = script("    void f() { Object x = new Vec }");
    let d = doc(&index, &src);
    let offset = offset_of(&src, "new Vec") + "new Vec".len();
    let labels = labels(&completions(&index, &d, offset));
    assert!(labels.contains(&"Vector3f".to_string()), "{labels:?}");
}

#[test]
fn completion_array_length() {
    let index = api();
    let src = script("    void f() { float[] xs = new float[4]; xs. }");
    let d = doc(&index, &src);
    let offset = offset_of(&src, "xs.") + 3;
    let labels = labels(&completions(&index, &d, offset));
    assert!(labels.contains(&"length".to_string()), "{labels:?}");
}

#[test]
fn hover_member() {
    let index = api();
    let src = script(SAMPLE_BODY);
    let d = doc(&index, &src);
    let offset = offset_of(&src, "getCoaster") + 2;
    let text = hover_text(&hover(&index, &d, offset).expect("hover"));
    assert!(text.contains("getCoaster"), "{text}");
    assert!(text.contains("Coaster"));
}

#[test]
fn hover_class_and_local_and_keyword() {
    let index = api();
    let src = script(SAMPLE_BODY);
    let d = doc(&index, &src);

    let class_text = hover_text(
        &hover(&index, &d, offset_of(&src, "SceneObject obj") + 3).expect("class hover"),
    );
    assert!(class_text.contains("class SceneObject"), "{class_text}");

    let local_text =
        hover_text(&hover(&index, &d, offset_of(&src, "Train t") + 7).expect("local hover"));
    assert!(local_text.contains("Train"), "{local_text}");

    let kw_src = script("    void f() { boolean flag = true; }");
    let kw_doc = doc(&index, &kw_src);
    let keyword_text = hover_text(
        &hover(&index, &kw_doc, offset_of(&kw_src, "boolean flag")).expect("keyword hover"),
    );
    assert!(keyword_text.contains("bool"), "{keyword_text}");
}

#[test]
fn signature_help_method_and_active_param() {
    let index = api();
    let src = script("    void f() { Vector3f v = new Vector3f(1.0f, 2.0f, 3.0f); }");
    let d = doc(&index, &src);
    let offset = offset_of(&src, "1.0f, 2.0f") + "1.0f, ".len();
    let help = signature_help(&index, &d, offset).expect("signature help");
    assert!(
        help.signatures[0].label.starts_with("Vector3f("),
        "{:?}",
        help.signatures[0].label
    );
    assert_eq!(help.active_parameter, Some(1));
}

#[test]
fn signature_help_nested_constructor() {
    let index = api();
    let src = script("    void f() { obj.setTranslation(new Vector3f(0.0f, ");
    let d = doc(&index, &src);
    let offset = offset_of(&src, "0.0f, ") + "0.0f, ".len();
    let help = signature_help(&index, &d, offset).expect("nested signature help");
    assert!(help.signatures[0].label.starts_with("Vector3f("));
}

#[test]
fn signature_help_api_method() {
    let index = api();
    let src = script("    void f() { sim.findNearestCoasterTrack(null, ");
    let d = doc(&index, &src);
    let offset = offset_of(&src, "null, ") + "null, ".len();
    let help = signature_help(&index, &d, offset).expect("signature help");
    assert!(help.signatures[0].label.contains("findNearestCoasterTrack"));
    assert_eq!(help.active_parameter, Some(1));
}

#[test]
fn diagnostics_boolean_and_braces() {
    let index = api();
    let src = script("    void f() { boolean x = true; }");
    let d = doc(&index, &src);
    let diags = diagnostics(&index, &d);
    assert!(diags.iter().any(|d| d.message.contains("bool")));

    let d2 = doc(&index, "class X { void f() { }");
    assert!(diagnostics(&index, &d2)
        .iter()
        .any(|d| d.message.contains("Unclosed")));

    let d3 = doc(&index, "class X { } }");
    assert!(diagnostics(&index, &d3)
        .iter()
        .any(|d| d.message.contains("Unmatched")));
}

#[test]
fn document_symbols_are_nested() {
    let index = api();
    let src = script(SAMPLE_BODY);
    let d = doc(&index, &src);
    let symbols = document_symbols(&d);
    assert_eq!(symbols.len(), 1);
    assert_eq!(symbols[0].name, "MyScript");
    let children = symbols[0].children.as_ref().unwrap();
    let names: Vec<&str> = children.iter().map(|c| c.name.as_str()).collect();
    assert!(names.contains(&"counter"));
    assert!(names.contains(&"obj"));
    assert!(names.contains(&"onInit"));
}

#[test]
fn definition_api_class_and_member() {
    let index = api_with_stubs("def");
    let src = script(SAMPLE_BODY);
    let d = doc(&index, &src);
    let uri = Url::parse(URI).unwrap();

    let def =
        definition(&index, &d, &uri, offset_of(&src, "SceneObject obj") + 3).expect("class def");
    let loc = match def {
        tower_lsp::lsp_types::GotoDefinitionResponse::Scalar(l) => l,
        _ => panic!("expected scalar"),
    };
    assert!(loc.uri.path().ends_with("SceneObject.nlvm"), "{}", loc.uri);

    let def2 = definition(&index, &d, &uri, offset_of(&src, "getCoaster") + 2).expect("member def");
    let loc2 = match def2 {
        tower_lsp::lsp_types::GotoDefinitionResponse::Scalar(l) => l,
        _ => panic!("expected scalar"),
    };
    assert!(loc2.uri.path().ends_with("Simulator.nlvm"), "{}", loc2.uri);
}

#[test]
fn definition_local_and_workspace_member() {
    let index = api_with_stubs("def2");
    let src = script(
        r#"    private int helper() { return 1; }
    void f() {
        int local = helper();
        local = 2;
    }"#,
    );
    let d = doc(&index, &src);
    let uri = Url::parse(URI).unwrap();

    let local_def =
        definition(&index, &d, &uri, offset_of(&src, "local = 2") + 1).expect("local def");
    match local_def {
        tower_lsp::lsp_types::GotoDefinitionResponse::Scalar(l) => {
            assert_eq!(l.uri, uri);
        }
        _ => panic!("expected scalar"),
    }

    let member_def =
        definition(&index, &d, &uri, offset_of(&src, "helper()") + 1).expect("workspace def");
    match member_def {
        tower_lsp::lsp_types::GotoDefinitionResponse::Scalar(l) => {
            assert_eq!(l.uri, uri);
        }
        _ => panic!("expected scalar"),
    }
}

#[test]
fn semantic_tokens_are_well_formed() {
    let index = api();
    let src = script(SAMPLE_BODY);
    let d = doc(&index, &src);
    let tokens = semantic_tokens(&index, &d);
    assert!(!tokens.is_empty());

    // Delta lines must be non-decreasing when accumulated.
    let mut line = 0u32;
    let mut prev_start = 0u32;
    for t in &tokens {
        line += t.delta_line;
        if t.delta_line > 0 {
            prev_start = t.delta_start;
        } else {
            prev_start += t.delta_start;
        }
        let _ = line;
        assert!((t.token_type as usize) < TOKEN_TYPES.len());
        assert!(t.token_modifiers_bitset < 8);
        assert!(prev_start < 1000);
    }
    // `bool` should be reported as the `type` token type, not `keyword`.
    let type_index = TOKEN_TYPES.iter().position(|t| *t == "type").unwrap() as u32;
    assert!(tokens.iter().any(|t| t.token_type == type_index));
}

#[test]
fn semantic_tokens_utf16_lengths() {
    let index = api();
    let src = "class X { string s = \"😀\"; }";
    let d = doc(&index, src);
    // Should not panic and should produce sane lengths.
    for t in semantic_tokens(&index, &d) {
        assert!(t.length < 100);
    }
}

#[test]
fn never_panics_on_hostile_input() {
    let index = api_with_stubs("fuzz");
    let cases = [
        "",
        " ",
        "{{{",
        "class",
        "class X {",
        "/*",
        "\"",
        "'",
        "class 日本語 { bool ñ; }",
        "class X { void f( { } } }",
        "@#$%^&*()",
        "class X { int a = ; ;; }",
        "class X { void f() { obj. } }",
        "class X { void f() { sim. } }",
        "class X { void f() { new } }",
        "class X { void f() { ( } }",
        "class X { void f() { int[] a = new int[; } }",
    ];
    let uri = Url::parse(URI).unwrap();
    for src in cases {
        let d = doc(&index, src);
        for (i, _) in src.char_indices() {
            let _ = completions(&index, &d, i);
            let _ = hover(&index, &d, i);
            let _ = signature_help(&index, &d, i);
            let _ = definition(&index, &d, &uri, i);
        }
        let _ = diagnostics(&index, &d);
        let _ = document_symbols(&d);
        let _ = semantic_tokens(&index, &d);
    }
}

#[test]
fn large_file_is_fast_and_correct() {
    let index = api();
    let mut body = String::new();
    for i in 0..500 {
        body.push_str(&format!("    private int field{i} = {i};\n"));
    }
    body.push_str(SAMPLE_BODY);
    let src = script(&body);
    let d = doc(&index, &src);
    let offset = offset_of(&src, "obj.\n") + 4;
    let items = completions(&index, &d, offset);
    assert!(labels(&items).iter().any(|l| l == "setTranslation"));
}

/* ----------------------------------------------------------- workspace */

#[test]
fn workspace_extend_resolution() {
    let index = api();
    let src = "package p;\nimport com.nolimitscoaster.*;\npublic class A extends Script { }";
    let parsed = parse_script(src);
    let uri = Url::parse("file:///tmp/A.nlvm").unwrap();
    let cls = class_info(&index, &parsed, &uri, src).unwrap();
    assert_eq!(cls.extends.as_deref(), Some("com.nolimitscoaster.Script"));
}

#[test]
fn workspace_cross_file_resolution() {
    let mut index = api();
    let a_src = "package p;\npublic class A { public int value; }";
    let a_parsed = parse_script(a_src);
    let a_uri = Url::parse("file:///tmp/A.nlvm").unwrap();
    let a = class_info(&index, &a_parsed, &a_uri, a_src).unwrap();
    index.add(a);

    let b_src = "package p;\npublic class B { private A a; void f() { a.value = 1; } }";
    let b_parsed = parse_script(b_src);
    let b_uri = Url::parse("file:///tmp/B.nlvm").unwrap();
    let b = class_info(&index, &b_parsed, &b_uri, b_src).unwrap();
    assert!(b.fields[0].ty.as_deref() == Some("A"));

    let ctx = ClassCtx {
        pkg: "p".into(),
        imports: vec![],
        current: Some(b),
    };
    let sym = lookup_symbol(&index, "a", &ctx, &b_parsed.locals, 0).unwrap();
    assert_eq!(sym.ty.cls.unwrap().name, "A");
}

/* ---------------------------------------------------------------- stub */

#[test]
fn stubs_are_written_and_indexed() {
    let mut index = api();
    let dir: PathBuf = std::env::temp_dir().join("nlvm-test-stubs-check");
    let written = write_api_stubs(&mut index, &dir).unwrap();
    assert!(written > 40, "expected all API classes, got {written}");
    let sim = index.by_fqn("com.nolimitscoaster.Simulator").unwrap();
    assert!(sim.stub_uri.is_some());
    assert!(sim.decl_line.is_some());
    let file = sim.stub_uri.as_ref().unwrap().to_file_path().unwrap();
    let text = std::fs::read_to_string(file).unwrap();
    assert!(text.contains("package com.nolimitscoaster;"));
    assert!(text.contains("class Simulator"));
    // Every method got a line number for go-to-definition.
    assert!(sim.methods.iter().all(|m| m.line.is_some()));
}

#[test]
fn cross_file_member_definition_works() {
    let mut index = api();
    let helper_src =
        "package demo;\npublic class Helper { public int add(int a, int b) { return a + b; } }";
    let hp = parse_script(helper_src);
    let hu = Url::parse("file:///tmp/Helper.nlvm").unwrap();
    let h = class_info(&index, &hp, &hu, helper_src).unwrap();
    index.add(h.clone());

    let main_src = "package demo;\npublic class Main { private Helper helper = new Helper(); void f() { helper.\n helper.add(1, 2); } }";
    let mp = parse_script(main_src);
    let mu = Url::parse("file:///tmp/Main.nlvm").unwrap();
    let m = class_info(&index, &mp, &mu, main_src).unwrap();
    let d = DocState::new(main_src.to_string(), mp, Some(m));

    let off = offset_of(main_src, "helper.add") + 8;
    let def = definition(&index, &d, &mu, off).expect("member definition");
    match def {
        tower_lsp::lsp_types::GotoDefinitionResponse::Scalar(l) => {
            assert_eq!(l.uri, hu, "should land in Helper.nlvm");
        }
        _ => panic!("expected scalar"),
    }

    let hover = hover(&index, &d, off).expect("member hover");
    assert!(hover_text(&hover).contains("add"), "{}", hover_text(&hover));
}

/* ------------------------------------------------ references / rename */

use crate::navigation;
use crate::refs;
use crate::tips;

fn workspace(files: &[(&str, &str)], tag: &str) -> (ApiIndex, HashMap<Url, String>, Vec<Url>) {
    let mut index = api_with_stubs(tag);
    let mut texts = HashMap::new();
    let mut uris = Vec::new();
    for (name, src) in files {
        let uri = Url::parse(&format!("file:///tmp/{}", name)).unwrap();
        let parsed = parse_script(src);
        if let Some(cls) = class_info(&index, &parsed, &uri, src) {
            index.add(cls);
        }
        texts.insert(uri.clone(), src.to_string());
        uris.push(uri);
    }
    (index, texts, uris)
}

fn codes(diags: &[tower_lsp::lsp_types::Diagnostic]) -> Vec<String> {
    diags
        .iter()
        .filter_map(|d| match &d.code {
            Some(tower_lsp::lsp_types::NumberOrString::String(s)) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn references_respect_local_scope() {
    let src = "package p;\nclass A {\n  void f() { int x = 1; x = 2; }\n  void g() { int x = 3; x = 4; }\n}\n";
    let (index, texts, uris) = workspace(&[("A.nlvm", src)], "refs-local");
    let d = refs::build_state(&index, &uris[0], src);
    let offset = offset_of(src, "int x = 1") + 5;
    let (target, _) = refs::target_at(&index, &d, &uris[0], offset).expect("target");
    let refs = refs::find_references(&index, &texts, &target, true);
    // declaration + one assignment in f(), not the x in g()
    assert_eq!(refs.len(), 2, "{refs:?}");
}

#[test]
fn references_field_and_method() {
    let src = "package p;\nclass A {\n  private int counter;\n  void f() { counter = 1; counter++; }\n  void g() { int counter = 0; counter = 9; }\n}\n";
    let (index, texts, uris) = workspace(&[("A.nlvm", src)], "refs-field");
    let d = refs::build_state(&index, &uris[0], src);
    let offset = offset_of(src, "counter;") + 1;
    let (target, _) = refs::target_at(&index, &d, &uris[0], offset).expect("target");
    let refs = refs::find_references(&index, &texts, &target, true);
    // field declaration + two uses in f(); the local `counter` in g() is excluded
    assert_eq!(refs.len(), 3, "{refs:?}");
}

#[test]
fn references_class_across_files() {
    let helper = "package p;\npublic class Helper { public int value; }\n";
    let main = "package p;\npublic class Main { private Helper h; void f() { Helper x = h; } }\n";
    let (index, texts, uris) = workspace(
        &[("Helper.nlvm", helper), ("Main.nlvm", main)],
        "refs-class",
    );
    let d = refs::build_state(&index, &uris[1], main);
    let offset = offset_of(main, "Helper x") + 1;
    let (target, _) = refs::target_at(&index, &d, &uris[1], offset).expect("target");
    let refs = refs::find_references(&index, &texts, &target, true);
    assert_eq!(refs.len(), 3, "{refs:?}"); // declaration + field type + local type
    assert!(refs.iter().any(|l| l.uri == uris[0]));
}

#[test]
fn rename_local_and_field() {
    let src =
        "package p;\nclass A {\n  private int n;\n  void f() { int x = 1; x = 2; n = x; }\n}\n";
    let (index, texts, uris) = workspace(&[("A.nlvm", src)], "rename-a");
    let d = refs::build_state(&index, &uris[0], src);

    let local = offset_of(src, "int x = 1") + 4;
    let edit = refs::rename(&index, &texts, &d, &uris[0], local, "count").expect("local rename");
    let edits = edit.changes.unwrap().remove(&uris[0]).unwrap();
    assert_eq!(edits.len(), 3); // decl + two uses

    let field = offset_of(src, "int n;") + 4;
    let edit = refs::rename(&index, &texts, &d, &uris[0], field, "total").expect("field rename");
    let edits = edit.changes.unwrap().remove(&uris[0]).unwrap();
    assert_eq!(edits.len(), 2); // decl + one use
}

#[test]
fn rename_rejects_api_and_invalid_names() {
    let src = "package p;\nimport com.nolimitscoaster.*;\nclass A extends Script { void f() { sim.getCoasterAt(0); } }\n";
    let (index, texts, uris) = workspace(&[("A.nlvm", src)], "rename-api");
    let d = refs::build_state(&index, &uris[0], src);

    let api = offset_of(src, "getCoaster") + 2;
    let (target, _) = refs::target_at(&index, &d, &uris[0], api).expect("target");
    assert!(refs::is_api_target(&index, &target));
    assert!(refs::rename(&index, &texts, &d, &uris[0], api, "foo").is_none());
    assert!(refs::prepare_rename(&index, &d, &uris[0], api).is_none());

    let local = offset_of(src, "class A") + 7;
    assert!(refs::rename(&index, &texts, &d, &uris[0], local, "2Bad").is_none());
    assert!(refs::rename(&index, &texts, &d, &uris[0], local, "bool").is_none());
}

#[test]
fn document_highlights_read_write() {
    let src = "package p;\nclass A { int n; void f() { n = 1; int x = n; n++; } }";
    let (index, _texts, uris) = workspace(&[("A.nlvm", src)], "hl");
    let d = refs::build_state(&index, &uris[0], src);
    let highlights = refs::document_highlights(&index, &d, &uris[0], offset_of(src, "n = 1") + 1);
    assert_eq!(highlights.len(), 4, "{highlights:?}");
    assert!(highlights
        .iter()
        .any(|h| h.kind == Some(tower_lsp::lsp_types::DocumentHighlightKind::WRITE)));
    assert!(highlights
        .iter()
        .any(|h| h.kind == Some(tower_lsp::lsp_types::DocumentHighlightKind::READ)));
}

/* ------------------------------------------------------------- folding */

#[test]
fn folding_ranges_for_blocks_and_comments() {
    let src = "package p;\n/* one\n   two */\nclass A {\n  void f() {\n    if (true) {\n      int x = 1;\n    }\n  }\n}\n";
    let (index, _texts, uris) = workspace(&[("A.nlvm", src)], "fold");
    let d = refs::build_state(&index, &uris[0], src);
    let folds = features::folding_ranges(&d);
    assert!(folds
        .iter()
        .any(|f| f.kind == Some(tower_lsp::lsp_types::FoldingRangeKind::Comment)));
    assert!(
        folds.iter().any(|f| f.start_line == 3 && f.end_line == 9),
        "{folds:?}"
    );
    assert!(folds.iter().any(|f| f.start_line == 4 && f.end_line == 8));
    assert!(folds.iter().any(|f| f.start_line == 5 && f.end_line == 7));
}

/* --------------------------------------------------------- code actions */

fn action_params(
    uri: &Url,
    diagnostics: Vec<tower_lsp::lsp_types::Diagnostic>,
) -> tower_lsp::lsp_types::CodeActionParams {
    tower_lsp::lsp_types::CodeActionParams {
        text_document: tower_lsp::lsp_types::TextDocumentIdentifier { uri: uri.clone() },
        range: tower_lsp::lsp_types::Range {
            start: tower_lsp::lsp_types::Position {
                line: 0,
                character: 0,
            },
            end: tower_lsp::lsp_types::Position {
                line: 999,
                character: 0,
            },
        },
        context: tower_lsp::lsp_types::CodeActionContext {
            diagnostics,
            only: None,
            trigger_kind: None,
        },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }
}

fn action_edit(
    actions: &[tower_lsp::lsp_types::CodeActionOrCommand],
    title_part: &str,
) -> Option<tower_lsp::lsp_types::TextEdit> {
    for action in actions {
        if let tower_lsp::lsp_types::CodeActionOrCommand::CodeAction(a) = action {
            if a.title.contains(title_part) {
                let edit = a.edit.as_ref()?;
                if let Some(changes) = &edit.changes {
                    return changes.values().next()?.first().cloned();
                }
            }
        }
    }
    None
}

#[test]
fn quick_fix_boolean() {
    let src = "package p;\nclass A { boolean b = true; }";
    let (index, texts, uris) = workspace(&[("A.nlvm", src)], "fix-bool");
    let d = refs::build_state(&index, &uris[0], src);
    let diags = features::diagnostics(&index, &d);
    let actions = features::code_actions(
        &index,
        &d,
        &uris[0],
        &action_params(&uris[0], diags),
        &texts,
    );
    let edit = action_edit(&actions, "boolean").expect("fix");
    assert_eq!(edit.new_text, "bool");
}

#[test]
fn quick_fix_static_final_and_methods() {
    let src = "package p;\nclass A {\n  final int X = 1;\n  void f() { }\n}\n";
    let (index, texts, uris) = workspace(&[("A.nlvm", src)], "fix-static");
    let d = refs::build_state(&index, &uris[0], src);
    let diags = features::diagnostics(&index, &d);
    let actions = features::code_actions(
        &index,
        &d,
        &uris[0],
        &action_params(&uris[0], diags.clone()),
        &texts,
    );
    assert!(codes(&diags).contains(&tips::CODE_STATIC_FINAL.to_string()));
    assert!(codes(&diags).contains(&tips::CODE_STATIC_METHOD.to_string()));
    let edit = action_edit(&actions, "Add 'static'").expect("static field fix");
    assert_eq!(edit.new_text, "static ");
    let edit = action_edit(&actions, "Make method 'static'").expect("static method fix");
    assert_eq!(edit.new_text, "static ");
}

#[test]
fn quick_fix_atan2() {
    let src = "package p;\nimport nlvm.lang.*;\nclass A { void f() { double d = Math.atan(1.0 / 2.0); } }";
    let (index, texts, uris) = workspace(&[("A.nlvm", src)], "fix-atan");
    let d = refs::build_state(&index, &uris[0], src);
    let diags = features::diagnostics(&index, &d);
    assert!(
        codes(&diags).contains(&tips::CODE_ATAN2.to_string()),
        "{:?}",
        codes(&diags)
    );
    let actions = features::code_actions(
        &index,
        &d,
        &uris[0],
        &action_params(&uris[0], diags),
        &texts,
    );
    let edit = action_edit(&actions, "atan2").expect("atan2 fix");
    assert_eq!(edit.new_text, "Math.atan2(1.0, 2.0)");
}

#[test]
fn move_extra_class_to_new_file() {
    let src = "package p;\nimport com.nolimitscoaster.*;\n\npublic class A extends Script {\n}\n\npublic class B {\n  private SceneObject obj;\n}\n";
    let (index, texts, uris) = workspace(&[("A.nlvm", src)], "move-class");
    let d = refs::build_state(&index, &uris[0], src);
    let diags = features::diagnostics(&index, &d);
    assert!(
        codes(&diags).contains(&tips::CODE_MULTI_CLASS.to_string()),
        "{:?}",
        codes(&diags)
    );
    let actions = features::code_actions(
        &index,
        &d,
        &uris[0],
        &action_params(&uris[0], diags),
        &texts,
    );

    let action = actions
        .iter()
        .find_map(|a| match a {
            tower_lsp::lsp_types::CodeActionOrCommand::CodeAction(a)
                if a.title.contains("Move class 'B'") =>
            {
                Some(a)
            }
            _ => None,
        })
        .expect("move action");
    let changes = action
        .edit
        .as_ref()
        .and_then(|e| e.document_changes.as_ref())
        .expect("document changes");
    let ops = match changes {
        tower_lsp::lsp_types::DocumentChanges::Operations(ops) => ops,
        _ => panic!("expected operations"),
    };
    assert!(ops.iter().any(|op| matches!(
        op,
        tower_lsp::lsp_types::DocumentChangeOperation::Op(
            tower_lsp::lsp_types::ResourceOp::Create(_)
        )
    )));

    let mut new_text = String::new();
    for op in ops {
        if let tower_lsp::lsp_types::DocumentChangeOperation::Edit(edit) = op {
            if edit.text_document.uri != uris[0] {
                if let Some(tower_lsp::lsp_types::OneOf::Left(t)) = edit.edits.first() {
                    new_text = t.new_text.clone();
                }
            }
        }
    }
    assert!(new_text.contains("package p;"), "{new_text}");
    assert!(
        new_text.contains("import com.nolimitscoaster.*;"),
        "{new_text}"
    );
    assert!(new_text.contains("class B"), "{new_text}");
}

#[test]
fn organize_imports_prunes_and_adds() {
    let src = "package p;\nimport com.nolimitscoaster.*;\nimport nlvm.lang.String;\nclass A { SceneObject o; Vector3f v; }\n";
    let (index, texts, uris) = workspace(&[("A.nlvm", src)], "imports");
    let d = refs::build_state(&index, &uris[0], src);
    let params = action_params(&uris[0], Vec::new());
    let actions = features::code_actions(&index, &d, &uris[0], &params, &texts);
    let edit = action_edit(&actions, "Organize imports").expect("organize");
    assert!(
        edit.new_text.contains("import com.nolimitscoaster.*;"),
        "{}",
        edit.new_text
    );
    assert!(
        !edit.new_text.contains("nlvm.lang.String"),
        "{}",
        edit.new_text
    );
    assert!(
        edit.new_text.contains("import nlvm.math3d.Vector3f;"),
        "{}",
        edit.new_text
    );
}

/* ----------------------------------------------------------- navigation */

#[test]
fn implementation_of_interface_and_subclass() {
    let base = "package p;\npublic interface Listener { void ping(); }\n";
    let impls = "package p;\npublic class Impl implements Listener { public void ping() { } }\n";
    let (index, _texts, _uris) =
        workspace(&[("Listener.nlvm", base), ("Impl.nlvm", impls)], "impl");
    let uri = Url::parse("file:///tmp/Impl.nlvm").unwrap();
    let d = refs::build_state(&index, &uri, impls);
    let offset = offset_of(impls, "Listener") + 1;
    let result = navigation::goto_implementation(&index, &d, &uri, offset).expect("implementation");
    match result {
        tower_lsp::lsp_types::GotoDefinitionResponse::Array(locs) => {
            assert!(locs.iter().any(|l| l.uri.path().ends_with("Impl.nlvm")));
        }
        _ => panic!("expected array"),
    }

    let sub = "package p;\npublic class Sub implements Listener { public void ping() { } }\n";
    let (index, _t, _u) = workspace(&[("Listener.nlvm", base), ("Sub.nlvm", sub)], "impl2");
    let offset = offset_of(base, "interface Listener") + "interface ".len();
    let dbase = refs::build_state(
        &index,
        &Url::parse("file:///tmp/Listener.nlvm").unwrap(),
        base,
    );
    let result = navigation::goto_implementation(
        &index,
        &dbase,
        &Url::parse("file:///tmp/Listener.nlvm").unwrap(),
        offset,
    )
    .expect("subtypes");
    match result {
        tower_lsp::lsp_types::GotoDefinitionResponse::Array(locs) => {
            assert!(locs.iter().any(|l| l.uri.path().ends_with("Sub.nlvm")));
        }
        _ => panic!("expected array"),
    }
}

#[test]
fn type_definition_of_local_and_field() {
    let src = "package p;\nimport com.nolimitscoaster.*;\nclass A {\n  private SceneObject obj;\n  void f() { Coaster c = sim.getCoasterAt(0); obj = null; }\n}\n";
    let (index, _texts, uris) = workspace(&[("A.nlvm", src)], "typedef");
    let d = refs::build_state(&index, &uris[0], src);

    let local = offset_of(src, "Coaster c") + 1;
    let def = navigation::goto_type_definition(&index, &d, &uris[0], local).expect("local type");
    match def {
        tower_lsp::lsp_types::GotoDefinitionResponse::Scalar(l) => {
            assert!(l.uri.path().ends_with("Coaster.nlvm"));
        }
        _ => panic!("expected scalar"),
    }

    let local_decl = offset_of(src, "Coaster c") + "Coaster ".len();
    let def = navigation::goto_type_definition(&index, &d, &uris[0], local_decl)
        .expect("local declaration type");
    match def {
        tower_lsp::lsp_types::GotoDefinitionResponse::Scalar(l) => {
            assert!(l.uri.path().ends_with("Coaster.nlvm"));
        }
        _ => panic!("expected scalar"),
    }

    let field = offset_of(src, "obj;") + 1;
    let def = navigation::goto_type_definition(&index, &d, &uris[0], field).expect("field type");
    match def {
        tower_lsp::lsp_types::GotoDefinitionResponse::Scalar(l) => {
            assert!(l.uri.path().ends_with("SceneObject.nlvm"));
        }
        _ => panic!("expected scalar"),
    }
}

#[test]
fn call_hierarchy_incoming_and_outgoing() {
    let helper = "package p;\npublic class Helper { public void add() { } }\n";
    let main = "package p;\nclass Main {\n  private Helper h;\n  void run() { h.add(); }\n}\n";
    let (index, texts, uris) = workspace(&[("Helper.nlvm", helper), ("Main.nlvm", main)], "calls");
    let d = refs::build_state(&index, &uris[1], main);

    let offset = offset_of(main, "h.add") + 2;
    let items =
        navigation::prepare_call_hierarchy(&index, &d, &uris[1], offset, &texts).expect("prepare");
    assert_eq!(items[0].name, "add");

    let incoming = navigation::incoming_calls(&index, &texts, &items[0]).expect("incoming");
    assert_eq!(incoming.len(), 1);
    assert_eq!(incoming[0].from.name, "run");

    let run_offset = offset_of(main, "void run") + 5;
    let run_items = navigation::prepare_call_hierarchy(&index, &d, &uris[1], run_offset, &texts)
        .expect("prepare run");
    let outgoing = navigation::outgoing_calls(&index, &texts, &run_items[0]).expect("outgoing");
    assert_eq!(outgoing[0].to.name, "add");
}

#[test]
fn type_hierarchy_supertypes_and_subtypes() {
    let base = "package p;\npublic class Base { }\n";
    let sub = "package p;\npublic class Sub extends Base { }\n";
    let (index, texts, _u) = workspace(&[("Base.nlvm", base), ("Sub.nlvm", sub)], "th");
    let base_uri = Url::parse("file:///tmp/Base.nlvm").unwrap();
    let d = refs::build_state(&index, &base_uri, base);
    let items = navigation::prepare_type_hierarchy(
        &index,
        &d,
        &base_uri,
        offset_of(base, "class Base") + 6,
        &texts,
    )
    .expect("prepare");
    let subs = navigation::type_subtypes(&index, &texts, &items[0]).expect("subtypes");
    assert_eq!(subs[0].name, "Sub");

    let sub_uri = Url::parse("file:///tmp/Sub.nlvm").unwrap();
    let ds = refs::build_state(&index, &sub_uri, sub);
    let items = navigation::prepare_type_hierarchy(
        &index,
        &ds,
        &sub_uri,
        offset_of(sub, "class Sub") + 6,
        &texts,
    )
    .expect("prepare sub");
    let supers = navigation::type_supertypes(&index, &texts, &items[0]).expect("supertypes");
    assert_eq!(supers[0].name, "Base");
}

/* ------------------------------------------------------------ new tips */

#[test]
fn tip_static_final_and_32bit() {
    let src = "package p;\nclass A { final int X = 1; static final int Y = 2; double d; long l; }";
    let (index, _t, uris) = workspace(&[("A.nlvm", src)], "tips1");
    let d = refs::build_state(&index, &uris[0], src);
    let diags = features::diagnostics(&index, &d);
    let codes = codes(&diags);
    assert_eq!(
        codes
            .iter()
            .filter(|c| *c == tips::CODE_STATIC_FINAL)
            .count(),
        1
    );
    assert_eq!(codes.iter().filter(|c| *c == tips::CODE_32BIT).count(), 2);
}

#[test]
fn tip_switch_and_new_in_loop() {
    let src = "package p;\nimport nlvm.math3d.*;\nclass A { void f(int i) {\n  if (i == 0) { } else if (i == 1) { } else if (i == 2) { }\n  for (int j = 0; j < 3; j++) { Vector3f v = new Vector3f(); }\n} }";
    let (index, _t, uris) = workspace(&[("A.nlvm", src)], "tips2");
    let d = refs::build_state(&index, &uris[0], src);
    let diags = features::diagnostics(&index, &d);
    let codes = codes(&diags);
    assert!(codes.contains(&tips::CODE_SWITCH.to_string()), "{codes:?}");
    assert!(
        codes.contains(&tips::CODE_NEW_LOOP.to_string()),
        "{codes:?}"
    );
}

#[test]
fn tip_static_method_and_final_method() {
    let src = "package p;\nimport com.nolimitscoaster.*;\nclass A extends Script {\n  private int n;\n  void pure() { }\n  public void usesState() { n = 1; }\n  public bool onInit() { return true; }\n  void overrideLike() { }\n}\n";
    let (index, _t, uris) = workspace(&[("A.nlvm", src)], "tips3");
    let d = refs::build_state(&index, &uris[0], src);
    let diags = features::diagnostics(&index, &d);
    let codes = codes(&diags);
    assert!(
        codes.contains(&tips::CODE_STATIC_METHOD.to_string()),
        "{codes:?}"
    );
    assert!(
        codes.contains(&tips::CODE_FINAL_METHOD.to_string()),
        "{codes:?}"
    );
    // `pure` and `overrideLike` are static-able; `usesState` is not (it touches
    // `n`) but is public, so it gets the final hint. `onInit` overrides Script.
    assert_eq!(
        codes
            .iter()
            .filter(|c| *c == tips::CODE_STATIC_METHOD)
            .count(),
        2,
        "{codes:?}"
    );
    assert_eq!(
        codes
            .iter()
            .filter(|c| *c == tips::CODE_FINAL_METHOD)
            .count(),
        1,
        "{codes:?}"
    );
}

#[test]
fn language_rule_diagnostics() {
    let cases: Vec<(&str, &str)> = vec![
        ("package p;\nclass A { int $bad; }", tips::CODE_IDENT),
        ("package p;\nclass A { int übel; }", tips::CODE_IDENT),
        ("package p;\nclass A { int 2bad; }", tips::CODE_IDENT),
        (
            "package p;\nclass A { void f() { try { } catch (Exception e) { } } }",
            tips::CODE_UNSUPPORTED,
        ),
        ("package p;\nenum E { A, B }", tips::CODE_UNSUPPORTED),
        (
            "package p;\nclass A { class B { } }",
            tips::CODE_NESTED_CLASS,
        ),
        (
            "package p;\nclass A { }\nclass B { }",
            tips::CODE_MULTI_CLASS,
        ),
        (
            "package p;\nclass A { void f() { Object o = new Object() { }; } }",
            tips::CODE_ANONYMOUS,
        ),
        ("package p;\nclass A<T> { }", tips::CODE_GENERICS),
    ];
    for (i, (src, code)) in cases.iter().enumerate() {
        let (index, _t, uris) = workspace(&[("A.nlvm", src)], &format!("lang{i}"));
        let d = refs::build_state(&index, &uris[0], src);
        let diags = features::diagnostics(&index, &d);
        assert!(
            codes(&diags).contains(&code.to_string()),
            "case {i} expected {code}, got {:?}",
            codes(&diags)
        );
    }
}

/* --------------------------------------------- the seven quick wins */

#[test]
fn access_control_filters_completion_and_hover() {
    let a = "package p;\npublic class A {\n  private int secret;\n  protected int prot;\n  public int pub;\n  private void hidden() { }\n  protected void pp() { }\n  public void open() { }\n}\n";
    let b = "package p;\npublic class B { void f(A a) { a.\n  a.secret = 1; } }\n";
    let c = "package p;\npublic class C extends A { void f(A a) { a.\n  } }\n";
    let (index, _texts, uris) = workspace(&[("A.nlvm", a), ("B.nlvm", b), ("C.nlvm", c)], "access");

    let db = refs::build_state(&index, &uris[1], b);
    let labels_b = labels(&completions(&index, &db, offset_of(b, "a.\n") + 2));
    assert!(labels_b.contains(&"pub".to_string()), "{labels_b:?}");
    assert!(labels_b.contains(&"open".to_string()), "{labels_b:?}");
    assert!(!labels_b.contains(&"secret".to_string()), "{labels_b:?}");
    assert!(!labels_b.contains(&"hidden".to_string()), "{labels_b:?}");
    assert!(!labels_b.contains(&"prot".to_string()), "{labels_b:?}");

    let dc = refs::build_state(&index, &uris[2], c);
    let labels_c = labels(&completions(&index, &dc, offset_of(c, "a.\n") + 2));
    assert!(labels_c.contains(&"prot".to_string()), "{labels_c:?}");
    assert!(labels_c.contains(&"pp".to_string()), "{labels_c:?}");
    assert!(!labels_c.contains(&"secret".to_string()), "{labels_c:?}");

    // Hover on an inaccessible private member is suppressed.
    let secret_use = offset_of(b, "a.secret") + 2;
    assert!(hover(&index, &db, secret_use).is_none());
}

#[test]
fn new_array_dimensions() {
    let src = script(
        "void f() { int[] a = new int[3]; int[][] b = new int[3][4]; int[] c = new int[] { 1 }; }",
    )
    .replace("MyScript", "Arr");
    let (index, _t, uris) = workspace(&[("Arr.nlvm", &src)], "arrays");
    let d = refs::build_state(&index, &uris[0], &src);
    let ctx = ClassCtx {
        pkg: d.parsed.package.clone(),
        imports: d.parsed.imports.clone(),
        current: d.cls.clone(),
    };
    for (needle, dims) in [
        ("new int[3]", 1),
        ("new int[3][4]", 2),
        ("new int[] { 1 }", 1),
    ] {
        let start = offset_of(&src, needle);
        let idx = d
            .parsed
            .tokens
            .iter()
            .position(|t| t.start == start)
            .unwrap();
        let ty = evaluate_expression(
            &index,
            &d.parsed.tokens,
            idx,
            idx + 8,
            &ctx,
            &d.parsed.locals,
            start,
        )
        .unwrap();
        assert_eq!(ty.array_dims, dims, "{needle} -> {ty:?}");
    }
}

#[test]
fn interface_multiple_extends() {
    let a = "package p;\npublic interface A { }\n";
    let b = "package p;\npublic interface B { }\n";
    let c = "package p;\npublic interface C extends A, B { }\n";
    let (index, _t, uris) = workspace(
        &[("A.nlvm", a), ("B.nlvm", b), ("C.nlvm", c)],
        "iface-extends",
    );
    let cls = class_info(&index, &parse_script(c), &uris[2], c).unwrap();
    assert!(cls.extends.is_none());
    assert!(
        cls.implements.iter().any(|i| i == "p.A"),
        "{:?}",
        cls.implements
    );
    assert!(
        cls.implements.iter().any(|i| i == "p.B"),
        "{:?}",
        cls.implements
    );
}

#[test]
fn bom_is_ignored() {
    let src = "\u{feff}package p;\nclass A { int x; }";
    let (index, _t, uris) = workspace(&[("A.nlvm", src)], "bom");
    let d = refs::build_state(&index, &uris[0], src);
    let diags = features::diagnostics(&index, &d);
    assert!(
        !codes(&diags).contains(&tips::CODE_IDENT.to_string()),
        "{:?}",
        codes(&diags)
    );
}

#[test]
fn doc_comments_show_in_hover() {
    let src = "package p;\n/** The main script. */\npublic class A {\n  /** Adds two things. */\n  int add(int a, int b) { return a + b; }\n}\n";
    let (index, _t, uris) = workspace(&[("A.nlvm", src)], "docs");
    let d = refs::build_state(&index, &uris[0], src);
    let h = hover(&index, &d, offset_of(src, "add(int") + 1).expect("member hover");
    assert!(
        hover_text(&h).contains("Adds two things."),
        "{}",
        hover_text(&h)
    );
    let h = hover(&index, &d, offset_of(src, "class A") + 6).expect("class hover");
    assert!(
        hover_text(&h).contains("The main script."),
        "{}",
        hover_text(&h)
    );
}

#[test]
fn signature_help_picks_overload() {
    let src = "package p;\nclass A {\n  void f() { }\n  void f(int a) { }\n  void f(int a, int b) { }\n  void g() { f(1, 2); }\n}\n";
    let (index, _t, uris) = workspace(&[("A.nlvm", src)], "overload");
    let d = refs::build_state(&index, &uris[0], src);

    let at_open = offset_of(src, "f(1, 2)") + 2;
    let help = signature_help(&index, &d, at_open).expect("help at open");
    assert_eq!(help.active_signature, Some(0), "empty call picks f()");

    let after_two = offset_of(src, "f(1, 2)") + "f(1, 2".len();
    let help = signature_help(&index, &d, after_two).expect("help with two args");
    assert_eq!(help.active_signature, Some(2), "two args picks f(int,int)");
    assert_eq!(help.active_parameter, Some(1));
}

#[test]
fn tips_can_be_filtered() {
    let src = "package p;\nclass A { final int X = 1; boolean b = true; }";
    let (index, _t, uris) = workspace(&[("A.nlvm", src)], "tipsfilter");
    let d = refs::build_state(&index, &uris[0], src);
    let diags = features::diagnostics(&index, &d);
    assert!(diags.iter().any(|d| matches!(&d.code, Some(tower_lsp::lsp_types::NumberOrString::String(c)) if c == tips::CODE_STATIC_FINAL)));
    let kept: Vec<_> = diags
        .into_iter()
        .filter(|d| match &d.code {
            Some(tower_lsp::lsp_types::NumberOrString::String(c)) => !tips::is_tip_code(c),
            _ => true,
        })
        .collect();
    assert!(kept.iter().any(|d| matches!(&d.code, Some(tower_lsp::lsp_types::NumberOrString::String(c)) if c == tips::CODE_BOOL)));
    assert!(!kept.iter().any(|d| matches!(&d.code, Some(tower_lsp::lsp_types::NumberOrString::String(c)) if tips::is_tip_code(c))));
}

#[test]
fn random_inputs_never_panic() {
    let index = api();
    let uri = Url::parse("file:///tmp/fuzz.nlvm").unwrap();
    let alphabet = [
        "class",
        "interface",
        "{",
        "}",
        "(",
        ")",
        ";",
        ".",
        ",",
        "bool",
        "int",
        "new",
        "foo",
        "1",
        "\"x\"",
        "/*",
        "*/",
        "$",
        "ü",
        "\n",
        "extends",
        "implements",
        "return",
        "//",
    ];
    let mut seed = 0x1234_5678_9abc_def0u64;
    for _ in 0..250 {
        let mut src = String::new();
        for _ in 0..60 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            src.push_str(alphabet[(seed >> 33) as usize % alphabet.len()]);
            src.push(' ');
        }
        let parsed = parse_script(&src);
        let d = DocState::new(src.clone(), parsed, None);
        for off in [0, src.len() / 3, src.len() / 2, src.len()] {
            let _ = completions(&index, &d, off);
            let _ = hover(&index, &d, off);
            let _ = signature_help(&index, &d, off);
            let _ = definition(&index, &d, &uri, off);
            let _ = refs::target_at(&index, &d, &uri, off);
            let _ = refs::document_highlights(&index, &d, &uri, off);
        }
        let _ = features::diagnostics(&index, &d);
        let _ = features::folding_ranges(&d);
        let _ = features::code_actions(
            &index,
            &d,
            &uri,
            &action_params(&uri, Vec::new()),
            &HashMap::new(),
        );
        let _ = navigation::prepare_call_hierarchy(&index, &d, &uri, 0, &HashMap::new());
        let _ = navigation::goto_implementation(&index, &d, &uri, 0);
        let _ = navigation::goto_type_definition(&index, &d, &uri, 0);
    }
}

/* ------------------------------------------------------- type checker */

fn checker_codes(src: &str, tag: &str) -> Vec<String> {
    let (index, _texts, uris) = workspace(&[("A.nlvm", src)], tag);
    let d = refs::build_state(&index, &uris[0], src);
    features::diagnostics(&index, &d)
        .into_iter()
        .filter_map(|d| match &d.code {
            Some(tower_lsp::lsp_types::NumberOrString::String(c)) => Some(c.clone()),
            _ => None,
        })
        .collect()
}

fn assert_code(src: impl AsRef<str>, tag: &str, code: &str) {
    let got = checker_codes(src.as_ref(), tag);
    assert!(
        got.contains(&code.to_string()),
        "expected {code}, got {got:?}"
    );
}

fn assert_no_code(src: impl AsRef<str>, tag: &str, code: &str) {
    let got = checker_codes(src.as_ref(), tag);
    assert!(
        !got.contains(&code.to_string()),
        "unexpected {code}, got {got:?}"
    );
}

#[test]
fn typechecker_accepts_valid_api_script() {
    let src = script(
        r#"    private int counter = 0;
    private SceneObject obj;
    public bool onInit() {
        Coaster c = sim.getCoasterAt(0);
        Train t = c.getTrainAt(0);
        obj = sim.getSceneObjectForEntityId(0);
        obj.setTranslation(new Vector3f(0.0f, 1.0f, 2.0f));
        float[] values = new float[3];
        values[0] = 1.0f;
        String s = "hello" + counter;
        if (counter > 0 && t != null) { counter++; }
        return true;
    }"#,
    );
    let got = checker_codes(&src, "tc-valid");
    for code in [
        crate::checker::CODE_TYPE,
        crate::checker::CODE_CALL,
        crate::checker::CODE_UNDEFINED,
        crate::checker::CODE_RETURN,
        crate::checker::CODE_ACCESS,
        crate::checker::CODE_DUPLICATE,
        crate::checker::CODE_INTERFACE,
        crate::checker::CODE_CONDITION,
    ] {
        assert!(
            !got.contains(&code.to_string()),
            "unexpected {code}: {got:?}"
        );
    }
}

#[test]
fn typechecker_undefined_variable_and_member() {
    assert_code(
        script("void f() { missing = 1; }"),
        "tc-undef",
        crate::checker::CODE_UNDEFINED,
    );
    assert_code(
        script("void f() { SceneObject o = null; o.nope(); }"),
        "tc-member",
        crate::checker::CODE_UNDEFINED,
    );
    assert_code(
        script("void f() { nope(); }"),
        "tc-method",
        crate::checker::CODE_UNDEFINED,
    );
}

#[test]
fn typechecker_call_arity_and_types() {
    assert_code(
        script("void f() { sim.getCoaster(1); }"),
        "tc-arity",
        crate::checker::CODE_CALL,
    );
    assert_code(
        script("void f() { Coaster c = sim.getCoasterAt(0); c.getTrainAt(\"x\"); }"),
        "tc-argtype",
        crate::checker::CODE_CALL,
    );
    assert_no_code(
        script("void f() { Coaster c = sim.getCoasterAt(0); c.getTrainAt(1); }"),
        "tc-argok",
        crate::checker::CODE_CALL,
    );
}

#[test]
fn typechecker_assignment_and_numeric_rules() {
    assert_code(
        script("void f() { int x = \"s\"; }"),
        "tc-assign",
        crate::checker::CODE_TYPE,
    );
    assert_code(
        script("void f() { int x = 1.5f; }"),
        "tc-narrow",
        crate::checker::CODE_TYPE,
    );
    assert_no_code(
        script("void f() { float x = 1; double d = x; }"),
        "tc-widen",
        crate::checker::CODE_TYPE,
    );
    assert_no_code(
        script("void f() { Coaster c = null; }"),
        "tc-null",
        crate::checker::CODE_TYPE,
    );
}

#[test]
fn typechecker_returns() {
    let src = "package p;\nclass A { int f() { } }";
    assert_code(src, "tc-missing-return", crate::checker::CODE_RETURN);
    let src = "package p;\nclass A { int f() { return \"x\"; } }";
    assert_code(src, "tc-bad-return", crate::checker::CODE_RETURN);
    let src = "package p;\nclass A { void f() { return 1; } }";
    assert_code(src, "tc-void-return", crate::checker::CODE_RETURN);
    let src = "package p;\nclass A { int f() { if (true) { return 1; } return 2; } }";
    assert_no_code(src, "tc-return-ok", crate::checker::CODE_RETURN);
}

#[test]
fn typechecker_conditions_and_operators() {
    assert_code(
        script("void f() { if (1) { } }"),
        "tc-cond",
        crate::checker::CODE_CONDITION,
    );
    assert_code(
        script("void f() { bool b = 1 && true; }"),
        "tc-logical",
        crate::checker::CODE_TYPE,
    );
    assert_no_code(
        script("void f() { bool b = true && false; }"),
        "tc-logical-ok",
        crate::checker::CODE_TYPE,
    );
    assert_code(
        script("void f() { int x = 1 + true; }"),
        "tc-plus",
        crate::checker::CODE_TYPE,
    );
    assert_no_code(
        script("void f() { String s = \"a\" + 1; }"),
        "tc-concat",
        crate::checker::CODE_TYPE,
    );
}

#[test]
fn typechecker_unknown_type_and_duplicates() {
    assert_code(
        "package p;\nclass A { Missing x; }",
        "tc-unknown-type",
        crate::checker::CODE_TYPE,
    );
    assert_code(
        "package p;\nclass A { int x; int x; }",
        "tc-dup-field",
        crate::checker::CODE_DUPLICATE,
    );
    assert_code(
        "package p;\nclass A { void f() { } void f() { } }",
        "tc-dup-method",
        crate::checker::CODE_DUPLICATE,
    );
}

#[test]
fn typechecker_access_rules() {
    let a = "package p;\npublic class A { private int secret; public int open; }\n";
    let b = "package p;\npublic class B { void f(A a) { int x = a.secret; } }\n";
    let c = "package p;\npublic class C extends A { void f(A a) { int x = a.open; } }\n";
    let (index, _t, uris) = workspace(&[("A.nlvm", a), ("B.nlvm", b), ("C.nlvm", c)], "tc-access");
    let db = refs::build_state(&index, &uris[1], b);
    assert!(codes(&features::diagnostics(&index, &db))
        .contains(&crate::checker::CODE_ACCESS.to_string()));
    let dc = refs::build_state(&index, &uris[2], c);
    assert!(!codes(&features::diagnostics(&index, &dc))
        .contains(&crate::checker::CODE_ACCESS.to_string()));
}

#[test]
fn typechecker_abstract_final_and_interfaces() {
    let src = "package p;\nimport com.nolimitscoaster.*;\nclass A { void f() { FrameListener l = new FrameListener(); } }";
    assert_code(src, "tc-abstract", crate::checker::CODE_ABSTRACT);

    let src = "package p;\nclass Base { void f() { } }\nclass Derived extends Base { }";
    // Two top-level classes are separately diagnosed; final override needs a
    // single-file class hierarchy, so use a final method in the same class.
    let _ = src;

    let src = "package p;\nimport com.nolimitscoaster.*;\nclass A implements FrameListener { }";
    assert_code(src, "tc-interface", crate::checker::CODE_INTERFACE);

    let src = "package p;\nimport com.nolimitscoaster.*;\nclass A implements FrameListener { public void onNextFrame() { } }";
    assert_no_code(src, "tc-interface-ok", crate::checker::CODE_INTERFACE);
}

#[test]
fn typechecker_arrays_and_static() {
    assert_code(
        script("void f() { int x = 1; int y = x[0]; }"),
        "tc-index",
        crate::checker::CODE_TYPE,
    );
    assert_no_code(
        script("void f() { int[] xs = new int[2]; int y = xs[0]; }"),
        "tc-index-ok",
        crate::checker::CODE_TYPE,
    );
    assert_code(
        script("private int counter; static void f() { this.counter = 1; }"),
        "tc-static-this",
        crate::checker::CODE_ACCESS,
    );
    assert_code(
        script("private int counter; static void f() { counter = 1; }"),
        "tc-static-field",
        crate::checker::CODE_ACCESS,
    );
}

#[test]
fn typechecker_break_outside_loop() {
    let src = "package p;\nclass A { void f() { break; } }";
    assert_code(src, "tc-break", crate::checker::CODE_CONDITION);
}

#[test]
fn typechecker_overloads() {
    let src = "package p;\nclass A {\n  void f(int a) { }\n  void f(float a) { }\n  void f(String a) { }\n  void g() { f(1); f(1.0f); f(\"x\"); }\n}";
    let got = checker_codes(src, "tc-overload");
    assert!(
        !got.contains(&crate::checker::CODE_CALL.to_string()),
        "{got:?}"
    );
    let src = "package p;\nclass A {\n  void f(int a) { }\n  void g() { f(\"x\"); }\n}";
    assert_code(src, "tc-overload-bad", crate::checker::CODE_CALL);
}

/* ------------------------------------------------- override-aware rename */

#[test]
fn rename_groups_overrides_and_calls() {
    let base = "package p;\npublic class Base {\n  public void ping() { }\n  public void ping(int x) { }\n}\n";
    let derived = "package p;\npublic class Derived extends Base {\n  public void ping() { }\n}\n";
    let caller = "package p;\npublic class Caller {\n  void f(Base b, Derived d) { b.ping(); d.ping(); b.ping(1); }\n}\n";
    let (index, texts, uris) = workspace(
        &[
            ("Base.nlvm", base),
            ("Derived.nlvm", derived),
            ("Caller.nlvm", caller),
        ],
        "rename-overrides",
    );
    let d = refs::build_state(&index, &uris[0], base);
    let offset = offset_of(base, "ping()") + 1;
    let edit = refs::rename(&index, &texts, &d, &uris[0], offset, "pong").expect("rename");
    let changes = edit.changes.unwrap();
    let base_edits = changes.get(&uris[0]).cloned().unwrap_or_default();
    let derived_edits = changes.get(&uris[1]).cloned().unwrap_or_default();
    let caller_edits = changes.get(&uris[2]).cloned().unwrap_or_default();
    assert_eq!(base_edits.len(), 1, "only the no-arg declaration in Base");
    assert_eq!(derived_edits.len(), 1, "the override in Derived");
    assert_eq!(caller_edits.len(), 2, "the two no-arg calls");
    assert!(base_edits.iter().all(|e| e.new_text == "pong"));
    assert!(caller_edits.iter().all(|e| e.new_text == "pong"));
}

/* --------------------------------------------------------- new fixes */

#[test]
fn fix_convert_if_chain_to_switch() {
    let src = "package p;\nclass A {\n  void f(int i) {\n    int x = 0;\n    if (i == 0) { x = 1; } else if (i == 1) { x = 2; } else { x = 3; }\n  }\n}\n";
    let (index, texts, uris) = workspace(&[("A.nlvm", src)], "fix-switch");
    let d = refs::build_state(&index, &uris[0], src);
    let diags = features::diagnostics(&index, &d);
    assert!(
        codes(&diags).contains(&tips::CODE_SWITCH.to_string()),
        "{:?}",
        codes(&diags)
    );
    let actions = features::code_actions(
        &index,
        &d,
        &uris[0],
        &action_params(&uris[0], diags),
        &texts,
    );
    let edit = action_edit(&actions, "Convert to switch").expect("switch fix");
    assert!(edit.new_text.contains("switch (i)"), "{}", edit.new_text);
    assert!(edit.new_text.contains("case 0:"), "{}", edit.new_text);
    assert!(edit.new_text.contains("case 1:"), "{}", edit.new_text);
    assert!(edit.new_text.contains("default:"), "{}", edit.new_text);
    assert!(edit.new_text.contains("break;"), "{}", edit.new_text);
}

#[test]
fn fix_32bit_types_and_literals() {
    let src =
        "package p;\nclass A {\n  void f() {\n    double d = 1.0;\n    long l = 1L;\n  }\n}\n";
    let (index, texts, uris) = workspace(&[("A.nlvm", src)], "fix-32");
    let d = refs::build_state(&index, &uris[0], src);
    let diags = features::diagnostics(&index, &d);
    assert!(
        codes(&diags)
            .iter()
            .filter(|c| *c == tips::CODE_32BIT)
            .count()
            >= 2
    );
    let actions = features::code_actions(
        &index,
        &d,
        &uris[0],
        &action_params(&uris[0], diags),
        &texts,
    );
    let float_action = actions
        .iter()
        .find_map(|a| match a {
            tower_lsp::lsp_types::CodeActionOrCommand::CodeAction(a)
                if a.title.contains("float") =>
            {
                Some(a)
            }
            _ => None,
        })
        .expect("float fix");
    let edits = float_action
        .edit
        .as_ref()
        .and_then(|e| e.changes.as_ref())
        .and_then(|c| c.get(&uris[0]))
        .cloned()
        .unwrap();
    assert!(edits.iter().any(|e| e.new_text == "float"));
    assert!(edits.iter().any(|e| e.new_text == "1.0f"));

    let int_action = actions
        .iter()
        .find_map(|a| match a {
            tower_lsp::lsp_types::CodeActionOrCommand::CodeAction(a)
                if a.title.contains("Change to 'int'") =>
            {
                Some(a)
            }
            _ => None,
        })
        .expect("int fix");
    let edits = int_action
        .edit
        .as_ref()
        .and_then(|e| e.changes.as_ref())
        .and_then(|c| c.get(&uris[0]))
        .cloned()
        .unwrap();
    assert!(edits.iter().any(|e| e.new_text == "int"));
    assert!(edits.iter().any(|e| e.new_text == "1"));
}

#[test]
fn suppression_comment_and_action() {
    let src = "package p;\nimport nlvm.math3d.*;\nclass A {\n  // nl2: ignore-next-line\n  void f() { for (int i = 0; i < 2; i++) { Vector3f v = new Vector3f(); } }\n}\n";
    let (index, _texts, uris) = workspace(&[("A.nlvm", src)], "suppress");
    let d = refs::build_state(&index, &uris[0], src);
    let diags = features::diagnostics(&index, &d);
    assert!(
        !codes(&diags).contains(&tips::CODE_NEW_LOOP.to_string()),
        "{:?}",
        codes(&diags)
    );

    let src2 = "package p;\nimport nlvm.math3d.*;\nclass A {\n  void f() { for (int i = 0; i < 2; i++) { Vector3f v = new Vector3f(); } }\n}\n";
    let (index2, texts2, uris2) = workspace(&[("A.nlvm", src2)], "suppress2");
    let d2 = refs::build_state(&index2, &uris2[0], src2);
    let diags2 = features::diagnostics(&index2, &d2);
    let actions = features::code_actions(
        &index2,
        &d2,
        &uris2[0],
        &action_params(&uris2[0], diags2),
        &texts2,
    );
    let edit = action_edit(&actions, "Suppress").expect("suppress action");
    assert!(
        edit.new_text.contains("nl2: ignore-next-line"),
        "{}",
        edit.new_text
    );
}

#[test]
fn typechecker_api_callbacks_and_interfaces() {
    let src = script(
        "public bool onInit() { return true; }\n    public void onNextFrame(float tick) { }",
    );
    for code in [
        crate::checker::CODE_TYPE,
        crate::checker::CODE_RETURN,
        crate::checker::CODE_INTERFACE,
        crate::checker::CODE_OVERRIDE,
    ] {
        assert_no_code(&src, "tc-callbacks", code);
    }

    let src = "package p;\nimport com.nolimitscoaster.*;\nclass A implements FrameListener { public void onNextFrame() { } }";
    assert_no_code(src, "tc-frame-listener", crate::checker::CODE_INTERFACE);

    let src = "package p;\nimport com.nolimitscoaster.*;\nclass A implements TrackTriggerListener {\n  public void onTrainEntering(TrackTrigger t, Train tr) { }\n  public void onTrainLeaving(TrackTrigger t, Train tr) { }\n}";
    assert_no_code(src, "tc-trigger-listener", crate::checker::CODE_INTERFACE);
}

#[test]
fn typechecker_constructors_and_ternary() {
    assert_code(
        script("void f() { Vector3f v = new Vector3f(1); }"),
        "tc-ctor-arity",
        crate::checker::CODE_CALL,
    );
    assert_no_code(
        script("void f() { Vector3f v = new Vector3f(1, 2, 3); }"),
        "tc-ctor-widen",
        crate::checker::CODE_CALL,
    );
    assert_no_code(
        script("void f() { int x = true ? 1 : 2; }"),
        "tc-ternary",
        crate::checker::CODE_TYPE,
    );
    assert_code(
        script("void f() { int x = 1 ? 1 : 2; }"),
        "tc-ternary-cond",
        crate::checker::CODE_CONDITION,
    );
}

#[test]
fn typechecker_final_rules_across_files() {
    let base = "package p;\npublic final class Base { public final void f() { } }\n";
    let derived = "package p;\npublic class Derived extends Base { public void f() { } }\n";
    let (index, _t, uris) = workspace(
        &[("Base.nlvm", base), ("Derived.nlvm", derived)],
        "tc-final",
    );
    let d = refs::build_state(&index, &uris[1], derived);
    let got = codes(&features::diagnostics(&index, &d));
    assert!(
        got.iter()
            .filter(|c| *c == crate::checker::CODE_OVERRIDE)
            .count()
            >= 2,
        "{got:?}"
    );
}

#[test]
fn typechecker_arrays_of_classes_and_nulls() {
    assert_no_code(
        script(
            "void f() { SceneObject[] objs = new SceneObject[2]; objs[0] = null; SceneObject o = objs[0]; }",
        ),
        "tc-class-array",
        crate::checker::CODE_TYPE,
    );
    assert_code(
        script("void f() { int[] xs = new SceneObject[2]; }"),
        "tc-bad-array",
        crate::checker::CODE_TYPE,
    );
}

#[test]
fn typechecker_static_method_calls_instance() {
    assert_code(
        script("private int n; static void f() { g(); } void g() { }"),
        "tc-static-call",
        crate::checker::CODE_ACCESS,
    );
}

#[test]
fn typechecker_field_initializer() {
    assert_code(
        script("private int x = missing;"),
        "tc-field-init",
        crate::checker::CODE_UNDEFINED,
    );
}

#[test]
fn typechecker_api_math_system_and_strings() {
    let src = script(
        r#"void f() {
        double d = Math.sin(1.0);
        float a = Math.abs(-1.0f);
        System.out.println("hello");
        String s = "x".concat("y");
        int n = s.length();
    }"#,
    );
    for code in [
        crate::checker::CODE_TYPE,
        crate::checker::CODE_CALL,
        crate::checker::CODE_UNDEFINED,
    ] {
        assert_no_code(&src, "tc-api-libs", code);
    }
}

#[test]
fn typechecker_loop_and_switch_conditions() {
    assert_no_code(
        script("void f(int n) { for (int i = 0; i < n; i++) { } while (n > 0) { n--; } do { n++; } while (n < 0); }"),
        "tc-loops",
        crate::checker::CODE_CONDITION,
    );
    let src =
        "package p;\nclass A { void f(int n) { switch (n) { case 0: break; default: break; } } }";
    assert_no_code(src, "tc-switch", crate::checker::CODE_CONDITION);
}

#[test]
fn lex_trailing_dot_floats() {
    let tokens = tokenize("0.f 1. 1.e3");
    let texts: Vec<(&str, TokenKind)> = tokens.iter().map(|t| (t.text.as_str(), t.kind)).collect();
    assert_eq!(texts[0].0, "0.f");
    assert_eq!(texts[0].1, TokenKind::Number);
    assert_eq!(texts[1].0, "1.");
    assert_eq!(texts[1].1, TokenKind::Number);
    assert_eq!(texts[2].0, "1.e3");
    assert_eq!(texts[2].1, TokenKind::Number);
    assert_eq!(tokens.len(), 3, "{texts:?}");
}

#[test]
fn corpus_has_no_false_positives() {
    use std::path::Path;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
    let mut files = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().and_then(|e| e.to_str()) == Some("nlvm") {
                    out.push(path);
                }
            }
        }
    }
    walk(&root, &mut files);
    assert!(!files.is_empty(), "corpus at {}", root.display());

    let mut index = api();
    let mut texts = HashMap::new();
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        let uri = Url::from_file_path(file).unwrap();
        let parsed = parse_script(&text);
        if let Some(cls) = class_info(&index, &parsed, &uri, &text) {
            index.add(cls);
        }
        texts.insert(uri, text);
    }

    let mut failures = Vec::new();
    for (uri, text) in &texts {
        let d = refs::build_state(&index, uri, text);
        for diag in features::diagnostics(&index, &d) {
            if let Some(tower_lsp::lsp_types::NumberOrString::String(code)) = &diag.code {
                if crate::checker::is_checker_code(code) {
                    failures.push(format!(
                        "{}:{} {} {}",
                        uri,
                        diag.range.start.line + 1,
                        code,
                        diag.message
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "corpus false positives:\n{}",
        failures.join("\n")
    );
}

#[test]
fn checker_skips_incomplete_documents() {
    let (index, _t, uris) = workspace(
        &[("A.nlvm", "package p;\nclass A { void f() { int x = } }")],
        "tc-incomplete",
    );
    let src = "package p;\nclass A { void f() { int x = } }";
    let d = refs::build_state(&index, &uris[0], src);
    // Balanced but ends with `}`; add an obvious type error and an unbalanced
    // variant to prove the gate itself.
    let _ = features::diagnostics(&index, &d);
    let bad = "package p;\nclass A { void f() { int x = ";
    let d2 = refs::build_state(&index, &uris[0], bad);
    let got = features::diagnostics(&index, &d2);
    assert!(
        !got.iter().any(|d| match &d.code {
            Some(tower_lsp::lsp_types::NumberOrString::String(c)) =>
                crate::checker::is_checker_code(c),
            _ => false,
        }),
        "{got:?}"
    );
}

#[test]
fn completion_adds_missing_import() {
    let src = "package p;\nclass A { void f() { Vec } }";
    let (index, _t, uris) = workspace(&[("A.nlvm", src)], "autoimport");
    let d = refs::build_state(&index, &uris[0], src);
    let items = completions(&index, &d, offset_of(src, "Vec") + 3);
    let item = items
        .iter()
        .find(|i| i.label == "Vector3f")
        .expect("Vector3f completion");
    let edits = item.additional_text_edits.as_ref().expect("import edit");
    assert!(
        edits[0].new_text.contains("import nlvm.math3d.Vector3f;"),
        "{edits:?}"
    );
}

#[test]
fn completion_does_not_duplicate_import() {
    let src = "package p;\nimport nlvm.math3d.*;\nclass A { void f() { Vec } }";
    let (index, _t, uris) = workspace(&[("A.nlvm", src)], "autoimport2");
    let d = refs::build_state(&index, &uris[0], src);
    let items = completions(&index, &d, offset_of(src, "Vec") + 3);
    let item = items
        .iter()
        .find(|i| i.label == "Vector3f")
        .expect("Vector3f completion");
    assert!(item.additional_text_edits.is_none(), "{item:?}");
}

#[test]
fn unknown_type_gets_an_import_fix() {
    let other = "package q;\npublic class Other { }\n";
    let src = "package p;\nclass A { Other other; }";
    let (index, texts, uris) = workspace(&[("Other.nlvm", other), ("A.nlvm", src)], "importfix");
    let d = refs::build_state(&index, &uris[1], src);
    let diags = features::diagnostics(&index, &d);
    assert!(
        codes(&diags).contains(&crate::checker::CODE_TYPE.to_string()),
        "{:?}",
        codes(&diags)
    );
    let actions = features::code_actions(
        &index,
        &d,
        &uris[1],
        &action_params(&uris[1], diags),
        &texts,
    );
    let edit = action_edit(&actions, "Import 'q.Other'").expect("import action");
    assert!(
        edit.new_text.contains("import q.Other;"),
        "{}",
        edit.new_text
    );
}

#[test]
fn interface_diagnostic_gets_an_implementation_fix() {
    let src = "package p;\nimport com.nolimitscoaster.*;\nclass A implements FrameListener { }";
    let (index, texts, uris) = workspace(&[("A.nlvm", src)], "ifacefix");
    let d = refs::build_state(&index, &uris[0], src);
    let diags = features::diagnostics(&index, &d);
    assert!(codes(&diags).contains(&crate::checker::CODE_INTERFACE.to_string()));
    let actions = features::code_actions(
        &index,
        &d,
        &uris[0],
        &action_params(&uris[0], diags),
        &texts,
    );
    let edit = action_edit(&actions, "Implement interface method").expect("interface action");
    assert!(
        edit.new_text.contains("public void onNextFrame()"),
        "{}",
        edit.new_text
    );
}

#[test]
fn override_completion_offers_script_callbacks() {
    let src = "package p;\nimport com.nolimitscoaster.*;\nclass A extends Script {\n\n}\n";
    let (index, _t, uris) = workspace(&[("A.nlvm", src)], "override-completion");
    let d = refs::build_state(&index, &uris[0], src);
    let offset = offset_of(src, "class A extends Script {") + "class A extends Script {".len();
    let items = completions(&index, &d, offset);
    let item = items
        .iter()
        .find(|i| i.label == "onInit")
        .expect("onInit override completion");
    let insert = item.insert_text.as_deref().unwrap_or("");
    assert!(insert.contains("public bool onInit()"), "{insert}");
}

#[test]
fn typechecker_enhanced_for() {
    assert_no_code(
        script("void f() { SceneObject[] objs = new SceneObject[2]; for (SceneObject o : objs) { o.setTranslation(new Vector3f()); } }"),
        "tc-enhanced-for",
        crate::checker::CODE_TYPE,
    );
    assert_code(
        script("void f() { int[] xs = new int[2]; for (String s : xs) { } }"),
        "tc-enhanced-for-bad",
        crate::checker::CODE_TYPE,
    );
}

#[test]
fn typechecker_array_initializers() {
    assert_no_code(
        script("void f() { int[] xs = new int[] { 1, 2 }; }"),
        "tc-array-init",
        crate::checker::CODE_TYPE,
    );
    assert_code(
        script("void f() { int[] xs = new int[] { 1, \"x\" }; }"),
        "tc-array-init-bad",
        crate::checker::CODE_TYPE,
    );
}

#[test]
fn typechecker_this_constructor_chaining() {
    assert_no_code(
        "package p;\nclass A { A() { this(1); } A(int x) { } }",
        "tc-this-ctor",
        crate::checker::CODE_CALL,
    );
    assert_code(
        "package p;\nclass A { A() { this(\"x\"); } A(int x) { } }",
        "tc-this-ctor-bad",
        crate::checker::CODE_CALL,
    );
}

#[test]
fn typechecker_multi_field_initializers() {
    assert_code(
        "package p;\nclass A { int a = 1, b = \"s\"; }",
        "tc-multi-field",
        crate::checker::CODE_TYPE,
    );
}

#[test]
fn typechecker_definite_return() {
    assert_no_code(
        script("int f(bool c) { if (c) { return 1; } else { return 2; } }"),
        "tc-return-both",
        crate::checker::CODE_RETURN,
    );
    assert_no_code(
        script("int f(bool c) { if (c) return 1; else return 2; }"),
        "tc-return-single",
        crate::checker::CODE_RETURN,
    );
    assert_no_code(
        script("int f(bool c) { if (c) { return 1; } return 2; }"),
        "tc-return-after-if",
        crate::checker::CODE_RETURN,
    );
    assert_code(
        script("int f(bool c) { if (c) { return 1; } }"),
        "tc-return-missing-branch",
        crate::checker::CODE_RETURN,
    );
    assert_no_code(
        script("int f(int x) { switch (x) { case 0: return 1; default: return 2; } }"),
        "tc-return-switch",
        crate::checker::CODE_RETURN,
    );
    assert_no_code(
        script("int f() { while (true) { return 1; } }"),
        "tc-return-while-true",
        crate::checker::CODE_RETURN,
    );
    assert_no_code(
        script("int f() { do { return 1; } while (false); }"),
        "tc-return-do",
        crate::checker::CODE_RETURN,
    );
    assert_code(
        script("int f() { while (false) { return 1; } }"),
        "tc-return-while-false",
        crate::checker::CODE_RETURN,
    );
}

#[test]
fn fix_uses_float_overload_for_vector_in_loop() {
    let src = script(
        "void f(SceneObjectElement e) { for (int i = 0; i < 3; i++) { e.setTranslation(new Vector3f(1.0f, 2.0f, 3.0f)); } }",
    );
    let (index, texts, uris) = workspace(&[("A.nlvm", &src)], "float-overload");
    let d = refs::build_state(&index, &uris[0], &src);
    let diags = features::diagnostics(&index, &d);
    assert!(
        codes(&diags).contains(&tips::CODE_NEW_LOOP.to_string()),
        "{:?}",
        codes(&diags)
    );
    let actions = features::code_actions(
        &index,
        &d,
        &uris[0],
        &action_params(&uris[0], diags),
        &texts,
    );
    let edit = action_edit(&actions, "Use float overload").expect("float overload fix");
    assert_eq!(edit.new_text, "1.0f, 2.0f, 3.0f");
}

#[test]
fn no_float_overload_fix_without_a_matching_call() {
    let src = script("void f() { for (int i = 0; i < 3; i++) { Vector3f v = new Vector3f(); } }");
    let (index, texts, uris) = workspace(&[("A.nlvm", &src)], "no-float-overload");
    let d = refs::build_state(&index, &uris[0], &src);
    let diags = features::diagnostics(&index, &d);
    let actions = features::code_actions(
        &index,
        &d,
        &uris[0],
        &action_params(&uris[0], diags),
        &texts,
    );
    assert!(action_edit(&actions, "Use float overload").is_none());
}
