#!/usr/bin/env python3
"""Scrape the NoLimits 2 scripting API reference into data/api.json.

The reference is plain, machine-generated HTML. It is small enough that the
file list can be read from the index page and each page parsed with a handful
of regular expressions.

Usage:
    python3 tools/scrape_api.py [--cache DIR] [--out FILE]
"""
from __future__ import annotations

import argparse
import html
import json
import os
import posixpath
import re
import sys
import time
import urllib.request

BASE = "https://nolimitscoaster.com/nolimits2/help/api/"
INDEX_URL = BASE + "index.html"

MODIFIERS = {
    "public", "protected", "private", "static", "final", "abstract",
    "native", "synchronized", "volatile", "transient",
}


def fetch(url: str, cache_dir: str) -> str:
    rel = url[len(BASE):] if url.startswith(BASE) else url
    path = os.path.join(cache_dir, rel.replace("/", "_"))
    if os.path.exists(path):
        with open(path, "r", encoding="iso-8859-1") as fh:
            return fh.read()
    with urllib.request.urlopen(url, timeout=30) as resp:
        raw = resp.read().decode("iso-8859-1")
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="iso-8859-1") as fh:
        fh.write(raw)
    time.sleep(0.15)
    return raw


def resolve_href(page_path: str, href: str) -> str:
    """Turn a link href from an api page into a fully qualified class name."""
    joined = posixpath.normpath(posixpath.join(posixpath.dirname(page_path), href))
    if joined.endswith(".html"):
        joined = joined[:-5]
    return joined.replace("/", ".")


def linkify(raw: str, page_path: str) -> str:
    """Replace anchors with their FQN so signatures can be split on whitespace."""

    def repl(match: re.Match[str]) -> str:
        href, text = match.group(1), match.group(2)
        if href.startswith("#") or not href.endswith(".html"):
            return text
        return resolve_href(page_path, href)

    return re.sub(r'<a href="([^"]+)">(.*?)</a>', repl, raw, flags=re.S)


def to_text(raw: str) -> str:
    s = re.sub(r"<br\s*/?>", "\n", raw, flags=re.I)
    s = re.sub(r"</p\s*>", "\n\n", s, flags=re.I)
    s = re.sub(r"<p[^>]*>", "\n\n", s, flags=re.I)
    s = re.sub(r"<[^>]+>", "", s)
    s = html.unescape(s)
    s = s.replace("\xa0", " ")
    s = re.sub(r"[ \t]+", " ", s)
    s = re.sub(r"\n[ \t]+", "\n", s)
    s = re.sub(r"\n{3,}", "\n\n", s)
    return s.strip()


def clean(text: str) -> str:
    lines = [ln.strip() for ln in text.splitlines()]
    out: list[str] = []
    for ln in lines:
        if not ln:
            if out and out[-1] != "":
                out.append("")
            continue
        out.append(ln)
    while out and out[-1] == "":
        out.pop()
    return "\n".join(out).strip()


def split_params(text: str) -> list[dict[str, str]]:
    text = text.strip()
    if not text:
        return []
    parts: list[str] = []
    depth = 0
    cur = ""
    for ch in text:
        if ch in "<([":
            depth += 1
        elif ch in ">)]":
            depth -= 1
        if ch == "," and depth == 0:
            parts.append(cur)
            cur = ""
            continue
        cur += ch
    parts.append(cur)

    params = []
    for part in parts:
        words = part.strip().split()
        if not words:
            continue
        if len(words) == 1:
            params.append({"type": words[0], "name": ""})
        else:
            params.append({"type": words[0], "name": " ".join(words[1:])})
    return params


def parse_detail(chunk: str, page_path: str) -> dict | None:
    m = re.match(r"\s*<h3>\s*(.*?)\s*</h3>", chunk, flags=re.S)
    if not m:
        return None
    name = html.unescape(re.sub(r"<[^>]+>", "", m.group(1))).strip()
    body = chunk[m.end():]

    since = None
    since_m = re.search(r"<b>Since:</b><br>(.*?)(?:</p>|$)", body, flags=re.S)
    if since_m:
        since = clean(to_text(since_m.group(1)))

    # Two layouts exist: methods/constructors normally wrap the signature in
    # <p>...</p>, but abstract methods and some constructors use a bare
    # <tt>...</tt><br><br> instead. Fields always use the bare layout.
    p_m = re.match(r"\s*<p>(.*?)</p>", body, flags=re.S)
    if p_m:
        sig_html = p_m.group(1)
        rest = body[p_m.end():]
    else:
        br = body.find("<br")
        sig_html = body if br < 0 else body[:br]
        rest = "" if br < 0 else body[br:]
        rest = re.sub(r"^<br\s*/?>\s*(<br\s*/?>)?", "", rest, flags=re.I)

    sig = re.sub(r"\s+", " ", to_text(linkify(sig_html, page_path))).strip()

    if "(" not in sig:
        # Field: <tt>mods</tt> <a>Type</a> name<br><br>description
        return {
            "kind": "field",
            "name": name,
            "signature": sig,
            "description": clean(to_text(rest)),
            "since": since,
        }

    desc_m = re.match(
        r"(.*?)(?:<p>\s*<b>Parameters:</b>|<p>\s*<b>Returns:</b>|<p>\s*<b>Since:</b>|$)",
        rest, flags=re.S)
    description = clean(to_text(desc_m.group(1))) if desc_m else ""

    params: list[dict[str, str]] = []
    ptab = re.search(r"<b>Parameters:</b>.*?</table>", rest, flags=re.S)
    if ptab:
        for row in re.finditer(r"<tr>(.*?)</tr>", ptab.group(0), flags=re.S):
            cells = re.findall(r"<td[^>]*>(.*?)</td>", row.group(1), flags=re.S)
            if len(cells) >= 4:
                pname = html.unescape(re.sub(r"<[^>]+>", "", cells[1])).strip()
                pdesc = clean(to_text(cells[3]))
                params.append({"name": pname, "description": pdesc})
    if not params:
        sig_params = sig[sig.index("(") + 1: sig.rindex(")")] if ")" in sig else ""
        params = [dict(p, description="") for p in split_params(sig_params)]

    returns = None
    ret_m = re.search(r"<b>Returns:</b><br>(.*?)(?:<p>|<b>Since:</b>|$)", rest, flags=re.S)
    if ret_m:
        returns = clean(to_text(ret_m.group(1)))

    return {
        "kind": "callable",
        "name": name,
        "signature": sig,
        "description": description,
        "params": params,
        "returns": returns,
        "since": since,
    }


def parse_signature(sig: str) -> dict:
    """Parse 'public final com.foo.Bar baz(int a, nlvm.lang.String s)'."""
    words = sig.split()
    if "(" in sig:
        head = sig[: sig.index("(")]
        tail = sig[sig.index("("):]
    else:
        head, tail = sig, ""

    hw = head.split()
    mods = []
    while hw and hw[0] in MODIFIERS:
        mods.append(hw.pop(0))
    if "(" in sig:
        name = hw.pop() if hw else None
        rtype = hw.pop() if hw else None
        params = split_params(tail[1:tail.rindex(")")]) if ")" in tail else []
        return {"modifiers": mods, "type": rtype, "name": name, "params": params}
    name = hw.pop() if hw else None
    ftype = hw.pop() if hw else None
    return {"modifiers": mods, "type": ftype, "name": name, "params": []}


def scrape(out_path: str, cache_dir: str) -> dict:
    index = fetch(INDEX_URL, cache_dir)
    hrefs = sorted(set(re.findall(r'href="([^"]+\.html)"', index)))
    pages = [h for h in hrefs if not h.startswith("..") and h != "index.html"]

    classes = []
    for href in pages:
        url = BASE + href
        raw = fetch(url, cache_dir)
        page_path = href

        pkg_m = re.search(r"<h4>(.*?)</h4>", raw, flags=re.S)
        package = html.unescape(to_text(pkg_m.group(1))) if pkg_m else ""
        h2_m = re.search(r"<h2>(.*?)</h2>", raw, flags=re.S)
        if not h2_m:
            continue
        h2 = clean(to_text(h2_m.group(1)))
        kind, _, name = h2.partition(" ")
        kind = kind.strip().lower()
        name = name.strip()

        after = raw[h2_m.end():]
        decl_end = after.find("<h3>")
        decl_area = after if decl_end < 0 else after[:decl_end]

        decl_mods = []
        extends = None
        implements: list[str] = []
        first_br = decl_area.find("<br")
        decl_line = decl_area if first_br < 0 else decl_area[:first_br]
        for tt in re.findall(r"<tt>(.*?)</tt>", decl_line, flags=re.S):
            word = html.unescape(re.sub(r"<[^>]+>", "", tt)).strip()
            if word and word != kind:
                decl_mods.append(word)
        ext_m = re.search(r"<tt>extends</tt>\s*(.*?)(?:<br>|$)", decl_area, flags=re.S)
        if ext_m:
            extends = clean(to_text(linkify(ext_m.group(1), page_path))) or None
        imp_m = re.search(r"<tt>implements</tt>\s*(.*?)(?:<br>|$)", decl_area, flags=re.S)
        if imp_m:
            implements = [x.strip() for x in
                          clean(to_text(linkify(imp_m.group(1), page_path))).split(",") if x.strip()]

        # Class description: text between the declaration lines and the first table.
        desc_area = decl_area
        tbl = desc_area.find("<table")
        if tbl >= 0:
            desc_area = desc_area[:tbl]
        # Drop the declaration text itself.
        cut = first_br if first_br >= 0 else decl_area.find("<tt>")
        if cut >= 0:
            desc_area = desc_area[cut:]
        description = clean(to_text(desc_area))
        while description.startswith(("extends ", "implements ")):
            description = description.split("\n", 1)[1] if "\n" in description else ""
            description = description.lstrip("\n")

        fields: list[dict] = []
        constructors: list[dict] = []
        methods: list[dict] = []

        chunks = re.split(r'<a name="target\d+"></a>', raw)[1:]
        seen = set()
        for chunk in chunks:
            detail = parse_detail(chunk, page_path)
            if not detail:
                continue
            key = (detail["name"], detail.get("signature", ""))
            if key in seen:
                continue
            # Only accept details that appear after the method/field detail tables.
            seen.add(key)
            sig = detail["signature"]
            parsed = parse_signature(sig)
            if detail["kind"] == "field":
                fields.append({
                    "name": detail["name"],
                    "type": parsed["type"],
                    "modifiers": parsed["modifiers"],
                    "description": detail["description"],
                    "since": detail["since"],
                })
            else:
                entry = {
                    "name": detail["name"],
                    "type": parsed["type"],
                    "modifiers": parsed["modifiers"],
                    "params": parsed["params"],
                    "description": detail["description"],
                    "returns": detail["returns"],
                    "since": detail["since"],
                }
                if detail["name"] == name and not extends and not parsed["type"]:
                    constructors.append(entry)
                elif detail["name"] == name and parsed["type"] is None:
                    constructors.append(entry)
                else:
                    methods.append(entry)

        fqn = f"{package}.{name}" if package else name
        classes.append({
            "name": name,
            "fqn": fqn,
            "package": package,
            "kind": kind,
            "modifiers": decl_mods,
            "extends": extends,
            "implements": implements,
            "description": description,
            "url": url,
            "fields": fields,
            "constructors": constructors,
            "methods": methods,
        })
        print(f"  {fqn}: {len(fields)} fields, {len(constructors)} ctors, {len(methods)} methods",
              file=sys.stderr)

    classes.sort(key=lambda c: c["fqn"])
    model = {
        "source": BASE,
        "generatedFrom": INDEX_URL,
        "classes": classes,
    }
    os.makedirs(os.path.dirname(out_path), exist_ok=True)
    with open(out_path, "w", encoding="utf-8") as fh:
        json.dump(model, fh, indent=1, ensure_ascii=False)
        fh.write("\n")
    return model


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--cache", default="/tmp/opencode/nl2api/raw")
    ap.add_argument("--out", default="data/api.json")
    args = ap.parse_args()
    model = scrape(args.out, args.cache)
    print(f"\nWrote {len(model['classes'])} classes to {args.out}", file=sys.stderr)


if __name__ == "__main__":
    main()
