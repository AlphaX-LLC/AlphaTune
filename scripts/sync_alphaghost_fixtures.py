#!/usr/bin/env python3
"""Sync golden test fixtures, INIs, ecu_targets.json, and clean-room binaries from alphaGhost."""

import argparse
import hashlib
import json
import shutil
import subprocess
import sys
from pathlib import Path

GOLDEN_TRACES = [
    (
        "console_plugin/adapter-openport/src/test/resources/golden/openport2/frame_parse.trace",
        "crates/libretune-core/tests/fixtures/alphaghost/golden/openport2/frame_parse.trace",
    ),
    (
        "console_plugin/core/src/test/resources/golden/ecu_auth/login_ok.trace",
        "crates/libretune-core/tests/fixtures/alphaghost/golden/ecu_auth/login_ok.trace",
    ),
    (
        "console_plugin/core/src/test/resources/golden/ecu_auth/login_wrong_pw.trace",
        "crates/libretune-core/tests/fixtures/alphaghost/golden/ecu_auth/login_wrong_pw.trace",
    ),
    (
        "console_plugin/core/src/test/resources/golden/ecu_auth/login_locked_out.trace",
        "crates/libretune-core/tests/fixtures/alphaghost/golden/ecu_auth/login_locked_out.trace",
    ),
    (
        "console_plugin/core/src/test/resources/golden/ecu_auth/login_old_fw.trace",
        "crates/libretune-core/tests/fixtures/alphaghost/golden/ecu_auth/login_old_fw.trace",
    ),
    (
        "console_plugin/core/src/test/resources/golden/ecu_auth/login_h8_proto2.trace",
        "crates/libretune-core/tests/fixtures/alphaghost/golden/ecu_auth/login_h8_proto2.trace",
    ),
    (
        "console_plugin/target-mitsu-sh705x/src/test/resources/golden/mitsu_boot/write_tune_slot.trace",
        "crates/libretune-core/tests/fixtures/alphaghost/golden/mitsu_boot/write_tune_slot.trace",
    ),
    (
        "console_plugin/target-mitsu-sh705x/src/test/resources/golden/mitsu_boot/vpp_refused.trace",
        "crates/libretune-core/tests/fixtures/alphaghost/golden/mitsu_boot/vpp_refused.trace",
    ),
    (
        "console_plugin/target-mitsu-h8539/src/test/resources/golden/h8539/tune_slot.trace",
        "crates/libretune-core/tests/fixtures/alphaghost/golden/h8539/tune_slot.trace",
    ),
    (
        "console_plugin/target-mitsu-h8539/src/test/resources/golden/h8539/stock_entry_identify.trace",
        "crates/libretune-core/tests/fixtures/alphaghost/golden/h8539/stock_entry_identify.trace",
    ),
]

INIS = [
    (
        "reference/generated/speeduino_sh7055.ini",
        "crates/libretune-core/tests/fixtures/alphaghost/inis/speeduino_sh7055.ini",
    ),
    (
        "reference/generated/speeduino_sh7052_eclipse.ini",
        "crates/libretune-core/tests/fixtures/alphaghost/inis/speeduino_sh7052_eclipse.ini",
    ),
    (
        "reference/generated/speeduino_mitsu_h8539.ini",
        "crates/libretune-core/tests/fixtures/alphaghost/inis/speeduino_mitsu_h8539.ini",
    ),
    (
        "reference/generated/speeduino_c167_simk41.ini",
        "crates/libretune-core/tests/fixtures/alphaghost/inis/speeduino_c167_simk41.ini",
    ),
]

ASSETS = [
    (
        "tools/openport/kernel/kernel_FFFF7000.bin",
        "crates/libretune-core/assets/alphaghost/kernel_FFFF7000.bin",
    ),
    (
        "boards/h8/mitsu_h8539/build/loader.bin",
        "crates/libretune-core/assets/alphaghost/loader.bin",
    ),
]


def git_head_commit(repo_dir: Path) -> str:
    return (
        subprocess.check_output(
            ["git", "-C", str(repo_dir), "rev-parse", "HEAD"],
            text=True,
        )
        .strip()
    )


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def copy_items(src_repo: Path, repo_root: Path, items: list[tuple[str, str]]) -> list[dict]:
    entries = []
    for src_rel, dst_rel in items:
        src_path = src_repo / src_rel
        dst_path = repo_root / dst_rel
        if not src_path.is_file():
            raise SystemExit(f"Missing source file: {src_path}")
        dst_path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(src_path, dst_path)
        digest = sha256_file(dst_path)
        entries.append(
            {
                "source_path": src_rel,
                "dest_path": dst_rel,
                "sha256": digest,
                "size_bytes": dst_path.stat().st_size,
            }
        )
        print(f"Synced {dst_rel} (sha256={digest})")
    return entries


def write_manifest(manifest_path: Path, repo_root: Path, commit: str, entries: list[dict]) -> None:
    manifest_path.parent.mkdir(parents=True, exist_ok=True)
    manifest = {
        "source_repo": "alphaGhost",
        "source_commit": commit,
        "files": entries,
    }
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(f"Wrote {manifest_path.relative_to(repo_root)} (commit={commit})")


def main() -> None:
    repo_root = Path(__file__).resolve().parent.parent
    default_src = repo_root.parent / "alphaGhost"

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--alpha-ghost",
        type=Path,
        default=default_src,
        help=f"Path to alphaGhost repository (default: {default_src})",
    )
    args = parser.parse_args()

    src_repo = args.alpha_ghost.resolve()
    if not src_repo.is_dir():
        raise SystemExit(f"alphaGhost repository not found at {src_repo}")

    commit = git_head_commit(src_repo)

    # 1. Dump ecu_targets.json
    ecu_targets_script = src_repo / "tools/ecu_targets.py"
    if not ecu_targets_script.is_file():
        raise SystemExit(f"Missing ecu_targets.py: {ecu_targets_script}")
    ecu_targets_rel = "crates/libretune-core/tests/fixtures/alphaghost/ecu_targets.json"
    ecu_targets_dst = repo_root / ecu_targets_rel
    ecu_targets_dst.parent.mkdir(parents=True, exist_ok=True)
    ecu_targets_json = subprocess.check_output(
        [sys.executable, str(ecu_targets_script), "--dump-json"],
        text=True,
    )
    ecu_targets_dst.write_text(ecu_targets_json, encoding="utf-8")
    ecu_targets_entry = {
        "source_path": "tools/ecu_targets.py --dump-json",
        "dest_path": ecu_targets_rel,
        "sha256": sha256_file(ecu_targets_dst),
        "size_bytes": ecu_targets_dst.stat().st_size,
    }
    print(f"Generated {ecu_targets_rel} (sha256={ecu_targets_entry['sha256']})")

    # 2. Sync golden traces & INIs
    trace_entries = copy_items(src_repo, repo_root, GOLDEN_TRACES)
    ini_entries = copy_items(src_repo, repo_root, INIS)

    # 3. Sync clean-room assets
    asset_entries = copy_items(src_repo, repo_root, ASSETS)

    # 4. Write MANIFEST.json files
    write_manifest(
        repo_root / "crates/libretune-core/tests/fixtures/alphaghost/MANIFEST.json",
        repo_root,
        commit,
        [ecu_targets_entry, *trace_entries, *ini_entries],
    )
    write_manifest(
        repo_root / "crates/libretune-core/tests/fixtures/alphaghost/golden/openport2/MANIFEST.json",
        repo_root,
        commit,
        [trace_entries[0]],
    )
    write_manifest(
        repo_root / "crates/libretune-core/assets/alphaghost/MANIFEST.json",
        repo_root,
        commit,
        asset_entries,
    )


if __name__ == "__main__":
    main()
