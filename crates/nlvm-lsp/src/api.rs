//! The generated NoLimits 2 scripting API model.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use tower_lsp::lsp_types::Position;

pub const PRIMITIVES: &[&str] = &[
    "bool", "byte", "short", "int", "long", "char", "float", "double", "void",
];

pub fn is_primitive(name: &str) -> bool {
    PRIMITIVES.contains(&name)
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ParamInfo {
    #[serde(rename = "type", default)]
    pub ty: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct MemberInfo {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type", default)]
    pub ty: Option<String>,
    #[serde(default)]
    pub modifiers: Vec<String>,
    #[serde(default)]
    pub params: Vec<ParamInfo>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub returns: Option<String>,
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(skip)]
    pub pos: Option<Position>,
}

impl MemberInfo {
    pub fn is_static(&self) -> bool {
        self.modifiers.iter().any(|m| m == "static")
    }

    pub fn is_field(&self) -> bool {
        self.kind == "field"
    }

    pub fn is_method(&self) -> bool {
        self.kind == "method"
    }

    pub fn is_constructor(&self) -> bool {
        self.kind == "constructor"
    }

    pub fn signature(&self) -> String {
        let mods = if self.modifiers.is_empty() {
            String::new()
        } else {
            format!("{} ", self.modifiers.join(" "))
        };
        let params = self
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
        if self.is_field() {
            format!(
                "{}{} {}",
                mods,
                self.ty.clone().unwrap_or_default(),
                self.name
            )
        } else if self.is_constructor() {
            format!("{}{}({})", mods, self.name, params)
        } else {
            format!(
                "{}{} {}({})",
                mods,
                self.ty.clone().unwrap_or_else(|| "void".into()),
                self.name,
                params
            )
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ClassInfo {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub fqn: String,
    #[serde(default)]
    pub package: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub modifiers: Vec<String>,
    #[serde(default)]
    pub extends: Option<String>,
    #[serde(default)]
    pub implements: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub fields: Vec<MemberInfo>,
    #[serde(default)]
    pub constructors: Vec<MemberInfo>,
    #[serde(default)]
    pub methods: Vec<MemberInfo>,

    #[serde(skip)]
    pub imports: Vec<String>,
    #[serde(skip)]
    pub uri: Option<tower_lsp::lsp_types::Url>,
    #[serde(skip)]
    pub pos: Option<Position>,
    #[serde(skip)]
    pub stub_uri: Option<tower_lsp::lsp_types::Url>,
    #[serde(skip)]
    pub decl_line: Option<u32>,
}

impl ClassInfo {
    pub fn normalize(&mut self) {
        for f in &mut self.fields {
            f.kind = "field".into();
        }
        for m in &mut self.methods {
            m.kind = "method".into();
        }
        for c in &mut self.constructors {
            c.kind = "constructor".into();
        }
    }

    pub fn members(&self) -> impl Iterator<Item = &MemberInfo> {
        self.fields.iter().chain(self.methods.iter())
    }
}

#[derive(Debug, Clone)]
pub struct TypeRef {
    pub raw: String,
    pub cls: Option<ClassInfo>,
    pub array_dims: usize,
}

impl TypeRef {
    pub fn display(&self) -> String {
        let base = match &self.cls {
            Some(c) => c.name.clone(),
            None => {
                let mut s = self.raw.clone();
                while s.ends_with("[]") {
                    s.truncate(s.len() - 2);
                }
                s
            }
        };
        format!("{}{}", base, "[]".repeat(self.array_dims))
    }
}

#[derive(Debug, Clone, Deserialize)]
struct ApiFile {
    classes: Vec<ClassInfo>,
}

pub fn parse_api(json: &str) -> Vec<ClassInfo> {
    serde_json::from_str::<ApiFile>(json)
        .map(|f| f.classes)
        .unwrap_or_default()
}

pub fn split_array(ty: &str) -> (String, usize) {
    let mut base = ty.trim().to_string();
    let mut dims = 0;
    while base.ends_with("[]") {
        base.truncate(base.len() - 2);
        base = base.trim_end().to_string();
        dims += 1;
    }
    (base, dims)
}

pub const DEFAULT_PACKAGES: &[&str] = &[
    "com.nolimitscoaster",
    "nlvm.lang",
    "nlvm.math3d",
    "nlvm.util",
];

pub struct ApiIndex {
    by_fqn: HashMap<String, ClassInfo>,
    by_name: HashMap<String, Vec<String>>,
}

impl ApiIndex {
    pub fn new(classes: Vec<ClassInfo>) -> Self {
        let mut index = Self {
            by_fqn: HashMap::new(),
            by_name: HashMap::new(),
        };
        for mut cls in classes {
            cls.normalize();
            index.add(cls);
        }
        index
    }

    pub fn add(&mut self, cls: ClassInfo) {
        if let Some(uri) = &cls.uri {
            self.remove_by_uri(uri);
        }
        self.by_name
            .entry(cls.name.clone())
            .or_default()
            .push(cls.fqn.clone());
        self.by_fqn.insert(cls.fqn.clone(), cls);
    }

    /// Replace a class without touching the simple-name index (used after
    /// stub generation mutates the class in place).
    pub fn insert_replacing(&mut self, cls: ClassInfo) {
        self.by_fqn.insert(cls.fqn.clone(), cls);
    }

    pub fn remove_by_uri(&mut self, uri: &tower_lsp::lsp_types::Url) {
        let fqns: Vec<String> = self
            .by_fqn
            .iter()
            .filter(|(_, c)| c.uri.as_ref() == Some(uri))
            .map(|(k, _)| k.clone())
            .collect();
        for fqn in fqns {
            if let Some(cls) = self.by_fqn.remove(&fqn) {
                if let Some(list) = self.by_name.get_mut(&cls.name) {
                    list.retain(|n| n != &fqn);
                }
            }
        }
    }

    /// The class with this simple name, only if it is unique.
    pub fn unique_by_name(&self, name: &str) -> Option<ClassInfo> {
        let fqns = self.by_name.get(name)?;
        if fqns.len() != 1 {
            return None;
        }
        self.by_fqn.get(&fqns[0]).cloned()
    }

    /// True if `child` is `ancestor_fqn`, extends it, or implements it.
    /// A signature key resolving parameter types in the class's context.
    pub fn method_key(&self, cls: &ClassInfo, m: &MemberInfo) -> String {
        let ctx = ClassCtx::of(Some(cls));
        let types = m
            .params
            .iter()
            .map(|p| {
                let ty = self.resolve_type(&p.ty, &ctx);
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

    pub fn is_subtype_of(&self, child: &ClassInfo, ancestor_fqn: &str) -> bool {
        let mut seen = HashSet::new();
        let mut stack = vec![child.clone()];
        while let Some(c) = stack.pop() {
            if !seen.insert(c.fqn.clone()) {
                continue;
            }
            if c.fqn == ancestor_fqn {
                return true;
            }
            if let Some(parent) = &c.extends {
                if let Some(p) = self
                    .by_fqn
                    .get(parent)
                    .cloned()
                    .or_else(|| self.find_by_name(parent, &[]))
                {
                    stack.push(p);
                }
            }
            for iface in &c.implements {
                if let Some(i) = self
                    .by_fqn
                    .get(iface)
                    .cloned()
                    .or_else(|| self.find_by_name(iface, &[]))
                {
                    stack.push(i);
                }
            }
        }
        false
    }

    /// NLVM access rules: private = declaring class only, protected =
    /// declaring class and subclasses, package-private = same package.
    pub fn is_accessible(
        &self,
        declaring: &ClassInfo,
        member: &MemberInfo,
        current: Option<&ClassInfo>,
    ) -> bool {
        let current = match current {
            Some(c) => c,
            None => return true,
        };
        if declaring.fqn == current.fqn || member.modifiers.iter().any(|m| m == "public") {
            return true;
        }
        if member.modifiers.iter().any(|m| m == "private") {
            return false;
        }
        if member.modifiers.iter().any(|m| m == "protected") {
            return self.is_subtype_of(current, &declaring.fqn);
        }
        declaring.package == current.package
    }

    pub fn all(&self) -> impl Iterator<Item = &ClassInfo> {
        self.by_fqn.values()
    }

    pub fn by_fqn(&self, fqn: &str) -> Option<&ClassInfo> {
        self.by_fqn.get(fqn)
    }

    pub fn find_by_name(&self, name: &str, preferred: &[String]) -> Option<ClassInfo> {
        if let Some(c) = self.by_fqn.get(name) {
            return Some(c.clone());
        }
        let fqns = self.by_name.get(name)?;
        for pkg in preferred {
            for fqn in fqns {
                if let Some(c) = self.by_fqn.get(fqn) {
                    if &c.package == pkg {
                        return Some(c.clone());
                    }
                }
            }
        }
        for pkg in DEFAULT_PACKAGES {
            for fqn in fqns {
                if let Some(c) = self.by_fqn.get(fqn) {
                    if c.package == *pkg {
                        return Some(c.clone());
                    }
                }
            }
        }
        // No arbitrary-package fallback: a simple name from another package
        // requires an import (or the same package). This keeps unknown-type
        // diagnostics and the import fix honest.
        None
    }

    pub fn resolve_class(&self, name: &str, pkg: &str, imports: &[String]) -> Option<ClassInfo> {
        let (base, _) = split_array(name);
        if base.is_empty() {
            return None;
        }
        if base.contains('.') {
            if let Some(c) = self.by_fqn.get(&base) {
                return Some(c.clone());
            }
            let last = base.rsplit('.').next().unwrap_or(&base);
            return self.find_by_name(last, &[]);
        }

        let mut preferred: Vec<String> = Vec::new();
        if !pkg.is_empty() {
            preferred.push(pkg.to_string());
        }
        for imp in imports {
            if let Some(p) = imp.strip_suffix(".*") {
                preferred.push(p.to_string());
            } else if imp.rsplit('.').next() == Some(base.as_str()) {
                if let Some(c) = self.by_fqn.get(imp) {
                    return Some(c.clone());
                }
            }
        }
        if !pkg.is_empty() {
            if let Some(c) = self.by_fqn.get(&format!("{}.{}", pkg, base)) {
                return Some(c.clone());
            }
        }
        for p in &preferred {
            if let Some(c) = self.by_fqn.get(&format!("{}.{}", p, base)) {
                return Some(c.clone());
            }
        }
        self.find_by_name(&base, &preferred)
    }

    pub fn find_member(&self, cls: &ClassInfo, name: &str) -> Option<(ClassInfo, MemberInfo)> {
        let mut seen = HashSet::new();
        self.find_member_inner(cls, name, &mut seen)
    }

    fn find_member_inner(
        &self,
        cls: &ClassInfo,
        name: &str,
        seen: &mut HashSet<String>,
    ) -> Option<(ClassInfo, MemberInfo)> {
        if !seen.insert(cls.fqn.clone()) {
            return None;
        }
        if let Some(m) = cls.members().find(|m| m.name == name) {
            return Some((cls.clone(), m.clone()));
        }
        for iface in &cls.implements {
            if let Some(ic) = self
                .by_fqn
                .get(iface)
                .cloned()
                .or_else(|| self.find_by_name(iface, &[]))
            {
                if let Some(hit) = self.find_member_inner(&ic, name, seen) {
                    return Some(hit);
                }
            }
        }
        if let Some(parent_name) = &cls.extends {
            if let Some(parent) = self
                .by_fqn
                .get(parent_name)
                .cloned()
                .or_else(|| self.find_by_name(parent_name, &[]))
            {
                return self.find_member_inner(&parent, name, seen);
            }
        }
        None
    }

    pub fn all_members(&self, cls: &ClassInfo) -> Vec<(ClassInfo, MemberInfo)> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        self.all_members_inner(cls, &mut seen, &mut out);
        out
    }

    fn all_members_inner(
        &self,
        cls: &ClassInfo,
        seen: &mut HashSet<String>,
        out: &mut Vec<(ClassInfo, MemberInfo)>,
    ) {
        if !seen.insert(cls.fqn.clone()) {
            return;
        }
        for m in cls.members() {
            out.push((cls.clone(), m.clone()));
        }
        for iface in &cls.implements {
            if let Some(ic) = self
                .by_fqn
                .get(iface)
                .cloned()
                .or_else(|| self.find_by_name(iface, &[]))
            {
                self.all_members_inner(&ic, seen, out);
            }
        }
        if let Some(parent_name) = &cls.extends {
            if let Some(parent) = self
                .by_fqn
                .get(parent_name)
                .cloned()
                .or_else(|| self.find_by_name(parent_name, &[]))
            {
                self.all_members_inner(&parent, seen, out);
            }
        }
    }
}

/// A class plus the context needed to resolve names written inside it.
#[derive(Debug, Clone)]
pub struct ClassCtx {
    pub pkg: String,
    pub imports: Vec<String>,
    pub current: Option<ClassInfo>,
}

impl ClassCtx {
    pub fn of(cls: Option<&ClassInfo>) -> Self {
        match cls {
            Some(c) => Self {
                pkg: c.package.clone(),
                imports: c.imports.clone(),
                current: Some(c.clone()),
            },
            None => Self {
                pkg: String::new(),
                imports: Vec::new(),
                current: None,
            },
        }
    }
}

impl ApiIndex {
    pub fn resolve_type(&self, ty: &str, ctx: &ClassCtx) -> TypeRef {
        let (base, dims) = split_array(ty);
        if is_primitive(&base) || base == "void" {
            return TypeRef {
                raw: ty.to_string(),
                cls: None,
                array_dims: dims,
            };
        }
        TypeRef {
            raw: ty.to_string(),
            cls: self.resolve_class(&base, &ctx.pkg, &ctx.imports),
            array_dims: dims,
        }
    }
}
