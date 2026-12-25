"""Cut single clicks out of the store `clicks` that gather.py makes.

    python events.py STORE [--rate 16000]

Writes events.i16 and events.npz next to it: short pieces that begin with a
sudden sound and are over soon, each with the number of the recording it comes
from. Every tenth recording is held out.
"""

import argparse
import pathlib

import numpy as np
import scipy.signal


def events(x, rate, most=12):
    """(first, last sample, how far it stands out in dB) of every click."""
    y = scipy.signal.sosfilt(scipy.signal.butter(2, 150, "highpass", fs=rate, output="sos"), x)
    size = rate // 500  # 2 ms
    count = len(y) // size
    if count < 30:
        return []
    power = 10 * np.log10(np.square(y[:count * size].reshape(count, size)).mean(1) + 1e-12)
    floor = np.percentile(power[power > -115], 20) if (power > -115).any() else -120
    before = np.full(count, -120.0)  # the loudest of 6 to 30 ms earlier
    for lag in range(3, 16):
        before[lag:] = np.maximum(before[lag:], power[:-lag])
    peaks = np.flatnonzero((power > floor + 25) & (power - before > 14) & (power >= np.maximum(
        np.r_[power[1:], -120], np.r_[-120, power[:-1]])))
    found, last = [], -100
    for peak in peaks:
        if peak - last < 12:  # belongs to the one before
            continue
        rest = power[peak:peak + 60]
        # It has to be over soon: 16 dB down after 24 ms, 22 dB after 50.
        if len(rest) < 30 or rest[12:16].mean() > rest[0] - 16 or rest[25:30].mean() > max(rest[0] - 22, floor + 8):
            continue
        # The end: where the next one begins, or where it is lost in the noise.
        end = len(rest)
        for later in range(12, len(rest)):
            if rest[later] > rest[later - 6:later - 2].max() + 10 or rest[later] < floor + 4:
                end = later
                break
        found.append((max(0, (peak - 2) * size), (peak + end) * size, power[peak] - floor))
        last = peak
    if len(found) > most:
        found = [found[i] for i in np.linspace(0, len(found) - 1, most).astype(int)]
    return found


def cut(x, a, b, rate):
    """A piece without a hard edge, peak 0.9."""
    piece = x[a:b].astype(np.float32) - x[max(0, a - rate // 200):a + 1].mean()
    rise, fall = rate // 1000, max(rate // 200, (b - a) // 3)
    piece[:rise] *= np.linspace(0, 1, rise, dtype=np.float32)
    piece[-fall:] *= np.square(np.linspace(1, 0, fall, dtype=np.float32))
    return piece * (0.9 / (np.abs(piece).max() + 1e-9))


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("store", type=pathlib.Path)
    parser.add_argument("--rate", type=int, default=16000)
    options = parser.parse_args()
    index = np.load(options.store / "clicks.npz")
    samples = np.memmap(options.store / "clicks.i16", np.int16, "r")
    starts, lengths, sources, held, position, kept = [], [], [], [], 0, 0
    with open(options.store / "events.i16", "wb") as file:
        for number, (start, length, name) in enumerate(zip(index["start"], index["length"], index["name"])):
            x = samples[start:start + length].astype(np.float32) / 32768
            found = events(x, options.rate)
            kept += bool(found)
            for a, b, _ in found:
                piece = np.round(cut(x, a, min(b, len(x)), options.rate) * 32767).astype(np.int16)
                file.write(piece.tobytes())
                starts.append(position)
                lengths.append(len(piece))
                sources.append(str(name))
                held.append(int(name) * 2654435761 % 2**32 % 10 == 0)
                position += len(piece)
    np.savez(options.store / "events.npz", start=np.array(starts, np.int64), length=np.array(lengths, np.int64),
             group=np.array(sources), held_out=np.array(held, bool), name=np.array(sources))
    print(f"{len(starts)} clicks from {kept} of {len(index['start'])} recordings, {sum(held)} held out, "
          f"length 10/50/90 %: {np.percentile(lengths, [10, 50, 90]) / options.rate * 1000} ms")


if __name__ == "__main__":
    main()
