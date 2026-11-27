#!/usr/bin/env python3
"""Compare the vendor's current Mac action IDs and settings fragments to the frozen inventory."""

from collections import Counter
import csv
from pathlib import Path
import sys
from urllib.request import urlopen

from lxml import html


def main():
    inventory = Path(__file__).resolve().parents[2] / "tests/fixtures/mac-parity.tsv"
    with inventory.open() as source:
        rows = list(csv.DictReader(source, delimiter="\t"))
    passed = True
    for kind, page in (("action", "mac-actions"), ("setting", "mac-settings")):
        url = "https://www.superlogical.com/rex/docs/reference/" + page
        with urlopen(url, timeout=20) as response:
            doc = html.fromstring(response.read())
        anchors = doc.xpath(f"//main//tr/td/span[starts-with(@id, '{kind}-')]")
        if kind == "action":
            actual = [
                a.xpath("string(ancestor::tr[1]/td[2]/code[1])").strip()
                for a in anchors
            ]
        else:
            actual = [a.get("id") for a in anchors]
        expected = [r["id"] for r in rows if r["kind"] == kind]
        if (
            actual
            and Counter(actual) == Counter(expected)
            and len(set(actual)) == len(actual)
            and all(actual)
        ):
            print(f"{len(actual)} {kind} IDs match {url}")
            continue
        passed = False
        print(f"Review the {kind} reference at {url}", file=sys.stderr)
        for name, count in sorted((Counter(actual) - Counter(expected)).items()):
            print(f"  added or duplicated ({count}): {name!r}", file=sys.stderr)
        for name, count in sorted((Counter(expected) - Counter(actual)).items()):
            print(f"  removed ({count}): {name!r}", file=sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
