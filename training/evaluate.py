"""Score a noise suppressor on recordings that training never uses.

    python evaluate.py ARCHIVES SYSTEM [--every N] [--held-out STORE] [--count N]

SYSTEM is a checkpoint, or a command in which {input} and {output} stand for
WAV files, for example "quell denoise -q --prime 0 {input} -o {output}". The
output has to line up with the input to be judged by it: if a program is late
by its own delay, name that with `--delay`.

By default this takes the VoiceBank-DEMAND test set, or every Nth file of it.
`--held-out` instead mixes speakers and sounds that were kept apart, and
reports each kind of noise by itself. Each of those mixtures comes after half a
minute of another scene, as in a call that has been going on for a while.

Prints means over the files, for the noisy input and the output: PESQ (wide
band), STOI, SI-SDR, and by how many dB the pauses of the speech got quieter.
Needs the packages pesq and pystoi.
"""

import argparse
import io
import multiprocessing
import pathlib
import shlex
import subprocess
import tempfile
import zipfile

import numpy as np
import pesq
import pystoi
import scipy.signal
import soundfile
import torch

import model as network

torch.set_num_threads(1)


def load(path):
    state = torch.load(path, weights_only=True)
    net = network.Suppressor(**state["options"])
    net.load_state_dict(state["net"])
    return net.eval()


def at_16k(audio, rate):
    divisor = np.gcd(16000, rate)
    return scipy.signal.resample_poly(audio, 16000 // divisor, rate // divisor).astype(np.float32)


class Checkpoint:
    def __init__(self, path):
        self.net = load(path)

    def __call__(self, noisy, rate):
        """The output, as long as the input and lined up with it."""
        noisy = at_16k(noisy, rate)
        padded = np.concatenate([noisy, np.zeros(3 * network.HOP + -len(noisy) % network.HOP, np.float32)])
        with torch.no_grad():
            spectrum, _ = self.net(network.analyse(torch.from_numpy(padded).unsqueeze(0)))
            return network.synthesise(spectrum)[0].numpy()[:len(noisy)]


class Command:
    def __init__(self, words):
        self.words = words

    def __call__(self, noisy, rate):
        with tempfile.TemporaryDirectory() as folder:
            files = {"input": f"{folder}/noisy.wav", "output": f"{folder}/clean.wav"}
            soundfile.write(files["input"], noisy, rate, subtype="PCM_16")
            subprocess.run([word.format(**files) for word in self.words], check=True)
            heard, rate = soundfile.read(files["output"], dtype="float32")
        return at_16k(heard[round(LATE * rate / 1000):], rate)


def si_sdr(clean, heard):
    clean, heard = clean - clean.mean(), heard - heard.mean()
    part = (heard @ clean) / (clean @ clean) * clean
    return 10 * np.log10((part @ part) / ((heard - part) @ (heard - part)))


def scores(clean, heard):
    return (pesq.pesq(16000, clean, heard, "wb"), pystoi.stoi(clean, heard, 16000),
            si_sdr(clean.astype(np.float64), heard.astype(np.float64)))


def quieter(clean, noisy, heard):
    """How much of the noise is gone where the speech is 40 dB below its peak."""
    clean, noisy, heard = (np.square(x[:len(x) // 320 * 320].astype(np.float64)).reshape(-1, 320).sum(1)
                           for x in (clean, noisy, heard))
    pause = clean <= clean.max() * 1e-4
    if not pause.any():
        return np.nan
    return 10 * np.log10((noisy[pause].sum() + 1e-9) / (heard[pause].sum() + 1e-9))


SYSTEM, LATE = None, 0


def start(system, delay):
    global SYSTEM, LATE
    SYSTEM = Checkpoint(system) if system.endswith(".pt") else Command(shlex.split(system))
    LATE = delay


def judge(example):
    """Scores of the input and of the output. What comes before the example in
    the same stream is heard but not judged."""
    clean, noisy, rate, first = example
    heard = SYSTEM(np.concatenate([first, noisy]), rate)[len(first) * 16000 // rate:]
    clean, noisy = at_16k(clean, rate), at_16k(noisy, rate)
    size = min(len(clean), len(heard))
    clean, noisy, heard = clean[:size], noisy[:size], heard[:size]
    try:
        before = scores(clean, noisy)
    except pesq.NoUtterancesError:  # there is no speech to judge in this file
        return None
    after = 1.0, 0.0, np.nan  # as bad as it gets, if nothing is left
    if heard.any():
        try:
            after = scores(clean, heard)
        except pesq.NoUtterancesError:
            pass
    return *before, *after, quieter(clean, noisy, heard)


def standard(archives, every):
    def read(archive, name):
        return soundfile.read(io.BytesIO(archive.read(name)), dtype="float32")

    with zipfile.ZipFile(archives / "clean_testset_wav.zip") as clean, \
            zipfile.ZipFile(archives / "noisy_testset_wav.zip") as noisy:
        names = sorted(name for name in clean.namelist() if name.endswith(".wav"))[::every]
        for name in names:
            speech, rate = read(clean, name)
            yield speech, read(noisy, name.replace("clean", "noisy"))[0], rate, speech[:0]


def held_out(store, rate, kind, label, count, after):
    """Held-out speakers with one kind of held-out noise at 0 to 15 dB, `after`
    so many seconds of another scene in the same stream."""
    from data import Mixer, level

    def scene(random):
        clean = before.talk(random, before.length, dense=after < 2)  # or it may be all pause
        noise = before.recorded(random, before.length, random.choice(["place", "sound", "music"]))
        noise *= np.sqrt(level(clean) / (level(noise) + 1e-12)) * 10 ** (-random.uniform(0, 15) / 20)
        return (clean + noise) * 0.05 / np.sqrt(level(clean))

    mixer, before = Mixer(store, True, rate), Mixer(store, True, rate, max(after, 1))
    if label:
        mixer.kinds["sound"] = [c for c in mixer.kinds["sound"] if label in c.label.lower()]
    for i in range(count):
        random = np.random.default_rng([91, i])
        clean = mixer.talk(random, mixer.length)
        if kind == "babble":
            noise = mixer.babble(random, mixer.length)
        else:
            noise = mixer.recorded(random, mixer.length, kind)
        noise *= np.sqrt(level(clean) / (level(noise) + 1e-12)) * 10 ** (-(i % 4) * 5 / 20)
        gain = 0.05 / np.sqrt(level(clean))
        first = scene(np.random.default_rng([92, i])) if after else clean[:0]
        yield clean * gain, (clean + noise) * gain, rate, first


def report(name, results):
    results = np.array([r for r in results if r])
    mean = np.nanmean(results, 0)
    print(f"{name:17} {len(results):4} files | noisy PESQ {mean[0]:.3f} STOI {mean[1]:.3f} SI-SDR {mean[2]:5.2f}"
          f" | output PESQ {mean[3]:.3f} STOI {mean[4]:.3f} SI-SDR {mean[5]:5.2f} pauses {-mean[6]:.1f} dB",
          flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("archives", type=pathlib.Path)
    parser.add_argument("system")
    parser.add_argument("--every", type=int, default=1)
    parser.add_argument("--held-out", type=pathlib.Path)
    parser.add_argument("--rate", type=int, default=16000, help="sample rate of the held-out store")
    parser.add_argument("--count", type=int, default=40)
    parser.add_argument("--after", type=int, default=30,
                        help="seconds of another scene that come before a mixture")
    parser.add_argument("--delay", type=float, default=0,
                        help="by how many milliseconds the output trails the input")
    options = parser.parse_args()
    with multiprocessing.get_context("spawn").Pool(initializer=start,
                                                   initargs=(options.system, options.delay)) as pool:
        if options.held_out:
            for name, kind, label in (("keyboard", "sound", "keyboard"), ("everyday sounds", "sound", None),
                                      ("music", "music", None), ("babble", "babble", None)):
                pairs = held_out(options.held_out, options.rate, kind, label, options.count, options.after)
                report(name, list(pool.imap(judge, pairs, chunksize=2)))
        else:
            report("VoiceBank-DEMAND", list(pool.imap(judge, standard(options.archives, options.every), chunksize=4)))


if __name__ == "__main__":
    main()
