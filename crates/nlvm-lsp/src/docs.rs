//! Markdown docs and the generated API stub sources.

use std::fs;
use std::path::{Path, PathBuf};

use tower_lsp::lsp_types::Url;

use crate::api::{ApiIndex, ClassInfo, MemberInfo};

pub fn member_markdown(member: &MemberInfo, declaring: Option<&ClassInfo>) -> String {
    let mut parts = vec![format!("```nlvm\n{}\n```", member.signature())];

    if !member.description.is_empty() {
        parts.push(member.description.clone());
    }

    let documented: Vec<&crate::api::ParamInfo> = member
        .params
        .iter()
        .filter(|p| !p.description.is_empty())
        .collect();
    if !documented.is_empty() {
        let lines = documented
            .iter()
            .map(|p| {
                let label = if p.name.is_empty() { &p.ty } else { &p.name };
                format!("- `{}` — {}", label, p.description)
            })
            .collect::<Vec<_>>()
            .join("\n");
        parts.push(format!("**Parameters**\n{}", lines));
    }

    if let Some(ret) = &member.returns {
        parts.push(format!("**Returns** — {}", ret));
    }

    let mut footer: Vec<String> = Vec::new();
    if let Some(since) = &member.since {
        footer.push(format!("*Since {}*", since));
    }
    if let Some(decl) = declaring {
        if let Some(url) = &decl.url {
            footer.push(format!("[{} reference]({})", decl.name, url));
        }
    }
    if !footer.is_empty() {
        parts.push(footer.join(" · "));
    }

    parts.join("\n\n")
}

pub fn class_markdown(cls: &ClassInfo) -> String {
    let kind = if cls.kind == "interface" {
        "interface"
    } else {
        "class"
    };
    let mut head: Vec<String> = cls.modifiers.clone();
    head.push(kind.to_string());
    head.push(cls.name.clone());
    if let Some(parent) = &cls.extends {
        head.push(format!("extends {}", parent));
    }
    if !cls.implements.is_empty() {
        head.push(format!("implements {}", cls.implements.join(", ")));
    }

    let mut parts = vec![format!("```nlvm\n{}\n```", head.join(" "))];
    if !cls.description.is_empty() {
        parts.push(cls.description.clone());
    }

    let mut counts: Vec<String> = Vec::new();
    if !cls.fields.is_empty() {
        counts.push(format!("{} fields", cls.fields.len()));
    }
    if !cls.methods.is_empty() {
        counts.push(format!("{} methods", cls.methods.len()));
    }
    if !counts.is_empty() {
        parts.push(counts.join(", "));
    }
    if let Some(url) = &cls.url {
        parts.push(format!("[API reference]({})", url));
    }
    parts.join("\n\n")
}

/* ------------------------------------------------------------------ stubs */

fn doc_block(text: &str, indent: &str, out: &mut Vec<String>) {
    if text.trim().is_empty() {
        return;
    }
    out.push(format!("{}/**", indent));
    for line in text.replace("\r\n", "\n").lines() {
        out.push(format!("{} * {}", indent, line).trim_end().to_string());
    }
    out.push(format!("{} */", indent));
}

fn default_return(ty: Option<&str>) -> &'static str {
    match ty {
        Some("bool") => "return false;",
        Some("void") | None => "",
        Some("byte") | Some("short") | Some("int") | Some("long") | Some("char")
        | Some("float") | Some("double") => "return 0;",
        _ => "return null;",
    }
}

fn stub_source(cls: &mut ClassInfo) -> (String, u32) {
    let mut lines: Vec<String> = Vec::new();
    lines.push("// Generated from the NoLimits 2 scripting API reference.".into());
    lines.push("// Kept only so go-to-definition and hovers can open documentation.".into());
    lines.push(String::new());
    if !cls.package.is_empty() {
        lines.push(format!("package {};", cls.package));
        lines.push(String::new());
    }

    let mut docs: Vec<String> = Vec::new();
    if !cls.description.is_empty() {
        docs.push(cls.description.clone());
    }
    if let Some(url) = &cls.url {
        docs.push(format!("Reference: {}", url));
    }
    doc_block(&docs.join("\n\n"), "", &mut lines);

    let kind = if cls.kind == "interface" {
        "interface"
    } else {
        "class"
    };
    let mut header: Vec<String> = if cls.modifiers.is_empty() {
        vec!["public".into()]
    } else {
        cls.modifiers.clone()
    };
    header.push(kind.into());
    header.push(cls.name.clone());
    if let Some(parent) = &cls.extends {
        header.push(format!("extends {}", parent));
    }
    if !cls.implements.is_empty() {
        header.push(format!("implements {}", cls.implements.join(", ")));
    }
    let decl_line = (lines.len() + 1) as u32;
    lines.push(format!("{} {{", header.join(" ")));

    for field in &mut cls.fields {
        lines.push(String::new());
        doc_block(&field.description, "  ", &mut lines);
        field.line = Some((lines.len() + 1) as u32);
        lines.push(format!("  {};", field.signature()));
    }

    for ctor in &mut cls.constructors {
        lines.push(String::new());
        doc_block(&ctor.description, "  ", &mut lines);
        ctor.line = Some((lines.len() + 1) as u32);
        let params = ctor
            .params
            .iter()
            .map(|p| p.ty.clone())
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!(
            "  {} {}({}) {{",
            ctor.modifiers.join(" "),
            ctor.name,
            params
        ));
        lines.push("  }".into());
    }

    for method in &mut cls.methods {
        lines.push(String::new());
        doc_block(&method.description, "  ", &mut lines);
        method.line = Some((lines.len() + 1) as u32);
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
        let mods = if method.modifiers.is_empty() {
            String::new()
        } else {
            format!("{} ", method.modifiers.join(" "))
        };
        let ret = method.ty.clone().unwrap_or_else(|| "void".into());
        if cls.kind == "interface" || method.modifiers.iter().any(|m| m == "abstract") {
            lines.push(format!("  {}{} {}({});", mods, ret, method.name, params));
        } else {
            lines.push(format!("  {}{} {}({}) {{", mods, ret, method.name, params));
            let body = default_return(method.ty.as_deref());
            if !body.is_empty() {
                lines.push(format!("    {}", body));
            }
            lines.push("  }".into());
        }
    }

    lines.push("}".into());
    lines.push(String::new());
    (lines.join("\n"), decl_line)
}

pub fn write_api_stubs(index: &mut ApiIndex, directory: &Path) -> std::io::Result<usize> {
    fs::create_dir_all(directory)?;
    let fqns: Vec<String> = index
        .all()
        .filter(|c| c.uri.is_none())
        .map(|c| c.fqn.clone())
        .collect();

    let mut written = 0;
    for fqn in fqns {
        let mut cls = match index.by_fqn(&fqn) {
            Some(c) => c.clone(),
            None => continue,
        };
        let (text, decl_line) = stub_source(&mut cls);
        let mut file: PathBuf = directory.to_path_buf();
        for part in cls.package.split('.').filter(|p| !p.is_empty()) {
            file.push(part);
        }
        fs::create_dir_all(&file)?;
        file.push(format!("{}.nlvm", cls.name));
        fs::write(&file, text)?;
        if let Ok(url) = Url::from_file_path(&file) {
            cls.stub_uri = Some(url);
        }
        cls.decl_line = Some(decl_line);
        index.insert_replacing(cls);
        written += 1;
    }
    Ok(written)
}
