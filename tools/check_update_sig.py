#!/usr/bin/env python3
"""Check that an updater signature was made with the app's updater key.

    python3 -I tools/check_update_sig.py <file.sig> [<file.sig> ...]

The public key is read from app/src-tauri/tauri.conf.json (plugins.updater.pubkey). Both the key and a Tauri signature
are base64 of minisign text; the second line's base64 blob starts with the algorithm (2 bytes) and the key id (8
bytes). A signature whose key id differs from the public key's (another key on this machine) is refused, since every
installed app would reject that update. This checks the key, not the bytes: the bundler made the signature itself.
"""
import base64
import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent


def key_id(minisign_b64: str) -> bytes:
    text = base64.b64decode(minisign_b64.strip()).decode("utf-8")
    lines = [l for l in text.splitlines() if l.strip()]
    if len(lines) < 2 or not lines[0].startswith("untrusted comment:"):
        raise ValueError("not a minisign key or signature")
    blob = base64.b64decode(lines[1])
    if len(blob) < 10:
        raise ValueError("too short")
    return blob[2:10]


def main(paths: list[str]) -> int:
    conf = json.loads((ROOT / "app/src-tauri/tauri.conf.json").read_text())
    want = key_id(conf["plugins"]["updater"]["pubkey"])
    bad = 0
    for p in paths:
        try:
            got = key_id(pathlib.Path(p).read_text())
        except (OSError, ValueError, UnicodeDecodeError) as e:
            print(f"{p}: unreadable signature ({e})", file=sys.stderr)
            bad += 1
            continue
        if got != want:
            print(f"{p}: signed with another key (id {got.hex()}, expected {want.hex()})", file=sys.stderr)
            bad += 1
    return 1 if bad or not paths else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
