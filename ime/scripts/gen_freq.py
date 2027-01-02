#!/usr/bin/env python3
"""Regenerate src/freq.rs from the arch-wiki text dump."""

import collections
import gzip
import pathlib
import sys

CORPUS = pathlib.Path("/usr/share/doc/arch-wiki/text/arch-wiki.txt.gz")


def main() -> None:
    if not CORPUS.exists():
        sys.exit(f"{CORPUS} not found (install the arch-wiki package)")
    counts = collections.Counter()
    with gzip.open(CORPUS, "rt", encoding="utf-8", errors="ignore") as stream:
        for chunk in iter(lambda: stream.read(1 << 20), ""):
            for ch in chunk:
                if "a" <= ch <= "z":
                    counts[ch] += 1
    rows = ",\n    ".join(f"('{ch}', {counts[ch]})" for ch in "abcdefghijklmnopqrstuvwxyz")
    out = pathlib.Path(__file__).resolve().parent.parent / "src" / "freq.rs"
    out.write_text(
        "//! Letter counts from the arch-wiki text dump.\n"
        "//! Regenerate with `scripts/gen_freq.py`; do not edit by hand.\n"
        "\n"
        "pub const LETTER_COUNTS: [(char, u64); 26] = [\n"
        f"    {rows},\n"
        "];\n"
    )
    print(f"wrote {out} ({sum(counts.values())} letters)")


if __name__ == "__main__":
    main()
