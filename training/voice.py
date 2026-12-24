"""Hear what `quell denoise --voice` makes of voices through simulated microphones.

    python voice.py STORE STORE48 [--quell ../target/release/quell] [--speakers test] [--seconds 40]

STORE and STORE48 are what prepare.py makes at 16 and at 48 kHz. Every voice is
heard through eight microphones, in quiet and with noise 15 dB below it, and
cleaned with and without --voice. The second half of each recording is scored:

    natural   distance of its long-term spectrum from that of speech in
              general (Byrne et al., 1994), in dB over half octaves
    flat      the same from the same voice through a flat microphone, noise and
              suppressor left out
    level     active speech level after ITU-T P.56, in dBFS
    pesq      wide band, against that voice; stoi likewise
    pause     level of the room from 1 to 15 seconds after the last word
    peak      highest sample of all, in dBFS

Constants in crates/quell/src/voice.rs were chosen with the speakers of "tune".
Neither they nor the usual range of voices there know anything of those of
"test". "wide" are the ones at 48 kHz; the usual range was taken from them, among
others. "whisper" is one speaker who whispers.
"""

import argparse
import functools
import multiprocessing
import pathlib
import subprocess
import tempfile
import zlib

import numpy as np
import scipy.signal as signal
import soundfile
from pesq import pesq
from pystoi import stoi

SPEAKERS = {
    "tune": {"voicebank28": ["p227", "p228", "p233", "p239", "p244", "p256"],
             "mandarin": ["SM01_CMN", "SF02_CMN"], "spanish": [3, 120]},
    "test": {"voicebank56": ["p248", "p251", "p260", "p272", "p285", "p304", "p326", "p351"],
             "german": ["thorsten"], "spanish": [15, 45, 65, 125, 155]},
    "wide": {"voicebank28": ["p226", "p287", "p243", "p250", "p258", "p267", "p274", "p277"]},
    "whisper": {"german_emotional": ["thorsten-whisper"]},
}

# Long-term average speech spectrum: Hz, and dB in a third of an octave.
BYRNE = np.array([
    (63, 38.6), (80, 43.5), (100, 54.4), (125, 57.7), (160, 56.8), (200, 60.2), (250, 60.3),
    (315, 59.0), (400, 62.1), (500, 62.1), (630, 60.5), (800, 56.8), (1000, 53.7), (1250, 53.0),
    (1600, 52.0), (2000, 48.7), (2500, 48.1), (3150, 46.8), (4000, 45.6), (5000, 44.5),
    (6300, 44.3), (8000, 43.7), (10000, 43.4), (12500, 41.3), (16000, 40.7)])
CENTRES = np.array([100, 150, 200, 300, 400, 550, 750, 1000, 1400, 2000, 2800, 4000, 5600, 8000,
                    11000, 16000.0])
EDGES = np.r_[75, np.sqrt(CENTRES[1:] * CENTRES[:-1]), 20000]
MIDDLE = slice(3, 10)


def natural():
    """The same as power per Hz at the centres of the bands of the engine."""
    density = BYRNE[:, 1] - 10 * np.log10(0.2316 * BYRNE[:, 0] / 50)
    return np.interp(np.log(CENTRES), np.log(BYRNE[:, 0]), density)


@functools.cache
def store(folder, name):
    index = np.load(folder / f"{name}.npz")
    return ({k: index[k] for k in ("start", "length", "group")},
            np.memmap(folder / f"{name}.i16", np.int16, "r"))


def talk(folder, name, speaker, rate, seconds, random):
    index, audio = store(folder, name)
    if isinstance(speaker, int):
        speaker = sorted(set(index["group"]))[speaker]
    pieces, length = [np.zeros(rate // 2)], 0
    for clip in random.permutation(np.flatnonzero(index["group"] == speaker)):
        start = index["start"][clip]
        clip = audio[start:start + index["length"][clip]] / 32768
        pause = np.zeros(int(rate * random.uniform(0.2, 1.0)))
        pieces += [clip * (0.1 / np.sqrt((clip**2).mean())), pause]
        length += len(clip) + len(pause)
        if length > seconds * rate:
            break
    talk = np.concatenate(pieces)[:seconds * rate]
    return np.concatenate([talk, np.zeros(15 * rate)])


def active(x, rate):
    pole = np.exp(-1 / (0.03 * rate))
    envelope = np.abs(x)
    for _ in range(2):
        envelope = signal.lfilter([1 - pole], [1, -pole], envelope)
    step, level = rate // 1000, -120.0
    for threshold in range(-90, 0):
        loud = envelope[::step] >= 10 ** (threshold / 20)
        held = np.convolve(loud, np.ones(200))[:len(loud)] > 0
        if not held.any():
            break
        level = 10 * np.log10((x**2).sum() / (held.sum() * step) + 1e-20)
        if level - threshold <= 15.9:
            break
    return level


def curve(x, rate, *points):
    """A filter of minimum phase with the given gains in dB."""
    hz, db = np.array(points).T
    size = 2048 if rate > 16000 else 1024
    gain = np.interp(np.log(np.maximum(np.fft.rfftfreq(size, 1 / rate), 20)), np.log(hz), db)
    cepstrum = np.fft.irfft(gain / 20 * np.log(10))
    cepstrum[1:size // 2] *= 2
    cepstrum[size // 2 + 1:] = 0
    response = np.fft.irfft(np.exp(np.fft.rfft(cepstrum)))
    return signal.fftconvolve(x, response)[:len(x)]


def room(x, rate, seed, decay, wet):
    random = np.random.default_rng(seed)
    time = np.arange(int(rate * decay)) / rate
    tail = random.standard_normal(len(time)) * 10 ** (-3 * time / decay)
    tail = signal.lfilter([0.35], [1, -0.65], tail)
    tail[:int(0.004 * rate)] = 0
    tail *= wet / np.sqrt((tail**2).sum())
    tail[0] += 1
    return signal.fftconvolve(x, tail)[:len(x)]


def telephone(x, rate):
    x = signal.resample_poly(x, 8000, rate)
    x = signal.sosfilt(signal.butter(4, [300, 3500], "band", fs=8000, output="sos"), x)
    x = np.round(x / np.abs(x).max() * 1024) / 2048
    return signal.resample_poly(x, rate, 8000)


# What each does to a voice, and the level at which it arrives.
MICROPHONES = {
    "studio": (lambda x, rate: x, -20),
    "laptop": (lambda x, rate: room(curve(
        x, rate, (80, -24), (150, -14), (250, -8), (500, -2), (1000, 0), (3000, 4), (6000, 0),
        (12000, -8)), rate, 1, 0.4, 0.7), -30),
    "boomy": (lambda x, rate: curve(
        x, rate, (80, 12), (200, 11), (400, 6), (900, 0), (3000, -2), (8000, -5), (16000, -8)), -18),
    "under cloth": (lambda x, rate: curve(
        x, rate, (400, 0), (1000, -1), (2000, -6), (4000, -12), (8000, -18), (16000, -26)), -26),
    "bluetooth": (telephone, -24),
    "harsh": (lambda x, rate: curve(
        x, rate, (80, -18), (200, -8), (400, -3), (1000, 0), (2000, 3), (3500, 9), (7000, 8),
        (12000, 0), (16000, -8)), -20),
    "far": (lambda x, rate: room(curve(
        x, rate, (80, -6), (300, 0), (2000, 0), (8000, -5), (16000, -10)), rate, 2, 0.5, 1.0), -42),
    "too loud": (lambda x, rate: x, -7),
}


def spectrum(x, rate, voice):
    """Power in the bands while `voice` speaks, in dB, without the level."""
    size = rate // 50
    frames = lambda x: np.lib.stride_tricks.sliding_window_view(x, size)[::size // 2]
    power = (frames(voice)**2).sum(1)
    speaks = power > 1e-3 * power.max()
    bins = (np.abs(np.fft.rfft(frames(x)[speaks] * np.hanning(size)))**2).mean(0)
    hz = np.arange(len(bins)) * 50
    bands = [bins[(hz >= low) & (hz < high)] for low, high in zip(EDGES, EDGES[1:])]
    bands = np.array([10 * np.log10(b.mean() + 1e-9) if len(b) else 0 for b in bands])
    return bands - bands[MIDDLE].mean()


def distance(a, b, microphone, rate):
    # A band that the line does not carry is not to be missed.
    bands = slice(1, 11 if microphone == "bluetooth" else 14 if rate == 16000 else 15)
    return np.sqrt(((a - b)[bands]**2).mean())


def quell(program, x, rate, *options):
    with tempfile.TemporaryDirectory() as folder:
        heard, cleaned = f"{folder}/heard.wav", f"{folder}/cleaned.wav"
        soundfile.write(heard, x.astype(np.float32), rate, subtype="FLOAT")
        command = [program, "denoise", "-q", "--prime", "0", *options, heard, cleaned]
        subprocess.run(command, check=True)
        return soundfile.read(cleaned)[0]


def score(job):
    options, folder, name, speaker, rate, snr = job
    random = np.random.default_rng(zlib.crc32(f"{speaker} {snr}".encode()))
    voice = talk(folder, name, speaker, rate, options.seconds, random)
    voice *= 10 ** ((-20 - active(voice, rate)) / 20)
    index, places = store(folder, "demand")
    place = random.integers(len(index["start"]))
    start = index["start"][place] + random.integers(index["length"][place] - len(voice))
    noise = places[start:start + len(voice)] / 32768
    noise = noise * 10 ** ((-20 - snr) / 20) / noise.std() if snr else 0
    hiss = random.standard_normal(len(voice)) * 10 ** (-78 / 20)

    late = slice(options.seconds // 2 * rate, options.seconds * rate)
    pause = slice((options.seconds + 1) * rate, (options.seconds + 15) * rate)
    flat = spectrum(voice[late], rate, voice[late])
    typical = natural() - natural()[MIDDLE].mean()
    narrow = lambda x: signal.resample_poly(x[late], 16000, rate)
    rows = {}
    for microphone, (change, level) in MICROPHONES.items():
        gain = 10 ** ((level - active(change(voice, rate), rate)) / 20)
        heard = np.clip(gain * change(voice + noise, rate) + hiss, -1, 1)
        for when in ((), ("--voice",)):
            out = quell(options.quell, heard, rate, "-m", options.model, *when)
            shape = spectrum(out[late], rate, voice[late])
            rows[microphone, bool(when)] = [
                distance(shape, typical, microphone, rate), distance(shape, flat, microphone, rate),
                active(out[late], rate), pesq(16000, narrow(voice), narrow(out), "wb"),
                stoi(narrow(voice), narrow(out), 16000),
                10 * np.log10((out[pause]**2).mean() + 1e-12), 20 * np.log10(np.abs(out).max())]
    return snr, rows


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("store", type=pathlib.Path)
    parser.add_argument("store48", type=pathlib.Path)
    parser.add_argument("--quell", default="../target/release/quell")
    parser.add_argument("--model", default="neural")
    parser.add_argument("--speakers", choices=SPEAKERS, default="test")
    parser.add_argument("--seconds", type=int, default=40)
    options = parser.parse_args()
    jobs = [(options, *((options.store48, name) if name == "voicebank28" else (options.store, name)),
             speaker, 48000 if name == "voicebank28" else 16000, snr)
            for snr in (0, 15) for name, speakers in SPEAKERS[options.speakers].items()
            for speaker in speakers]
    with multiprocessing.Pool(2) as pool:
        results = pool.map(score, jobs, 1)
    names = ["natural", "flat", "level", "pesq", "stoi", "pause", "peak"]
    for snr in (0, 15):
        rows = [row for s, row in results if s == snr]
        print(f"\n{f'noise at {snr} dB' if snr else 'no noise'}, {len(rows)} voices, without -> with --voice")
        print(" " * 12 + "".join(f"{name:>16}" for name in names))
        for microphone in MICROPHONES:
            cells = []
            for column, name in enumerate(names):
                pair = []
                for on in (False, True):
                    values = np.array([row[microphone, on][column] for row in rows])
                    pair.append(values.max() if name == "peak" else values.mean())
                digits = 2 if name in ("pesq", "stoi") else 1
                cells.append(f"{pair[0]:7.{digits}f} ->{pair[1]:6.{digits}f}")
            print(f"{microphone:12}" + "".join(cells))
        for on in (False, True):
            levels = np.array([[row[microphone, on][2] for microphone in MICROPHONES] for row in rows])
            print(f"level of a voice over the microphones, {'with' if on else 'without'} --voice: "
                  f"standard deviation {levels.std(1).mean():.1f} dB, "
                  f"range {np.ptp(levels, axis=1).mean():.1f} dB")


if __name__ == "__main__":
    main()
