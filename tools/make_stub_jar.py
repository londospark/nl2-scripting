#!/usr/bin/env python3
"""Generate a Java stub JAR for the NoLimits 2 scripting API.

This is the IntelliJ/jdtls-friendly artefact: it is *not* used by nlvm-lsp.
NLVM's `bool` cannot be aliased in Java, so stub methods use `boolean` and
`nlvm.lang.*` is mapped onto the equivalent `java.lang`/`java.util` type so
that unqualified `String`, `Math`, `System` resolve the way they do in NLVM.

Usage:
    python3 tools/make_stub_jar.py [--out build/nlvm-api-stub.jar]
"""
from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
DATA = os.path.join(ROOT, "data", "api.json")

# NLVM's nlvm.lang mirrors java.lang; map it so unqualified names resolve.
TYPE_MAP = {
    "nlvm.lang.String": "java.lang.String",
    "nlvm.lang.StringBuilder": "java.lang.StringBuilder",
    "nlvm.lang.Object": "java.lang.Object",
    "nlvm.lang.Math": "java.lang.Math",
    "nlvm.lang.System": "java.lang.System",
    "nlvm.lang.Integer": "java.lang.Integer",
    "nlvm.lang.Boolean": "java.lang.Boolean",
    "nlvm.lang.Double": "java.lang.Double",
    "nlvm.lang.Float": "java.lang.Float",
    "nlvm.lang.Number": "java.lang.Number",
    "nlvm.lang.PrintStream": "java.io.PrintStream",
    "nlvm.util.Vector": "java.util.Vector",
    "nlvm.util.HashMap": "java.util.HashMap",
}

SKIP_CLASSES = {src for src in TYPE_MAP if src.startswith("nlvm.lang.")}

DEFAULT_RETURN = {
    "boolean": "false",
    "byte": "0",
    "short": "0",
    "int": "0",
    "long": "0L",
    "char": "0",
    "float": "0.0f",
    "double": "0.0d",
    "void": "",
}


def map_type(ty: str) -> str:
    if ty is None:
        return "void"
    ty = ty.strip()
    dims = ""
    while ty.endswith("[]"):
        dims += "[]"
        ty = ty[:-2].strip()
    if ty == "bool":
        ty = "boolean"
    ty = TYPE_MAP.get(ty, ty)
    return ty + dims


def body(return_type: str) -> str:
    if return_type == "void":
        return "{}"
    value = DEFAULT_RETURN.get(return_type, "null")
    return "{ return %s; }" % value


def doc(text: str, indent: str) -> list[str]:
    if not text or not text.strip():
        return []
    lines = [indent + "/**"]
    for line in text.replace("\r\n", "\n").split("\n"):
        lines.append((indent + " * " + line).rstrip())
    lines.append(indent + " */")
    return lines


def gen_class(cls: dict) -> str:
    package = cls.get("package") or ""
    name = cls["name"]
    kind = "interface" if cls.get("kind") == "interface" else "class"
    mods = [m for m in cls.get("modifiers", []) if m in ("public", "protected", "abstract", "final")]
    if "public" not in mods:
        mods.insert(0, "public")
    # Interfaces cannot be final/abstract in the same way.
    if kind == "interface":
        mods = [m for m in mods if m in ("public", "protected")]

    parent = map_type(cls.get("extends")) if cls.get("extends") else "java.lang.Object"
    implements = [map_type(i) for i in cls.get("implements", [])]

    header = " ".join(mods + [kind, name])
    if kind == "class" and parent:
        header += " extends " + parent
    if implements:
        header += " implements " + ", ".join(implements)

    out: list[str] = []
    out.append("// Generated from the NoLimits 2 scripting API reference.")
    out.append("// Stub only: bodies are placeholders.")
    if package:
        out.append("package %s;" % package)
    out.append("")
    out.extend(doc(cls.get("description", ""), ""))
    out.append(header + " {")

    for field in cls.get("fields", []):
        fmods = [m for m in field.get("modifiers", []) if m in ("public", "protected", "private", "static")]
        out.append("    %s %s %s;" % (" ".join(fmods), map_type(field.get("type")), field["name"]))
        out.append("")

    for ctor in cls.get("constructors", []):
        params = ", ".join("%s %s" % (map_type(p["type"]), p["name"]) for p in ctor.get("params", []))
        out.append("    public %s(%s) {}" % (name, params))
        out.append("")

    for method in cls.get("methods", []):
        mm = [m for m in method.get("modifiers", []) if m in ("public", "protected", "static")]
        ret = map_type(method.get("type"))
        params = ", ".join(
            "%s %s" % (map_type(p["type"]), p["name"]) for p in method.get("params", [])
        )
        sig = "%s %s %s(%s)" % (" ".join(mm), ret, method["name"], params)
        if kind == "interface":
            out.append("    %s;" % sig.strip())
        else:
            out.append("    %s %s" % (sig.strip(), body(ret)))
        out.append("")

    out.append("}")
    out.append("")
    return "\n".join(out)


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default=os.path.join(ROOT, "build", "nlvm-api-stub.jar"))
    ap.add_argument("--keep", action="store_true", help="keep generated sources")
    args = ap.parse_args()

    model = json.load(open(DATA, encoding="utf-8"))
    work = os.path.join(ROOT, "build", "stub-src")
    if os.path.isdir(work):
        shutil.rmtree(work)
    os.makedirs(work)

    written = 0
    for cls in model["classes"]:
        if cls["fqn"] in SKIP_CLASSES:
            continue
        pkg_dir = os.path.join(work, *[p for p in cls.get("package", "").split(".") if p])
        os.makedirs(pkg_dir, exist_ok=True)
        path = os.path.join(pkg_dir, cls["name"] + ".java")
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(gen_class(cls))
        written += 1

    sources = []
    for root, _, files in os.walk(work):
        for f in files:
            if f.endswith(".java"):
                sources.append(os.path.join(root, f))

    classes_dir = os.path.join(ROOT, "build", "stub-classes")
    if os.path.isdir(classes_dir):
        shutil.rmtree(classes_dir)
    os.makedirs(classes_dir)

    javac = shutil.which("javac")
    jar = shutil.which("jar")
    if not javac or not jar:
        sys.exit("javac and jar are required")

    subprocess.run(
        [javac, "--release", "21", "-nowarn", "-d", classes_dir, *sources],
        check=True,
    )
    os.makedirs(os.path.dirname(args.out), exist_ok=True)
    subprocess.run([jar, "cf", args.out, "-C", classes_dir, "."], check=True)

    if not args.keep:
        shutil.rmtree(work, ignore_errors=True)
        shutil.rmtree(classes_dir, ignore_errors=True)

    print("Wrote %s (%d classes)" % (args.out, written))


if __name__ == "__main__":
    main()
