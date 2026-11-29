"""Generate benchmarks/data/signals.csv: signals beside the synthetic track
of track.csv, given as WKT points with the PK and the offset they were
placed at.

Each signal stands a metre or a few to the left or right of its track
(`offset`, positive to the right going the way the PK grows) at a PK with
centimetres (`pk`). `regrex scan signals.csv --with track.csv` matches
each signal to the nearest point of its line and track, and should find
that `pk` and `offset` are where the point falls along the track and how
far to its right.

Run after track.py, with Python 3 and no dependencies:
python benchmarks/scripts/signals.py
"""

import csv
import math
import os
import random

rng = random.Random(20261129)
here = os.path.dirname(__file__)
with open(os.path.join(here, "..", "data", "track.csv"), newline="") as f:
    track = list(csv.DictReader(f))

rows = []
for n, r in enumerate(sorted(rng.sample(range(len(track) - 1), 60))):
    a, b = track[r], track[r + 1]
    if (a["line"], a["track"]) != (b["line"], b["track"]):
        continue
    ax, ay = float(a["x"]), float(a["y"])
    bx, by = float(b["x"]), float(b["y"])
    t = rng.uniform(0, 1)
    length = math.hypot(bx - ax, by - ay)
    tx, ty = (bx - ax) / length, (by - ay) / length
    offset = round(rng.choice([-1, 1]) * rng.uniform(1.2, 3.5), 3)
    # Right of the way the PK grows is (ty, -tx).
    x = ax + t * (bx - ax) + offset * ty
    y = ay + t * (by - ay) - offset * tx
    pk = float(a["pk"]) + t * (float(b["pk"]) - float(a["pk"]))
    rows.append(
        {
            "signal": f"S-{201 + n}",
            "line": a["line"],
            "track": a["track"],
            "pk": f"{pk:.3f}",
            "offset": f"{offset:.3f}",
            "geom": f"POINT ({x:.3f} {y:.3f})",
        }
    )
out = os.path.join(here, "..", "data", "signals.csv")
with open(out, "w", newline="") as f:
    w = csv.DictWriter(f, fieldnames=list(rows[0]))
    w.writeheader()
    w.writerows(rows)
print(f"{len(rows)} signals written to {os.path.normpath(out)}")
