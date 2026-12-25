"""Clicks that people made with their own mice in front of their own microphones.

    python -I mice.py ARCHIVES STORE16 STORE48 [LANGUAGE/SPLIT/NUMBER ...]

Common Voice (CC0) is recorded in a browser, and whoever starts or stops a
recording clicks. This finds short sounds that are at least 200 ms away from
any word, takes the noise of the room out of them, and keeps single ones, at
most four of a person, in mice.i16 and mice.npz of both stores (events.py has
the same format). Every tenth person is held out. A file that is there already
is extended. English test recordings are left alone: the result is judged by
clicks from there.
"""

import argparse
import hashlib
import io
import os
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import numpy as np
import pyarrow.parquet as parquet
import scipy.signal as ss
import soundfile

from gather import fetch

NAME = "fixie-ai/common_voice_17_0"
OF = {"en/validation": 19, "en/train": 90}  # how many files a split has; 8 for all others
DEFAULT = [f"{language}/validation/{i}" for i in range(2) for language in "de es fr it ru pt".split()]
MOST = 2  # recordings of a person


def db(power):
    return 10 * np.log10(np.maximum(power, 1e-12))


def frames(x, size, hop):
    return np.lib.stride_tricks.sliding_window_view(x, size)[::hop]


def envelope(x, rate):
    """Level of every ms, four times per ms."""
    size, step = rate // 1000, rate // 4000
    total = np.concatenate([[0], np.cumsum(np.square(x, dtype=np.float64))])
    at = np.arange(0, len(x) - size, step)
    return db((total[at + size] - total[at]) / size), step


def words(x, rate):
    """Frames of 10 ms that belong to words: the voice between 120 and 1200
    Hz, for at least 60 ms at a time."""
    low = ss.sosfiltfilt(ss.butter(3, [120, 1200], "bp", fs=rate, output="sos"), x)
    level = db(np.square(frames(low, rate // 100, rate // 100)).mean(1))
    real = level[level > -115]
    if len(real) < 50:
        return None
    on = level > max(np.percentile(real, 10) + 10, np.percentile(real, 95) - 28)
    out = np.zeros(len(on), bool)
    for a, b in np.flatnonzero(np.diff(np.r_[0, on.astype(int), 0])).reshape(-1, 2):
        out[a:b] = b - a >= 7
    return out if out.sum() >= 40 else None


def is_click(x, rate, at):
    """Over within 12 ms, most of its energy within 10 ms, and no voice."""
    if at < 0.06 * rate or at + 0.12 * rate > len(x):
        return False
    part = ss.sosfilt(ss.butter(2, 150, "hp", fs=rate, output="sos"), x[int(at - 0.05 * rate):int(at + 0.10 * rate)])
    e, step = envelope(part, rate)
    per = rate // 1000 // step
    top = int(np.argmax(e))
    on = e > e[top] - 12
    a = b = top
    while a > 0 and on[a - 1]:
        a -= 1
    gap = 0
    while b + 1 < len(on) and gap < 3 * per:
        b += 1
        gap = 0 if on[b] else gap + 1
    energy = np.cumsum(np.r_[0, np.square(part)])
    size = rate // 100
    share = (energy[size:] - energy[:-size]).max() / energy[-1]
    low = ss.sosfiltfilt(ss.butter(3, [80, 900], "bp", fs=rate, output="sos"), x[at:at + int(0.06 * rate)])
    same = np.correlate(low, low, "full")[len(low) - 1:]
    voiced = same[rate // 400:rate // 75].max() / (same[0] + 1e-12)
    return (b - gap - a + 1) / per < 12 and share > 0.55 and voiced < 0.75


def quieten(x, over=5.0):
    """Take the steady background out, in windows so short that a click stays
    as sharp as it is. Otherwise a piece cut out of the recording switches a
    noise on and off, which no mouse does."""
    size, hop = 256, 64
    window = np.sqrt(ss.windows.hann(size, sym=False))
    padded = np.concatenate([np.zeros(size), x, np.zeros(size)])
    spectrum = np.fft.rfft(frames(padded, size, hop) * window)
    power = np.square(np.abs(spectrum))
    whole = power.sum(1)
    live = whole > 1e-9
    quiet = power[live][whole[live] <= np.percentile(whole[live], 30)].mean(0)
    smooth = (power + np.roll(power, 1, 1) + np.roll(power, -1, 1)) / 3
    parts = np.fft.irfft(spectrum * np.sqrt(np.maximum(0, 1 - over * quiet / (smooth + 1e-20)))) * window / (size / hop / 2)
    out = np.zeros(len(padded))
    for i, part in enumerate(parts):
        out[i * hop:i * hop + size] += part
    return out[size:size + len(x)].astype(np.float32)


def clicks(x, rate):
    """Pieces with one click each, peak 0.9."""
    out = words(x, rate)
    if out is None:
        return []
    voice = db(np.square(frames(x, rate // 100, rate // 100))[:len(out)][out].mean())
    e, step = envelope(ss.sosfiltfilt(ss.butter(3, 1000, "hp", fs=rate, output="sos"), x), rate)
    per = rate // 1000 // step
    spoken = np.flatnonzero(out)
    found, clean = [], None
    for i in np.argsort(-e):
        if e[i] < voice - 30 or len(found) > 7:
            break
        frame = int(i * step / (rate / 100))
        if frame >= len(out) or np.abs(spoken - frame).min() <= 20 or any(abs(i - j) < 14 * per for j in found):
            continue
        before = np.median(e[max(0, i - 15 * per):max(1, i - 3 * per)]) if i > 4 * per else -120
        late = e[i + 12 * per:i + 25 * per]
        if len(late) < 10 * per or e[i] - before < 14 or e[i] - np.median(late) < 10 or not is_click(x, rate, int(i * step)):
            continue
        found.append(int(i))
    pieces = []
    for i in sorted(found):
        if clean is None:
            clean = quieten(x)
        rest = e[i:i + 90 * per]
        end = len(rest)
        for later in range(14 * per, len(rest)):  # the next one begins, or it is lost in the noise
            if rest[later] > rest[later - 8 * per:later - 3 * per].max() + 9:
                end = later - 2 * per
                break
        first = i  # it begins where the level comes within 15 dB of the top
        while first > 0 and i - first < 10 * per and e[max(0, first - per):first].max(initial=-200) > e[i] - 15:
            first -= 1
        a, b = max(0, (first - 2 * per) * step), min(len(x), (i + end) * step)
        piece = clean[a:b].copy()
        rise, fall = rate // 1000, max(rate // 125, (b - a) // 3)
        if len(piece) < rate // 50 or np.abs(piece).max() < 1e-4:
            continue
        piece[:rise] *= np.linspace(0, 1, rise, dtype=np.float32)
        piece[-fall:] *= np.square(np.linspace(1, 0, fall, dtype=np.float32))
        pieces.append(piece * (0.9 / np.abs(piece).max()))
    return pieces


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("archives", type=pathlib.Path)
    parser.add_argument("stores", type=pathlib.Path, nargs=2)
    parser.add_argument("files", nargs="*")
    options = parser.parse_args()
    kept = {}
    old = options.stores[1] / "mice.npz"
    names, groups, held, lengths, sounds, done = [], [], [], [[], []], [[], []], []
    if old.exists():
        for k, store in enumerate(options.stores):
            index = np.load(store / "mice.npz")
            sounds[k] = [np.fromfile(store / "mice.i16", np.int16)]
            lengths[k] = index["length"].tolist()
        names, groups, held, done = (index[key].tolist() for key in ("name", "group", "held_out", "files"))
        kept = {group: 99 for group in groups}
    for path in options.files or DEFAULT:
        language, split, number = path.split("/")
        if path in done:
            continue
        assert (language, split) != ("en", "test"), "kept for the test"
        file = fetch(options.archives, NAME, f"{language}/{split}-{int(number):05}-of-{OF.get(f'{language}/{split}', 8):05}.parquet")
        heard, first = {}, len(names)
        for batch in parquet.ParquetFile(file).iter_batches(32, columns=["client_id", "path", "audio"]):
            for person, name, data in zip(batch["client_id"].to_pylist(), batch["path"].to_pylist(), batch["audio"]):
                person = hashlib.sha256(person.encode()).hexdigest()[:12]
                heard[person] = heard.get(person, 0) + 1
                if heard[person] > MOST or kept.get(person, 0) >= 4:
                    continue
                try:
                    x, rate = soundfile.read(io.BytesIO(data["bytes"].as_py()), dtype="float32", always_2d=True)
                except soundfile.LibsndfileError:
                    continue
                x = x[:, 0]
                if rate not in (32000, 48000) or not 1.5 * rate < len(x) < 15 * rate:
                    continue
                for piece in clicks(x, rate)[:4 - kept.get(person, 0)]:
                    kept[person] = kept.get(person, 0) + 1
                    for k, wanted in enumerate((16000, 48000)):
                        divisor = np.gcd(rate, wanted)
                        y = piece if rate == wanted else ss.resample_poly(piece, wanted // divisor, rate // divisor)
                        sounds[k].append(np.round(np.clip(y, -1, 1) * 32767).astype(np.int16))
                        lengths[k].append(len(y))
                    names.append(pathlib.PurePath(name).name)
                    groups.append(person)
                    held.append(int(person, 16) % 10 == 0)
        file.unlink()
        done.append(path)
        for k, store in enumerate(options.stores):
            whole = np.concatenate(sounds[k]) if sounds[k] else np.zeros(0, np.int16)
            size = np.array(lengths[k], np.int64)
            # Moved into place: a training that runs has the old ones open.
            whole.tofile(store / "new-mice.i16")
            np.savez(store / "new-mice.npz", start=np.cumsum(size) - size, length=size, group=np.array(groups),
                     held_out=np.array(held, bool), name=np.array(names), files=np.array(done))
            for ending in ("i16", "npz"):
                os.replace(store / f"new-mice.{ending}", store / f"mice.{ending}")
        print(f"{path}: {len(heard)} people, {len(names) - first} clicks; in all {len(names)} of {len(set(groups))} people, "
              f"{sum(held)} held out", flush=True)


if __name__ == "__main__":
    main()
