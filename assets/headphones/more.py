"""Makes a correction for headphones that OPRA doesn't have yet, for a line in more.txt.

    pip install autoeq==4.1.2     (Python 3.11 at most)
    python more.py "AutoEq in-ear.csv" measurements.csv

The target is AutoEq's own (targets/ in github.com/jaakkopasanen/AutoEq). The measurements: one
column of frequencies, then one column of dB for each measurement; all from the same kind of ear
simulator. The median of them is corrected as AutoEq corrects the in-ear models in OPRA. A bass
boost of 8 dB comes closest to those: it gives OPRA's correction for the first Kiwi Ears Cadenza
back within 0.6 dB.

Kiwi Ears Cadenza II: 27 measurements on 711 ear simulators, one per site of squig.link, as
gathered in github.com/nonu1201/Iems (data/, "used_in_consensus") on 2026-11-03. 20 Hz to 10 kHz
the median is 1.25 dB off the target without the correction and 0.65 dB with it.
"""

import csv, sys

import numpy as np
from autoeq.constants import PEQ_CONFIGS
from autoeq.frequency_response import FrequencyResponse

target = FrequencyResponse.read_csv(sys.argv[1])
target.name = "target"
rows = np.array([[float(v or "nan") for v in r] for r in list(csv.reader(open(sys.argv[2], encoding="utf-8")))[1:]])
f, all = rows[:, 0], rows[:, 1:]
all = all - np.nanmean(all[(f > 300) & (f < 3000)], 0)
ear = FrequencyResponse(name="ear", frequency=f, raw=np.nanmedian(all, 1))
ear.process(target=target, bass_boost_gain=8, min_mean_error=True)
kinds = {"LowShelf": "l", "HighShelf": "h", "Peaking": "p"}
eq = ear.optimize_parametric_eq(PEQ_CONFIGS["8_PEAKING_WITH_SHELVES"], 48000)[0]
print(" ".join(f"{kinds[type(b).__name__]}{b.fc:.0f},{round(b.gain, 1):g},{round(b.q, 2):g}" for b in eq.filters))
