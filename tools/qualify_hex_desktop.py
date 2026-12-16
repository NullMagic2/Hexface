#!/usr/bin/env python3
"""Module: hexface.tools.qualify_hex_desktop
Purpose: Verify the fixed contract inventory and record an explicit independent acceptance boundary.
Created: 2026-12-10
Architecture: Read-only frozen/source evidence and isolated trace receipts qualify stated scopes;
code implementation, observed tests and unqualified release/hardware gates remain separate.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
ASSERTIONS = {
    "one-private-desktop-owner", "reload-retains-selection",
    "quit-releases-selections-and-service", "user-data-preserved",
}


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def load(path):
    return json.loads(path.read_text())


def inventory(root, traces):
    matrix = load(root / "milestones/hex-desktop-milestones.json")
    baseline = load(root / "reports/hex-desktop-source-baseline.json")
    rows = matrix["behaviors"]
    if [r["id"] for r in rows] != [f"XD{i:02}" for i in range(1, 65)]:
        raise ValueError("The fixed 64-contract inventory changed")
    if matrix["implementation_scoring"]["testing_counts"] is not False:
        raise ValueError("Testing cannot earn implementation credit")
    files = {}
    contracts = []
    for row in rows:
        evidence = {}
        for field in ["source_refs", "rust_refs", "test_refs"]:
            items = []
            for reference in row[field]:
                record = matrix["evidence"][reference["file"]]
                path = (root / record["path"]).resolve()
                if not path.is_relative_to(root.resolve()):
                    raise ValueError("Evidence escaped the repository")
                anchor = record["anchors"][reference["anchor"]]
                if "revision" in record:
                    from xfce_behavior_matrix import evidence_bytes
                    content = evidence_bytes(root, record)
                else:
                    content = path.read_bytes()
                if hashlib.sha256(content).hexdigest() != record["sha256"]:
                    raise ValueError(f"Changed evidence: {record['path']}")
                if anchor["text"] not in content.decode().splitlines()[anchor["line"] - 1]:
                    raise ValueError(f"Missing evidence anchor: {anchor}")
                files[record["path"]] = record["sha256"]
                items.append({"path": record["path"], **anchor})
            evidence[field] = items
        if row["status"] == "existing" and not all(evidence.values()):
            raise ValueError(f"Implemented contract lacks source, code or test evidence: {row['id']}")
        contracts.append({"id": row["id"], "behavior": row["behavior"],
                          "kind": row["contract_kind"], "status": row["status"],
                          "acceptance": "scoped observations; full differential not inferred",
                          "evidence": evidence})
    receipt = load(traces)
    engines = receipt["traces"]
    if receipt["schema_version"] != 1 or {t["engine"] for t in engines} != {"installed-upstream", "rust"} or len(engines) != 2:
        raise ValueError("Two independently executed engine trace receipts are required")
    for trace in engines:
        if not re.fullmatch(r"[0-9a-f]{64}", trace["sha256"]) or not trace["version"].strip():
            raise ValueError("Missing executable/version identity in trace")
        if set(trace["assertions"]) != ASSERTIONS:
            raise ValueError("Incomplete bounded lifecycle assertions")
        if trace["isolation"] != "private Xvfb, session bus, Xfconf and temporary XDG roots":
            raise ValueError("Trace isolation is not qualified")
        if trace["engine"] == "rust" and not all(q["success"] for q in trace["headless_information"]):
            raise ValueError("Rust information-only queries acquired a desktop dependency")
    upstream = next(t for t in engines if t["engine"] == "installed-upstream")
    version = re.search(r"xfdesktop\s+(?:version\s+)?(\d+\.\d+\.\d+)", upstream["version"], re.I)
    if not version:
        raise ValueError("Unqualified upstream executable version")
    return {
        "schema_version": 1,
        "component": "hex-desktop",
        "reference": {"frozen": baseline["baseline"],
                      "executed_upstream_version": version.group(1),
                      "executed_version_matches_frozen": version.group(1) == baseline["baseline"]["version"],
                      "full_frozen_engine_differential": False},
        "trace_receipt_sha256": sha(traces),
        "trace_scope": sorted(ASSERTIONS),
        "trace_trust": "Recorded private test output with executable identities; not cryptographic test attestation",
        "inventory": contracts,
        "files": dict(sorted(files.items())),
        "implementation": {"total": 64, "implemented": sum(r["status"] == "existing" for r in rows),
                           "testing_credit": 0},
        "recovery": [
            "Check bus and display ownership before pending completions/callbacks",
            "Invalidate generation receipts before joining producer workers",
            "Flush the last admitted position document and expose final save errors",
            "Preserve prior complete and foreign data; failed save requires reload",
            "Join publishers before compare-and-release of owned root properties/selections",
            "Treat zero outputs as recoverable suspension; resume through a new surface generation",
        ],
        "intentional_boundaries": [
            "Native Rust/installed HexTk UI; no GTK/Thunarx binary ABI compatibility",
            "Explicit Apply/Reset and guarded migration/recovery preserve user edits",
            "Random cycling corrects last-item/repeat weaknesses; no identical random sequence claim",
            "Unsupported image metadata is a recoverable diagnostic; never a reason to panic",
            "Capabilities describe observations, not operation authorization or I/O completion",
            "Local accessible objects are implemented; external AT-SPI transport is unavailable",
            "XD57–XD64 cover managed Wayland desktop startup with external compositors. Hexface panel plugins and XSMP restore still require X11.",
        ],
        "release_qualified": False,
        "remaining_release_gates": [
            "Full frozen xfdesktop 4.20.3 event-history/visual engine differential",
            "Physical multi-output input/DPI/color and actual login/deployment qualification",
            "Installed SDK rapid-release XDND timing and external AT-SPI transport",
            "Native panel, session restore, general preferences, layout and media consumers, XWayland bridge and a Hexface compositor",
        ],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--traces", type=Path, default=ROOT / "reports/hex-desktop-acceptance-traces.json")
    parser.add_argument("--output", type=Path, default=ROOT / "reports/hex-desktop-acceptance.json")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    try:
        result = inventory(ROOT, args.traces)
        if args.check:
            if load(args.output) != result:
                raise ValueError("Acceptance inventory is stale; regenerate after validating evidence")
        else:
            args.output.write_text(json.dumps(result, indent=2, ensure_ascii=False) + "\n")
    except (OSError, ValueError, KeyError, IndexError) as error:
        raise SystemExit(f"hex-desktop qualification: {error}") from error
    print(f"Verified {result['implementation']['implemented']}/64 implementation records; bounded independent traces only; release not qualified; testing credit 0.")


if __name__ == "__main__":
    main()
