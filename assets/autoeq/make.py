"""Makes voices.f32, what the auto EQ (src/autoeq.rs) knows about voices and mics.

    AV_VOICES=<folder with a folder of 48 kHz WAVs for each person> AV_OUT=looks.f32 \
        cargo test --release --lib autoeq::tests::measure_voices -- --ignored
    python make.py looks.f32

`--check` instead tells how well it does on people it has not seen. Needs numpy.

voices.f32 is made from the VCTK Corpus 0.92 (CC BY 4.0, https://doi.org/10.7488/ds/2645), the
second mic and the first 85 sentences of each of its 108 people.

The recordings must come from a neutral mic close to the mouth, without a room. No sound and
nothing about any one person is in the file: only averages over everyone, and how far people
differ from them.
"""

import sys
from pathlib import Path

import numpy as np

HZ = np.array([80, 100, 125, 160, 200, 250, 315, 400, 500, 630, 800, 1000, 1250, 1600, 2000, 2500,
               3150, 4000, 5000, 6300, 8000, 10000, 12500, 16000.0])
B = len(HZ)
LEVELS, KNOWN = 2 * B, 3 + B + B - 1 + B - 3 + B + B + 1
ROOMS = 4  # each reading is measured in a silent room and with three levels of noise
MIDDLE = slice(7, 16)

# No mic is quite neutral, the one of the recordings neither. This is how their long-term
# spectrum differs from the international average, measured 20 cm in front of the mouth with
# measuring mics: Byrne et al., "An international comparison of long-term average speech
# spectra" (1994). Under 200 Hz and over 10 kHz that average also holds noise, so the ends go on
# as they are there. Zero for recordings from a measuring mic.
RECORDED = -np.array([0.7, 0.7, 0.7, 0.7, 0.7, 1.4, 1.8, 0.6, -0.8, -0.4, -0.7, -0.5, 0.7, 0.5, 0.0, 0.8,
                      1.6, 2.2, 2.0, 2.6, 2.2, 3.5, 3.5, 3.5])


def octaves(f):
    return np.log2(HZ / f)


def below(f, k=1.8):
    return 1 / (1 + np.exp(k * octaves(f)))


def bell(f, gain, wide):
    return gain / (1 + (octaves(f) * wide * 1.6) ** 2)


def a_mic(r):
    """How a mic, and the way it is used, may colour a voice."""
    m = r.normal(0, 4.5) * below(r.uniform(130, 300))  # close to the mouth, or far away
    m += r.normal(-1, 4.5) * (1 - below(r.uniform(2000, 9000), 3.2))  # dull or bright
    m += bell(r.uniform(2500, 8000), r.normal(1.5, 3), r.uniform(0.6, 1.8))  # presence
    m += bell(r.uniform(180, 700), r.normal(1, 3), r.uniform(0.6, 2))  # boxy
    m += bell(np.exp(r.uniform(np.log(150), np.log(12000))), r.normal(0, 2.5), r.uniform(1, 3))
    if r.random() < 0.35:
        m -= np.clip(-octaves(r.uniform(90, 220)), 0, None) * r.uniform(6, 18)
    if r.random() < 0.3:
        m -= np.clip(octaves(r.uniform(7000, 14000)), 0, None) * r.uniform(6, 24)
    return m


def fit(rows, ridge=0.3):
    """Expected levels from what no mic changes, and how far people are from them."""
    who, level, known = rows[:, 0], rows[:, 1:1 + LEVELS].astype(float), rows[:, 1 + LEVELS:].astype(float)
    level = level - np.tile(RECORDED - RECORDED[MIDDLE].mean(), 2)
    level = level - level[:, MIDDLE].mean(1, keepdims=True)
    # Everyone counts the same, however much they read.
    w = 1 / np.array([np.sum(who == p) for p in who])
    w = np.sqrt(w / w.mean())[:, None]
    base = known[:, :3]
    solve = lambda x, y: np.linalg.lstsq(x * w, y * w, rcond=None)[0]
    z = known[:, 3:]
    c_level, c_z = solve(base, level), solve(base, z)
    e_level, e_z = level - base @ c_level, z - base @ c_z
    both = np.hstack([e_level, e_z]) * w
    s = both.T @ both / len(both)
    # Few people, many numbers: trust the differences between bands less than those within one.
    s = s * (1 - ridge) + np.diag(np.diag(s)) * ridge + np.eye(len(s)) * 0.3
    a, b, d = s[:LEVELS, :LEVELS], s[:LEVELS, LEVELS:], s[LEVELS:, LEVELS:]
    k = np.linalg.solve(d, b.T).T
    expect = np.hstack([(c_level - c_z @ k.T).T, k])
    return expect, a - k @ b.T, known.min(0), known.max(0)


def mics(n=20000, seed=1):
    r = np.random.default_rng(seed)
    m = np.array([a_mic(r) for _ in range(n)])
    m -= m[:, MIDDLE].mean(1, keepdims=True)
    return m.mean(0), np.cov(m.T)


def check(rows):
    mean, cov = mics()
    r = np.random.default_rng(99)
    test = np.array([a_mic(r) for _ in range(200)])
    h = np.vstack([np.eye(B)] * 2)
    who = rows[:, 0]
    people = np.unique(who)
    use = (HZ >= 100) & (HZ <= 12500)
    rms = lambda e: np.sqrt((lambda q: (q - q.mean(-1, keepdims=True)) ** 2)(e[..., use]).mean(-1))
    got, bands = {"as it was": [], "matched to an average voice": [], "half way there": [], "this": []}, []
    for f in range(5):
        out = np.isin(who, people[f::5])
        expect, s, lo, hi = fit(rows[~out])
        prior = cov + 1000
        k = np.linalg.solve(h @ prior @ h.T + s, h @ prior).T
        plain = rows[~out, 1:1 + B]
        plain = (plain - plain[:, MIDDLE].mean(1, keepdims=True)).mean(0)
        for row in rows[out]:
            level = row[1:1 + LEVELS] - np.tile(RECORDED - RECORDED[MIDDLE].mean(), 2) - row[1:1 + B][MIDDLE].mean()
            off = level + test @ h.T - expect @ np.clip(row[1 + LEVELS:], lo, hi)
            miss = test - (mean + (off - mean @ h.T) @ k.T)
            match = level[:B] + test - plain
            got["as it was"].append(rms(test))
            got["matched to an average voice"].append(rms(test - match))
            got["half way there"].append(rms(test - match / 2))
            got["this"].append(rms(miss))
            bands.append(miss - miss[:, use].mean(1, keepdims=True))
    print(f"{len(people)} people, {len(rows)} readings, 200 mics: what is left of the mic's colour, 100 Hz to 12.5 kHz")
    for name, e in got.items():
        e = np.ravel(e)
        print(f"  {name:30} {e.mean():.2f} dB, 9 of 10 under {np.quantile(e, 0.9):.2f} dB")
    print("  by band", dict(zip(HZ.astype(int).tolist(), np.sqrt((np.array(bands) ** 2).mean((0, 1))).round(1).tolist())))


def write(rooms, out):
    mean, cov = mics()
    parts = []
    for over, rows in rooms:
        expect, people, lo, hi = fit(rows)
        parts += [over, expect, people, mean, cov, lo, hi]
    np.concatenate([np.ravel(v) for v in parts]).astype("<f4").tofile(out)


if __name__ == "__main__":
    rows = np.fromfile([a for a in sys.argv[1:] if a[0] != "-"][0], "<f4").reshape(-1, 3 + LEVELS + KNOWN)
    # Who, which room, how far the voice is over it, and the reading.
    rooms = [(rows[rows[:, 1] == k, 2].mean(), rows[rows[:, 1] == k][:, [0, *range(3, rows.shape[1])]]) for k in range(ROOMS)]
    if "--check" in sys.argv:
        for over, rows in rooms:
            print(f"Voice {over:.0f} dB over the room")
            check(rows)
    else:
        out = Path(__file__).with_name("voices.f32")
        write(rooms, out)
        print(out, out.stat().st_size, "bytes")
