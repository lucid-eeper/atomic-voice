"""Packs the OPRA database into opra.txt.gz, which the app carries.

    curl -LO https://raw.githubusercontent.com/opra-project/OPRA/main/dist/database_v1.jsonl
    python make.py database_v1.jsonl

One line per headphone ("P", name), and below it one line per correction: "E", who made it,
how, then its filters (kind, frequency, dB, width). Left out: corrections with more than 12
filters, or with kinds other than shelves and peaks.
"""

import collections, gzip, json, sys
from pathlib import Path

rows = [json.loads(line) for line in open(sys.argv[1], encoding="utf-8")]
vendors = {r["id"]: r["data"]["name"].strip() for r in rows if r["type"] == "vendor"}
kinds = {"low_shelf": "l", "peak_dip": "p", "high_shelf": "h"}
made = collections.defaultdict(list)
skipped = 0
for r in rows:
    if r["type"] != "eq":
        continue
    d, bands = r["data"], r["data"]["parameters"].get("bands", [])
    if not 0 < len(bands) <= 12 or any(b["type"] not in kinds for b in bands):
        skipped += 1
        continue
    text = " ".join(f"{kinds[b['type']]}{b['frequency']:g},{b['gain_db']:g},{b['q']:g}" for b in bands)
    made[d.get("product_id") or r.get("product_id")].append((d["author"].strip(), d.get("details", "").strip(), text))


def order(e):
    """oratory1990's measurements first: one careful source that covers the common models."""
    return ("oratory1990" not in e[0] + e[1], e[0] == "oratory1990", e[1], e[0])


out = []
names = []
for r in rows:
    if r["type"] == "product" and r["id"] in made:
        names.append((f"{vendors[r['data']['vendor_id']]} {r['data']['name'].strip()}", made[r["id"]]))
for name, eqs in sorted(names, key=lambda n: (not n[0][0].isalpha(), n[0].casefold())):
    out.append(f"P\t{name}")
    out += ["\t".join(("E", *e)) for e in sorted(eqs, key=order)]
text = ("\n".join(out) + "\n").encode()
(Path(__file__).parent / "opra.txt.gz").write_bytes(gzip.compress(text, 9, mtime=0))
print(f"{len(names)} headphones, {sum(len(n[1]) for n in names)} corrections, {skipped} skipped, {len(text)} bytes before packing")
