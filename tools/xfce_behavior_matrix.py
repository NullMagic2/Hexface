#!/usr/bin/env python3
"""Module: hex_toolkit.tools.xfce_behavior_matrix
Purpose: Validate source evidence and render the Xfce Rust port behavior matrix.
Created: 2026-12-06
Architecture: Curated JSON owns contracts; this offline tool checks local evidence and
archive provenance, then renders a standalone HTML report without running desktop services.
"""

import argparse
import os
from collections import Counter
import hashlib
from html import escape
import json
from pathlib import Path
import tarfile
import subprocess
from functools import lru_cache

ROOT = Path(__file__).resolve().parents[1]
DATA = ROOT / "reports/xfce-rust-behavior-matrix.json"
DOCUMENT = ROOT / "reports/xfce-rust-behavior-matrix.html"
STATUSES = {"existing", "partial", "gap", "retained", "source-needed"}


def digest(data):
    return hashlib.sha256(data).hexdigest()


@lru_cache(maxsize=32)
def archived_source(root, revision, path):
    if (len(revision) != 40 or any(c not in "0123456789abcdef" for c in revision)
            or not path.startswith("reference/sdk-review/") or ".." in Path(path).parts):
        raise ValueError("Invalid historical SDK reference")
    return subprocess.check_output(["git", "show", f"{revision}:{path}"], cwd=root)


def evidence_bytes(root, item):
    if "revision" in item:
        return archived_source(root, item["revision"], item["path"])
    return (root / item["path"]).read_bytes()


def platform_targets(data):
    # Resolve component links against their inventories. Only the original
    # 96 overview contracts enter the main score.
    targets = {row["id"]: "" for row in data["behaviors"]}
    for item in data["related_reports"]:
        path = Path(item["path"])
        if path.name.endswith("-milestones.html"):
            inventory = json.loads((ROOT / path.with_suffix(".json")).read_text())
            targets.update({row["id"]: os.path.relpath(ROOT / path, DOCUMENT.parent) for row in inventory["behaviors"]})
    return targets


def validate_platforms(data):
    plan = data["platform_roadmap"]
    targets = platform_targets(data)
    assert plan["policy"].strip() and plan["compatibility"].strip()
    assert plan["gates"] and all(text.strip() for text in plan["gates"])
    assert plan["goals"]
    for number, goal in enumerate(plan["goals"], 1):
        assert goal["id"] == f"DP{number:02d}", goal
        assert goal["title"].strip() and 0 < len(goal["work"].strip()) <= 125, goal
        assert goal["contracts"] and all(key in targets for key in goal["contracts"]), goal
        for backend in ("x11", "wayland"):
            assert goal[backend] in {"existing", "partial", "gap"}, goal


def validate(data):
    assert data["schema_version"] == 1
    scoring = data["implementation_scoring"]
    assert scoring["status_percent"] == {
        "existing": 100, "partial": 50, "gap": 0, "retained": 0, "source-needed": 0,
    }
    assert scoring["weighting"] == "equal-per-contract"
    assert scoring["testing_counts"] is False
    if "platform_roadmap" in data:
        validate_platforms(data)
    ids = set()
    all_ids = {row["id"] for row in data["behaviors"]}
    evidence = data["evidence"]
    for report in data.get("related_reports", []):
        target = (ROOT / report["path"]).resolve()
        assert target.is_relative_to(ROOT) and target.is_file(), report
    for key, item in evidence.items():
        path = ROOT / item["path"]
        assert path.is_relative_to(ROOT), key
        raw = evidence_bytes(ROOT, item)
        assert digest(raw) == item["sha256"], f"Changed evidence: {path}"
        lines = raw.decode("utf-8").splitlines()
        for anchor in item["anchors"]:
            assert anchor["text"] in lines[anchor["line"] - 1], (key, anchor)
    for row in data["behaviors"]:
        assert row["id"] not in ids, row["id"]
        ids.add(row["id"])
        assert row["status"] in STATUSES, row["id"]
        comment = row.get("comment", row["expected"])
        assert 0 < len(comment.strip()) <= 125 and "\n" not in comment, row["id"]
        assert row["priority"] in {"P0", "P1", "P2"}, row["id"]
        assert row["contract_kind"] in {"upstream-parity", "hextk-extension", "discovery"}
        for field in ("behavior", "trigger", "expected", "edge_cases", "rust_plan", "acceptance"):
            assert row[field].strip(), (row["id"], field)
        assert row["verification"] in {"not-run", "scoped-passed"}, row["id"]
        if row["verification"] == "scoped-passed":
            assert row.get("validation", {}).get("commands"), row["id"]
        assert row["source_refs"] or row["status"] == "source-needed", row["id"]
        for name in ("source_refs", "rust_refs", "test_refs"):
            for ref in row[name]:
                assert ref["file"] in evidence, ref
                assert 0 <= ref["anchor"] < len(evidence[ref["file"]]["anchors"]), ref
        assert all(dep in all_ids for dep in row["depends_on"]), row["id"]
        assert all("package" in evidence[ref["file"]] for ref in row["source_refs"])
    dependencies = {row["id"]: row["depends_on"] for row in data["behaviors"]}

    def visit(identifier, active, complete):
        assert identifier not in active, f"Circular dependency: {identifier}"
        if identifier in complete:
            return
        for dependency in dependencies[identifier]:
            visit(dependency, active | {identifier}, complete)
        complete.add(identifier)

    complete = set()
    for identifier in dependencies:
        visit(identifier, set(), complete)
    # The distributed archives, rather than locally patched build trees, are the baseline.
    for package in data["baseline"]:
        archive = ROOT / package["archive"]
        assert digest(archive.read_bytes()) == package["archive_sha256"], archive
        with tarfile.open(archive, "r:*") as source:
            # Read in archive order to avoid decompressing Thunar again for every anchor.
            wanted = {package["directory"] + "/" + item["relative_path"]: item["sha256"]
                      for item in evidence.values() if item.get("package") == package["id"]}
            for member in source:
                if member.name not in wanted:
                    continue
                stream = source.extractfile(member)
                assert stream is not None, member.name
                expected = wanted.pop(member.name)
                assert digest(stream.read()) == expected, f"Archive mismatch: {member.name}"
            assert not wanted, f"Missing archive evidence: {list(wanted)}"


def render(data, data_path=DATA, document_path=DOCUMENT):
    evidence = data["evidence"]
    behaviors = data["behaviors"]
    counts = Counter(row["status"] for row in behaviors)
    status_percent = data["implementation_scoring"]["status_percent"]
    presentation = data.get("presentation", {})
    groups = list(dict.fromkeys(row["area"] for row in behaviors))
    labels = {"existing": "Existing path", "partial": "Partial", "gap": "Gap",
              "retained": "External service", "source-needed": "Source needed"}

    def esc(value):
        return escape(str(value), quote=True)

    component_scores = {}

    def row_percent(row):
        return component_scores.get(row.get("id"), status_percent[row["status"]])

    def implementation_percent(subset):
        return sum(row_percent(row) for row in subset) / len(subset)

    # Pull component totals from their own contracts. The overview still
    # counts each U row once, independently of the number of milestones.
    component_links = {}
    report_labels = {}
    for item in data.get("related_reports", []):
        key = item.get("component_id")
        if not key:
            continue
        report = ROOT / item["path"]
        package = report.name.removesuffix("-milestones.html")
        assert key in {row["id"] for row in behaviors} and key not in component_links
        assert package and report.name == package + "-milestones.html"
        inventory = json.loads(report.with_suffix(".json").read_text())
        assert inventory["implementation_scoring"]["testing_counts"] is False
        goals = inventory["behaviors"]
        complete = sum(goal["status"] == "existing" for goal in goals)
        weights = inventory["implementation_scoring"]["status_percent"]
        component_scores[key] = sum(weights[goal["status"]] for goal in goals) / len(goals)
        score = round(component_scores[key], 1)
        report_labels[item["path"]] = f'{key} · {item["label"]} · {score:g}% ↗'
        github = ""
        if item.get("published", True):
            github = (f' · <a href="https://github.com/NullMagic2/Hexface/tree/main/{esc(package)}" '
                      f'aria-label="{esc(package)} on GitHub">GitHub ↗</a>')
        component_links[key] = (
            f'<div class="component-links"><a href="{esc(os.path.relpath(report, document_path.parent))}">'
            f'{complete}/{len(goals)} goals · {score:g}%</a>{github}</div>'
        )

    def progress(subset, label):
        percent = implementation_percent(subset)
        return (f'<span class="implementation-value">{percent:.1f}%</span>'
                f'<progress max="100" value="{percent:.6f}" '
                f'aria-label="{esc(label)} implementation, testing excluded">{percent:.1f}%</progress>')

    def platform_section(plan):
        goals = plan["goals"]
        targets = platform_targets(data)
        scores = []
        for backend, name in (("x11", "X11"), ("wayland", "Native Wayland")):
            counts = Counter(goal[backend] for goal in goals)
            subset = [{"status": goal[backend]} for goal in goals]
            scores.append(f'<div><strong>{name}</strong>{progress(subset, name)}'
                          f'<p>{counts["existing"]} implemented · {counts["partial"]} partial · '
                          f'{counts["gap"]} planned</p></div>')
        rows = []
        for goal in goals:
            links = []
            for key in goal["contracts"]:
                attr = '' if targets[key] else ' class="dependency"'
                links.append(f'<a{attr} href="{esc(targets[key])}#{esc(key)}">{esc(key)}</a>')
            cells = ''.join(f'<td><span class="badge {status}">{status_percent[status]}%</span></td>'
                            for status in (goal["x11"], goal["wayland"]))
            rows.append(f'<tr id="{esc(goal["id"])}"><th scope="row"><span class="eyebrow">'
                        f'{esc(goal["id"])}</span>{esc(goal["title"])}</th>{cells}'
                        f'<td><p class="comment">{esc(goal["work"])}</p><div>{" · ".join(links)}</div></td></tr>')
        gates = ''.join(f'<li>{esc(text)}</li>' for text in plan["gates"])
        return (
            '<section id="platform-roadmap" class="guide platforms" aria-labelledby="platform-title">'
            '<span class="eyebrow">XFCE roadmap · Implementation only</span>'
            '<h2 id="platform-title">X11 and native Wayland</h2>'
            f'<p>{esc(plan["policy"])}</p><div class="platform-scores">{"".join(scores)}</div>'
            f'<p>Each column averages the same {len(goals)} goals. An implemented path earns 100%, '
            'a partial path 50% and planned work 0%. These estimates cover the listed features only. '
            'Testing, external replacements and XWayland guests earn no implementation credit.</p>'
            '<div class="table-wrap"><table><caption class="sr-only">Platform implementation by goal</caption>'
            '<thead><tr><th scope="col">Goal</th><th scope="col">X11</th><th scope="col">Native Wayland</th>'
            f'<th scope="col">Current behavior and planned work</th></tr></thead><tbody>{"".join(rows)}</tbody>'
            f'</table></div><p id="XW01">{esc(plan["compatibility"])}</p>'
            '<details><summary>Independent release checks · excluded from scores</summary>'
            f'<ul>{gates}</ul></details></section>'
        )

    def refs(items):
        links = []
        for ref in items:
            item = evidence[ref["file"]]
            anchor = item["anchors"][ref["anchor"]]
            label = item.get("relative_path", item["path"])
            href = item.get("url", f'../{item["path"]}#L{anchor["line"]}')
            if "revision" in item:
                href = (f'https://github.com/NullMagic2/Hexface/blob/{item["revision"]}/'
                        f'{item["path"]}#L{anchor["line"]}')
            links.append(f'<a class="source-link" href="{esc(href)}" '
                         f'title="{esc(anchor["text"])}">{esc(label)}:{anchor["line"]}</a>')
        return "".join(links) or '<span class="muted">No local source baseline for this component.</span>'

    sections = []
    summary_rows = []
    for number, group in enumerate(groups, 1):
        subset = [row for row in behaviors if row["area"] == group]
        breakdown = Counter(row["status"] for row in subset)
        basis = "; ".join(f"{breakdown[status]} {labels[status].lower()}"
                          for status in labels if breakdown[status])
        summary_rows.append(f'<tr><th scope="row"><a href="#area-{number}" '
                            f'data-focus="{esc(group)}">{esc(group)}</a></th>'
                            f'<td class="implementation">{progress(subset, group)}</td>'
                            f'<td>{len(subset)} contracts · {esc(basis)}</td></tr>')
        contracts = []
        for row in subset:
            source = refs(row["source_refs"])
            if row["rust_refs"]:
                source += '<details><summary>Rust sources</summary>' + refs(row["rust_refs"]) + '</details>'
            if row["contract_kind"] == "hextk-extension":
                source += '<span class="kind">HexTk extension / design target</span>'
            elif row["contract_kind"] == "discovery":
                source += '<span class="kind">Contract discovery pending</span>'
            deps = ""
            if row["depends_on"]:
                deps = '<div class="deps">Depends on ' + ', '.join(
                    f'<a class="dependency" href="#{esc(dep)}">{esc(dep)}</a>' for dep in row["depends_on"]) + '</div>'
            tests = ""
            if row["test_refs"]:
                tests = '<details><summary>Test sources</summary>' + refs(row["test_refs"]) + '</details>'
            verification = ("Scoped checks passed · full parity audit pending"
                            if row["verification"] == "scoped-passed" else "Acceptance not run")
            if row.get("validation"):
                tests += '<details><summary>Recorded validation</summary>' + ''.join(
                    '<code class="source-link">' + esc(command) + '</code>'
                    for command in row["validation"]["commands"]) + '</details>'
            comment = row.get("comment", row["expected"])
            search = esc(comment + ' ' + ' '.join(str(row[field]) for field in
                                 ("id", "area", "behavior", "trigger", "expected", "edge_cases", "rust_plan", "acceptance")))
            contracts.append(f'<tr id="{esc(row["id"])}" data-status="{esc(row["status"])}" '
                             f'data-priority="{esc(row["priority"])}" data-area="{esc(group)}" data-search="{search}">'
                             f'<th scope="row"><a class="row-id" href="#{esc(row["id"])}">{esc(row["id"])}</a>'
                             f'<span class="badge {esc(row["status"])}" title="{labels[row["status"]]}">'
                             f'{round(row_percent(row), 1):g}%</span></th>'
                             f'<td><strong>{esc(row["behavior"])}</strong>'
                             f'<span class="priority {esc(row["priority"])}">{esc(row["priority"])} · {labels[row["status"]]}</span>'
                             f'{component_links.get(row["id"], "")}</td>'
                             f'<td><p class="comment">{esc(comment)}</p>'
                             f'<details class="notes"><summary>Details<span class="sr-only"> for {esc(row["id"])}</span></summary>'
                             f'<p><span class="field">When</span> {esc(row["trigger"])}</p>'
                             f'<p><span class="field">Expected</span> {esc(row["expected"])}</p>'
                             f'<p><span class="field">Edge cases</span> {esc(row["edge_cases"])}</p>'
                             f'<h3>Rust implementation</h3><p>{esc(row["rust_plan"])}</p>{deps}'
                             f'<h3>Acceptance</h3><p>{esc(row["acceptance"])}</p>'
                             f'<span class="not-run">{verification}</span>{tests}'
                             f'<h3>Sources and evidence</h3>{source}</details></td></tr>')
        sections.append(f'<section class="matrix-section" data-group="{esc(group)}" id="area-{number}">'
                        f'<div class="section-heading"><div><span class="eyebrow">{esc(presentation.get("section_label", "Matrix"))} {number:02d}</span>'
                        f'<h2>{esc(group)}</h2></div><div class="section-meta">'
                        f'<div class="implementation">{progress(subset, group)}</div>'
                        '<span class="implementation-note">Implementation · testing excluded</span>'
                        '<span class="section-count"></span></div></div>'
                        '<div class="table-wrap"><table class="matrix"><caption class="sr-only">' + esc(group) +
                        '</caption><thead><tr><th scope="col">ID / %</th><th scope="col">Observable behavior</th>'
                        '<th scope="col">Comment</th></tr></thead><tbody>' + ''.join(contracts) +
                        '</tbody></table></div></section>')
    baseline = ''.join(f'<tr><th scope="row">{esc(package["directory"])}</th><td><code>{esc(package["root"])}</code>'
                       f'<details><summary>Archive identity</summary><code>{esc(package["archive"])}</code>'
                       f'<code class="hash">SHA-256 {esc(package["archive_sha256"])}</code></details></td></tr>'
                       for package in data["baseline"])
    guidance = ''.join('<details class="guide"><summary>' + esc(title) + '</summary>' +
                       ''.join('<p>' + esc(paragraph) + '</p>' for paragraph in paragraphs) + '</details>'
                       for title, paragraphs in data["guidance"].items())
    status_options = ''.join(f'<option value="{status}">{label} ({counts[status]})</option>' for status, label in labels.items())
    area_options = ''.join(f'<option value="{esc(group)}">{esc(group)}</option>' for group in groups)
    legend = ''.join(f'<span class="legend-item"><span class="badge {status}">{label}</span> {counts[status]}</span>'
                     for status, label in labels.items())
    focus_cards = DEFAULT_FOCUS_CARDS
    if "focus_cards" in presentation:
        cards = []
        for card in presentation["focus_cards"]:
            group = card["area"]
            subset = [row for row in behaviors if row["area"] == group]
            assert subset, group
            number = groups.index(group) + 1
            cards.append(f'<a class="focus-card" href="#area-{number}" data-focus="{esc(group)}">'
                         f'<span class="eyebrow">{len(subset)} contracts · {esc(subset[0]["id"])}–{esc(subset[-1]["id"])}</span>'
                         f'<h2>{esc(group)}</h2><p>{esc(card["description"])}</p></a>')
        focus_cards = '<div class="focus-grid">' + ''.join(cards) + '</div>'
    command = "python3 tools/xfce_behavior_matrix.py"
    if data_path != DATA or document_path != DOCUMENT:
        command += f" --data {data_path.relative_to(ROOT)} --output {document_path.relative_to(ROOT)}"
    template = HTML_TEMPLATE
    plan = data.get("platform_roadmap")
    values = {
        "PLATFORM_STYLE": PLATFORM_STYLE if plan else "",
        "PLATFORM_SECTION": platform_section(plan) if plan else "",
        "PLATFORM_LINK": '<a href="#platform-roadmap">X11 and Wayland ↓</a>' if plan else "",
        "TITLE": esc(presentation.get("title", "Hexface behavior matrices")),
        "BROWSER_TITLE": esc(presentation.get("browser_title", "Hexface · Rust desktop behavior matrices")),
        "SUBTITLE": esc(presentation.get("subtitle", "The contracts to preserve, the native paths to reuse, and the work still needed for a complete desktop port.")),
        "SUMMARY_HEADING": esc(presentation.get("summary_heading", "Implementation by matrix")),
        "SCORING_NOTE": esc(presentation.get("scoring_note", "These are coarse estimates of recorded implementation, not effort estimates or verified upstream parity. Source discovery is 0% for its eight recorded placeholders; its full feature inventory is still unknown. The overall percentage weights every contract equally.")),
        "SEARCH_PLACEHOLDER": esc(presentation.get("search_placeholder", "Try ICC, hotplug, focus, N08…")),
        "FOCUS_CARDS": focus_cards, "SOURCE_COUNT": str(len(data["baseline"])),
        "DATA_NAME": esc(data_path.name), "DATA_PATH": esc(data_path.relative_to(ROOT)),
        "COMMAND": esc(command),
        "RELATED_REPORTS": ''.join(
            f'<a href="{esc(os.path.relpath(ROOT / item["path"], document_path.parent))}">{esc(report_labels.get(item["path"], item["label"]))}</a>'
            for item in data.get("related_reports", [])) + (
                '<a href="../reports/xfce-rust-behavior-matrix.html#platform-roadmap">X11 and Wayland ↗</a>'
                if any(item["path"] == "reports/xfce-rust-behavior-matrix.html"
                       for item in data.get("related_reports", [])) else ""),
        "DATE": esc(data["review_date"]), "VERSION": esc(data["hextk_version"]),
        "COUNT": str(len(behaviors)), "OPEN": str(len(behaviors) - counts["existing"]),
        "P0": str(sum(row["priority"] == "P0" and row["status"] != "existing" for row in behaviors)),
        "SCORE_RULES": ("Every contract has equal weight. Linked components use their milestone percentage. "
                        "Other rows earn 100% for implemented paths, 50% for partial paths and 0% otherwise. "
                        "Filters leave scores unchanged." if component_links else
                        "All contracts have equal weight. Existing paths earn 100%, partial paths 50% and remaining work 0%. Filters leave scores unchanged."),
        "SCOPE": esc(data["scope"]), "BASELINE": baseline, "LEGEND": legend,
        "STATUS_OPTIONS": status_options, "AREA_OPTIONS": area_options,
        "SECTIONS": ''.join(sections), "GUIDANCE": guidance,
        "HEAD": esc(data["hextk_git_head"]), "EVIDENCE": str(len(evidence)),
        "IMPLEMENTATION_SUMMARY": ''.join(summary_rows),
        "IMPLEMENTATION_OVERALL": f"{implementation_percent(behaviors):.1f}%",
    }
    for key, value in values.items():
        template = template.replace("@@" + key + "@@", value)
    return template


DEFAULT_FOCUS_CARDS = '<div class="focus-grid"><a class="focus-card" href="#area-5" data-focus="Window snapping"><span class="eyebrow">09 contracts · N01–N09</span><h2>Window snapping</h2><p>Reuse native layouts, edge/corner dragging, previews, keyboard transfers, the picker and restore history. Add configurable magnetic snapping and resistance; validate interaction parity.</p></a><a class="focus-card" href="#area-6" data-focus="High DPI"><span class="eyebrow">08 contracts · H01–H08</span><h2>High DPI</h2><p>Preserve exact fractional scaling and one policy owner. Extend evidence across every plugin, popup, asset, renderer and output transition, including retained-client limits.</p></a><a class="focus-card color" href="#area-7" data-focus="Unified color profiles"><span class="eyebrow">09 contracts · C01–C09</span><h2>Unified color profiles</h2><p>Build one per-output ICC policy and transform contract across CPU, Vulkan, WM and desktop surfaces, with calibration ownership and coherent color/DPI transitions.</p></a></div>'


PLATFORM_STYLE = '''.component-links{font-size:12px;margin-top:6px;font-weight:600}
.platform-scores{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,240px),1fr));gap:12px}
.platform-scores>div{background:#f1f6f6;border-radius:6px;padding:14px 18px}
.platform-scores progress{width:100%}
.platform-scores p{margin:8px 0 0}
.platforms table{width:100%;min-width:680px;border-collapse:collapse;font-size:13px;text-align:left}
.platforms th,.platforms td{padding:12px 14px;border-bottom:1px solid var(--line)}
.platforms thead{background:#e7eef1}
.platforms tbody th{width:20%}
.platforms td:last-child{width:60%}
.platforms td div{font-size:12px;margin-top:6px}
.platforms tr:target{background:#fff6db}
.platforms summary{cursor:pointer;font-weight:650}
@media print{.guide.platforms{break-inside:auto}.platforms tr{break-inside:avoid}}'''


HTML_TEMPLATE = r'''<!doctype html>
<!-- Module: hex_toolkit.reports.xfce_rust_behavior_matrix
Purpose: Present source-backed behavior contracts and remaining Rust implementation work.
Created: 2026-12-06
Architecture: Generated offline from @@DATA_PATH@@ by tools/xfce_behavior_matrix.py. -->
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light"><title>@@BROWSER_TITLE@@</title>
<style>
:root{--ink:#172a39;--muted:#536775;--paper:#f2f5f5;--line:#d6e0e4;--navy:#102d3e;--teal:#087f80;--blue:#1f5f9b}
*{box-sizing:border-box}html{scroll-behavior:smooth;scroll-padding-top:180px}body{margin:0;background:var(--paper);color:var(--ink);font:14px/1.55 system-ui,-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif}a{color:var(--blue);text-underline-offset:3px}a:hover{color:var(--teal)}button,input,select{font:inherit}button,select{cursor:pointer}button:focus-visible,input:focus-visible,select:focus-visible,a:focus-visible,summary:focus-visible{outline:3px solid #0c9193;outline-offset:3px}button{border:1px solid #9fb3bf;border-radius:6px;background:white;padding:8px 12px;color:var(--ink)}button:hover{background:#e8f3f4}.container{max-width:1660px;margin:auto;padding:0 40px}.hero{background:var(--navy);color:#fff;border-top:5px solid #32c5bb;padding:37px 0 35px}.hero .eyebrow{color:#86e0d5}.eyebrow{display:block;font-size:11px;font-weight:750;text-transform:uppercase;letter-spacing:1.9px;color:var(--teal)}.hero-top{display:flex;justify-content:space-between;align-items:center;gap:20px}.snapshot{font-size:12px;color:#b6ccd6}h1{font-size:clamp(30px,3.8vw,52px);line-height:1.12;font-weight:650;letter-spacing:-1.8px;margin:20px 0 14px}.subtitle{font-size:17px;color:#c5d9e1;max-width:920px;margin:0}.hero-bottom{display:flex;gap:40px;align-items:end;justify-content:space-between;margin-top:30px}.metrics{display:flex;gap:38px}.metric b{display:block;font-size:31px;line-height:1.2;font-weight:650}.metric span{font-size:12px;color:#b8cfd8}.hero-actions{display:flex;gap:10px}.hero-actions a,.hero-actions button{font-size:12px;color:#d7edf2;background:#1b4154;border:1px solid #527182;padding:9px 13px;text-decoration:none;border-radius:5px}.hero-actions button:hover,.hero-actions a:hover{background:#285567}.intro{padding-top:28px}.callout{border-left:4px solid #b3791e;background:#fff7e7;padding:15px 20px;border-radius:0 7px 7px 0}.callout p{margin:0 0 5px}.callout p:last-child{margin:0}.scope{color:var(--muted);max-width:1280px;margin:20px 0}.focus-grid{display:grid;grid-template-columns:repeat(3,1fr);gap:16px;margin:22px 0}.focus-card{display:block;padding:20px;border:1px solid var(--line);border-radius:9px;background:#fff;text-decoration:none;color:var(--ink);border-top:3px solid var(--teal)}.focus-card h2{font-size:19px;letter-spacing:-.4px;margin:7px 0 9px}.focus-card p{font-size:13px;color:var(--muted);margin:0}.focus-card:hover{border-color:#40999c;box-shadow:0 3px 12px #102d3e0b}.focus-card.color{border-top-color:#9668b0}.baseline{margin:22px 0;background:#fff;border:1px solid var(--line);border-radius:8px;padding:14px 18px}.baseline>summary{font-weight:650;cursor:pointer}.baseline table{width:100%;border-collapse:collapse;font-size:12px;margin:12px 0}.baseline th,.baseline td{text-align:left;vertical-align:top;border-bottom:1px solid var(--line);padding:10px}.baseline th{width:240px}.baseline p{font-size:12px;color:var(--muted)}code{font-family:ui-monospace,SFMono-Regular,Consolas,monospace;font-size:11px;overflow-wrap:anywhere}.hash{display:block;margin-top:7px}.controls{position:sticky;top:0;z-index:3;background:#f2f5f5f7;backdrop-filter:blur(12px);border-top:1px solid var(--line);border-bottom:1px solid var(--line);padding:17px 0 12px}.filter-grid{display:grid;grid-template-columns:2fr 1.3fr 1fr 1fr auto;gap:12px;align-items:end}.control-label{display:block;font-size:10px;text-transform:uppercase;letter-spacing:1.3px;font-weight:750;color:var(--muted);margin-bottom:5px}.filter-grid input,.filter-grid select{width:100%;height:39px;border:1px solid #b7c8d0;border-radius:5px;background:white;color:var(--ink);padding:7px 9px}.filter-bottom{display:flex;justify-content:space-between;align-items:center;gap:12px;margin-top:11px;font-size:12px}.filter-bottom label{cursor:pointer;display:flex;align-items:center;gap:7px}.result-count{font-weight:650;color:var(--teal)}.legend{display:flex;gap:17px;flex-wrap:wrap;margin:18px 0 0}.legend-item{font-size:12px;color:var(--muted);display:flex;align-items:center;gap:6px}.badge{display:inline-block;width:fit-content;border-radius:4px;padding:3px 7px;font-size:10px;font-weight:750;line-height:1.35;white-space:nowrap}.partial{background:#fff0d3;color:#7a4d06}.gap{background:#f9e5e0;color:#9d3628}.existing{background:#dcf1ea;color:#176348}.retained{background:#e4ecfa;color:#345991}.source-needed{background:#eee7f5;color:#71508b}.matrix-section{margin:30px 0;scroll-margin-top:170px}.section-heading{display:flex;justify-content:space-between;align-items:end;margin:0 0 13px}.section-heading h2{font-size:24px;letter-spacing:-.6px;margin:5px 0 0;line-height:1.2}.section-count{font-size:12px;color:var(--muted);padding-bottom:2px}.table-wrap{overflow-x:auto;border:1px solid var(--line);border-radius:8px;background:white}.matrix{width:100%;border-collapse:collapse;table-layout:fixed;font-size:13px}.matrix thead{background:#e7eef1;color:#3d5564}.matrix thead th{text-align:left;font-size:10px;text-transform:uppercase;letter-spacing:.75px;font-weight:750;padding:13px 14px;border-bottom:1px solid #bdcfd8}.matrix tbody td,.matrix tbody th{border-bottom:1px solid #e0e7eb;padding:17px 14px;vertical-align:top;overflow-wrap:anywhere}.matrix tbody th{font-weight:400;text-align:left;background:#f9fbfc}.matrix tbody tr:last-child>*{border-bottom:0}.matrix tbody tr:hover>td{background:#f8fbfc}.matrix strong{display:block;font-size:13px;line-height:1.4;margin-bottom:8px}.matrix p{margin:7px 0}.matrix .edge{font-size:11px;color:var(--muted);border-top:1px solid #e7ecef;padding-top:7px}.field{font-weight:700;color:#49616f}.row-id{font-size:14px;display:block;font-family:ui-monospace,Consolas,monospace;font-weight:750;text-decoration:none;margin-bottom:8px;color:var(--ink)}.priority{display:block;font-size:10px;font-weight:750;margin-bottom:7px;color:#6d7e89}.priority.P0{color:#9d4b26}.source-link{display:block;font-size:10px;line-height:1.55;overflow-wrap:anywhere;margin-bottom:8px}.matrix details{margin-top:12px}.matrix summary{font-size:10px;color:var(--muted);cursor:pointer}.matrix details[open] summary{margin-bottom:8px}.kind,.not-run{display:block;font-size:10px;line-height:1.4;color:#73818a;margin-top:11px}.kind{color:#77568e}.deps{font-size:10px;color:var(--muted);margin-top:12px;padding-top:8px;border-top:1px solid #e4ebee}.deps a{white-space:nowrap}.muted{color:var(--muted);font-size:11px}.definitions{font-size:12px;color:var(--muted);margin:14px 0}.guide{padding:22px 25px;margin:20px 0;border:1px solid var(--line);border-radius:8px;background:#fff}.guide h2{font-size:20px;margin:0 0 16px;letter-spacing:-.4px}.guide p{font-size:13px;max-width:1240px;color:#425967;margin:12px 0}.empty{text-align:center;padding:70px 20px;background:white;border:1px solid var(--line);border-radius:8px;margin:30px 0;color:var(--muted)}footer{padding:28px 0 40px;border-top:1px solid var(--line);margin-top:30px;color:var(--muted);font-size:12px}footer p{margin:8px 0}.sr-only{position:absolute;width:1px;height:1px;padding:0;margin:-1px;overflow:hidden;clip:rect(0,0,0,0);white-space:nowrap;border:0}[hidden]{display:none!important}tr:target>*{background:#e4f4f4!important}noscript p{padding:15px;background:#fff0d3}
.implementation{min-width:160px}.implementation-value{font-size:22px;font-weight:750;letter-spacing:-.5px;color:var(--teal);display:block;font-variant-numeric:tabular-nums}progress{display:block;width:160px;height:7px;margin-top:6px;border:0;border-radius:5px;overflow:hidden;background:#deeaeb;accent-color:var(--teal)}progress::-webkit-progress-bar{background:#deeaeb;border-radius:5px}progress::-webkit-progress-value{background:var(--teal);border-radius:5px}progress::-moz-progress-bar{background:var(--teal);border-radius:5px}.section-meta{text-align:right;flex-shrink:0}.section-meta progress{margin-left:auto}.implementation-note{display:block;font-size:10px;color:var(--muted);margin:6px 0}.section-count{display:block}.row-implementation{display:block;font-size:10px;font-weight:650;color:var(--muted);margin-top:9px}.progress-summary{width:100%;border-collapse:collapse;min-width:650px}.progress-summary th,.progress-summary td{padding:13px 16px;text-align:left;border-bottom:1px solid var(--line);vertical-align:middle;font-size:12px}.progress-summary thead th{background:#e7eef1;font-size:10px;text-transform:uppercase;letter-spacing:.7px}.progress-summary tbody th{width:35%;font-weight:650}.progress-summary tbody td:nth-child(2){width:190px}.progress-summary tr:last-child>*{border-bottom:0}.overall{display:inline-block;font-size:13px;letter-spacing:0;font-weight:650;color:var(--teal);margin-left:15px}.implementation-summary .eyebrow{margin-bottom:8px}
@media(min-width:1500px){.matrix{font-size:13px}.matrix strong{font-size:14px}.source-link{font-size:11px}}
@media(max-width:900px){.container{padding:0 20px}.hero-top,.hero-bottom{align-items:start;flex-direction:column;gap:17px}.hero{padding:25px 0}.focus-grid{grid-template-columns:1fr}.filter-grid{grid-template-columns:1fr 1fr}.search-control{grid-column:1/-1}.filter-grid button{height:39px}.controls{position:static}.legend{gap:10px}html{scroll-padding-top:15px}.matrix-section{scroll-margin-top:15px}.hero-bottom{margin-top:22px}.metrics{gap:25px}.metric b{font-size:26px}.section-heading h2{font-size:21px}.section-heading{align-items:start;gap:10px}.section-meta{max-width:160px}.section-meta .implementation{min-width:110px}.section-meta progress{width:110px}.section-meta .implementation-value{font-size:20px}.section-count{white-space:nowrap}.filter-bottom{align-items:start}.baseline th{width:150px}}
@media print{@page{size:A3 landscape;margin:12mm}body{background:#fff;font-size:11px}.container{max-width:none;padding:0}.hero{background:#fff!important;color:#102d3e;padding:10px 0 20px;border-top:3px solid #102d3e}.hero .eyebrow,.subtitle,.snapshot,.metric span{color:#425967}.hero-actions,.controls,.legend,.focus-grid,.baseline,.definitions{display:none}.implementation-summary{break-inside:avoid}.progress-summary{min-width:0}.implementation-value{font-size:16px}.section-meta progress{height:5px}.implementation-summary .table-wrap{overflow:visible}.metrics{gap:35px}.metric b{font-size:24px}h1{font-size:32px}.intro{padding-top:15px}.callout{background:#fff;border:1px solid #aaa;border-left:3px solid #aaa}.matrix{min-width:0;font-size:9px}.matrix strong{font-size:10px}.matrix tbody td,.matrix tbody th{padding:10px 8px}.source-link{font-size:8px}.table-wrap{overflow:visible}.matrix thead{display:table-header-group}.matrix tr{break-inside:avoid}.matrix-section{margin:20px 0}.section-heading h2{font-size:19px}.guide{break-inside:avoid}.guide p{font-size:11px}.hero-bottom{margin-top:12px}.source-link{text-decoration:none}details{display:none}.not-run{font-size:8px}}
@@PLATFORM_STYLE@@
.hero-actions{flex-wrap:wrap}
.matrix{min-width:0}
.matrix th:nth-child(1){width:106px}
.matrix th:nth-child(2){width:30%}
.matrix th:nth-child(3){width:auto}
.matrix tbody td,.matrix tbody th{padding:12px 16px}
.matrix .row-id{margin:0 0 4px}
.matrix .badge{font-size:12px;font-variant-numeric:tabular-nums}
.matrix .priority{display:block;margin:5px 0 0}
.matrix strong{margin-bottom:0}
.matrix .comment,.platforms .comment{margin:0;max-height:6em;line-height:1.5;display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:4;overflow:hidden}
.matrix .notes{margin-top:5px}
.matrix .notes>summary{font-size:12px;color:var(--blue);font-weight:600}
.matrix .notes[open]>summary{margin:6px 0}
.matrix .notes[open]{border-top:1px solid var(--line)}
.matrix .notes h3{font-size:12px;margin:12px 0 3px}
.matrix .notes p{white-space:pre-line}
.matrix .notes .source-link{font-size:11px}
.matrix .notes details{margin-top:6px}
.matrix .notes details summary{font-size:12px}
.matrix .notes .not-run{color:var(--muted)}
.guide>summary{cursor:pointer;font-weight:650}
.guide>summary+h2{margin-top:14px}
@media(max-width:760px){
 .matrix thead{display:none}
 .matrix,.matrix tbody,.matrix th,.matrix td{display:block}
 .matrix tbody tr:not([hidden]){display:grid;grid-template-columns:76px minmax(0,1fr);border-bottom:1px solid var(--line)}
 .matrix tbody tr>*:nth-child(n){width:auto;border:none;padding:9px}
 .matrix tbody th{grid-row:1/3}
 .matrix tbody td:last-child{grid-column:2;padding-top:0}
 .matrix .priority{display:block;margin:5px 0 0}
 .section-heading{flex-wrap:wrap}
 .platforms table{min-width:0}
 .platforms tr{display:grid;grid-template-columns:1fr 52px 68px}
 .platforms tr>*:nth-child(n){width:auto;padding:8px}
 .platforms tr td:last-child{grid-column:1/-1}
 .platforms thead th:last-child{display:none}
}
@media print{.matrix .comment,.platforms .comment{display:block;max-height:none;overflow:visible}.matrix .notes{display:none}}
</style></head><body>
<header class="hero"><div class="container"><div class="hero-top"><span class="eyebrow">Hexface / Desktop engineering</span><span class="snapshot">Source review · @@DATE@@ · HexTk @@VERSION@@</span></div><h1>@@TITLE@@</h1><p class="subtitle">@@SUBTITLE@@</p><div class="hero-bottom"><div class="metrics"><div class="metric"><b>@@COUNT@@</b><span>behavior contracts</span></div><div class="metric"><b>@@OPEN@@</b><span>remaining / discovery</span></div><div class="metric"><b>@@P0@@</b><span>open P0 contracts</span></div><div class="metric"><b>@@SOURCE_COUNT@@</b><span>frozen source releases</span></div></div><div class="hero-actions">@@PLATFORM_LINK@@<a href="@@DATA_NAME@@">Canonical JSON ↗</a>@@RELATED_REPORTS@@<button id="print" type="button">Print / save PDF</button></div></div></div></header>
<main><div class="container intro"><p class="scope">Open <strong>Details</strong> for requirements, acceptance checks and evidence. Full upstream parity remains unverified.</p>
@@PLATFORM_SECTION@@<section class="implementation-summary guide" aria-labelledby="implementation-heading"><span class="eyebrow">Implementation · testing excluded</span><h2 id="implementation-heading">@@SUMMARY_HEADING@@ <span class="overall">@@IMPLEMENTATION_OVERALL@@ overall</span></h2><div class="table-wrap"><table class="progress-summary"><thead><tr><th scope="col">Matrix</th><th scope="col">Implementation</th><th scope="col">Coverage</th></tr></thead><tbody>@@IMPLEMENTATION_SUMMARY@@</tbody></table></div><p class="muted">@@SCORING_NOTE@@</p><details><summary>Scope and scoring</summary><p>@@SCORE_RULES@@</p><p>@@SCOPE@@</p></details></section>
@@FOCUS_CARDS@@
<details class="baseline"><summary>Frozen source baseline & provenance · @@EVIDENCE@@ evidence files</summary><table><tbody>@@BASELINE@@</tbody></table><p>Each cited upstream file is checked byte-for-byte against its downloaded archive. Archive hashes identify local downloads; they do not establish upstream signature verification. Patched <code>work/xfce-native/src</code> and build trees are excluded. Run <code>python3 tools/fetch_references.py</code> to restore ignored reference trees for verification.</p><p>Inspected HexTk commit: <code>@@HEAD@@</code>. Evidence hashes also pin the inspected working-tree files.</p></details></div>
<div class="controls"><div class="container"><div class="filter-grid"><label class="search-control"><span class="control-label">Search behavior / work / acceptance</span><input id="search" type="search" placeholder="@@SEARCH_PLACEHOLDER@@" autocomplete="off"></label><label><span class="control-label">Matrix area</span><select id="area"><option value="">All areas</option>@@AREA_OPTIONS@@</select></label><label><span class="control-label">Status</span><select id="status"><option value="">All statuses</option>@@STATUS_OPTIONS@@</select></label><label><span class="control-label">Priority</span><select id="priority"><option value="">All priorities</option><option>P0</option><option>P1</option><option>P2</option></select></label><button id="reset" type="button">Reset filters</button></div><div class="filter-bottom"><label><input id="existing" type="checkbox" checked> Include completed native paths</label><span class="result-count" id="result-count" aria-live="polite"></span></div></div></div>
<div class="container"><noscript><p>JavaScript is disabled: all contracts, including existing native paths, are shown. Use browser search to navigate.</p></noscript><div class="legend">@@LEGEND@@</div><div id="empty" class="empty" hidden>No contracts match these filters. Try another area, status or search term.</div>@@SECTIONS@@
@@GUIDANCE@@
<details class="guide"><summary>Maintaining this report</summary><p>Edit <a href="@@DATA_NAME@@">the canonical JSON</a>, then run <code>@@COMMAND@@ --render</code> and <code>@@COMMAND@@ --check</code>. The generator validates IDs, required contracts, dependencies, exact file hashes, source line anchors, archive membership and report freshness.</p><p>Source links point to local repository files and carry line anchors. Rust links use the checkout; upstream links open the exact official release archive. Local line anchors may require a source viewer. Validation does not build HexTk, run GUI tests, change live desktop settings or update historical behavior/test catalogs.</p></details>
<footer><span class="eyebrow">Hexface / Port planning artifact</span><p>Generated offline from local reference releases. No external scripts, fonts or network requests. Print uses the currently filtered contract set.</p><p>Minimum-desktop roadmap delivery values describe a narrower scope than full upstream parity. This report leaves those historical values unchanged.</p></footer></div></main>
<script>
'use strict';
const rows = Array.from(document.querySelectorAll('.matrix tbody tr'));
const sections = Array.from(document.querySelectorAll('.matrix-section'));
const controls = Object.fromEntries(['search','area','status','priority','existing'].map(id=>[id,document.getElementById(id)]));
function applyFilters(){
 const terms=controls.search.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
 let total=0;
 for(const row of rows){
  const s=row.dataset.status;
  const state=(!controls.status.value||s===controls.status.value)&&
   (controls.existing.checked||s!=='existing'||controls.status.value==='existing')&&
   (!controls.area.value||row.dataset.area===controls.area.value)&&
   (!controls.priority.value||row.dataset.priority===controls.priority.value)&&
   terms.every(term=>row.dataset.search.toLowerCase().includes(term));
  row.hidden=!state;if(state)total++;
 }
 for(const section of sections){
  const count=section.querySelectorAll('tbody tr:not([hidden])').length;
  section.hidden=count===0;
  section.querySelector('.section-count').textContent=count+' shown / '+section.querySelectorAll('tbody tr').length+' contracts';
 }
 document.getElementById('result-count').textContent=total+' of '+rows.length+' contracts shown';
 document.getElementById('empty').hidden=total!==0;
}
function reset(){controls.search.value='';controls.area.value='';controls.status.value='';controls.priority.value='';controls.existing.checked=true;applyFilters();}
function revealRow(id){
 const target=document.getElementById(id);
 if(!target||!target.matches('.matrix tbody tr'))return;
 reset();controls.area.value=target.dataset.area;controls.existing.checked=true;applyFilters();
 target.scrollIntoView({block:'center'});
}
Object.values(controls).forEach(control=>control.addEventListener('input',applyFilters));
document.getElementById('reset').addEventListener('click',reset);
document.getElementById('print').addEventListener('click',()=>window.print());
document.querySelectorAll('[data-focus]').forEach(link=>link.addEventListener('click',event=>{
 event.preventDefault();reset();controls.area.value=link.dataset.focus;controls.existing.checked=true;applyFilters();
 document.querySelector('.matrix-section:not([hidden])').scrollIntoView({block:'start'});
}));
document.querySelectorAll('.dependency').forEach(link=>link.addEventListener('click',()=>revealRow(link.hash.slice(1))));
window.addEventListener('hashchange',()=>revealRow(location.hash.slice(1)));
applyFilters();if(location.hash)revealRow(location.hash.slice(1));
</script></body></html>
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--render", action="store_true")
    mode.add_argument("--check", action="store_true")
    parser.add_argument("--data", type=Path, default=DATA)
    parser.add_argument("--output", type=Path, default=DOCUMENT)
    arguments = parser.parse_args()
    data_path = arguments.data.resolve()
    document_path = arguments.output.resolve()
    assert data_path.is_relative_to(ROOT) and document_path.is_relative_to(ROOT)
    assert data_path.parent == document_path.parent, "Report and canonical JSON must share a directory"
    data = json.loads(data_path.read_text())
    validate(data)
    document = render(data, data_path, document_path)
    if arguments.render:
        document_path.write_text(document)
    else:
        assert document_path.read_text() == document, "Stale roadmap: run --render"
    print(f"Validated {len(data['behaviors'])} behaviors, {len(data['evidence'])} evidence files and {len(data['baseline'])} source archives.")


if __name__ == "__main__":
    main()
