//! Turn a parsed file into a ClassInfo that the index can serve.

use tower_lsp::lsp_types::Url;

use crate::api::{ApiIndex, ClassInfo, MemberInfo};
use crate::parser::ParsedScript;
use crate::textutil::LineIndex;

fn resolve_name(
    api: &ApiIndex,
    raw: Option<&str>,
    pkg: &str,
    imports: &[String],
) -> Option<String> {
    raw.map(|name| {
        api.resolve_class(name, pkg, imports)
            .map(|c| c.fqn)
            .unwrap_or_else(|| name.to_string())
    })
}

pub fn class_info(
    api: &ApiIndex,
    parsed: &ParsedScript,
    uri: &Url,
    text: &str,
) -> Option<ClassInfo> {
    let name = parsed.name.clone()?;
    let lines = LineIndex::new(text);

    let fields: Vec<MemberInfo> = parsed
        .fields
        .iter()
        .map(|f| MemberInfo {
            kind: "field".into(),
            name: f.name.clone(),
            ty: Some(f.ty.clone()),
            modifiers: f.modifiers.clone(),
            params: Vec::new(),
            description: f.doc.clone(),
            pos: Some(lines.position(text, f.start)),
            ..Default::default()
        })
        .collect();

    let methods: Vec<MemberInfo> = parsed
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
            description: m.doc.clone(),
            pos: Some(lines.position(text, m.start)),
            ..Default::default()
        })
        .collect();

    let constructors: Vec<MemberInfo> = parsed
        .constructors
        .iter()
        .map(|c| MemberInfo {
            kind: "constructor".into(),
            name: c.name.clone(),
            ty: None,
            modifiers: c.modifiers.clone(),
            params: c
                .params
                .iter()
                .map(|p| crate::api::ParamInfo {
                    ty: p.ty.clone(),
                    name: p.name.clone(),
                    description: String::new(),
                })
                .collect(),
            description: c.doc.clone(),
            pos: Some(lines.position(text, c.start)),
            ..Default::default()
        })
        .collect();

    let fqn = if parsed.package.is_empty() {
        name.clone()
    } else {
        format!("{}.{}", parsed.package, name)
    };

    let is_interface = parsed.kind.as_deref() == Some("interface");
    let extends = if is_interface {
        None
    } else {
        resolve_name(
            api,
            parsed.extends_raw.as_deref(),
            &parsed.package,
            &parsed.imports,
        )
    };
    let super_names: Vec<&String> = if is_interface {
        parsed
            .extends_raw_list
            .iter()
            .chain(parsed.implements_raw.iter())
            .collect()
    } else {
        parsed.implements_raw.iter().collect()
    };

    Some(ClassInfo {
        name,
        fqn,
        package: parsed.package.clone(),
        kind: parsed.kind.clone().unwrap_or_else(|| "class".into()),
        modifiers: parsed.modifiers.clone(),
        extends,
        implements: super_names
            .into_iter()
            .filter_map(|n| resolve_name(api, Some(n), &parsed.package, &parsed.imports))
            .collect(),
        description: parsed.doc.clone(),
        url: None,
        fields,
        constructors,
        methods,
        imports: parsed.imports.clone(),
        uri: Some(uri.clone()),
        pos: Some(lines.position(text, parsed.decl_start)),
        stub_uri: None,
        decl_line: None,
    })
}
