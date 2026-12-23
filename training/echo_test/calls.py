"""Calls to test an echo canceller with, made from the recordings.

    python calls.py ARCHIVES STORE OUT base music ...   write them as WAV files

A call has a far end (what the loudspeaker is given, the canceller's second
input), and at the microphone the sum of three things: the person nearby, the
echo of the far end, and the noise of the room. Every set has the same twenty
calls (who talks, in which room, with which delay) and differs from the set
"base" in one thing, so that two sets can be compared call by call.

Everything follows from the number of the call and the name of the set, with a
random generator whose output numpy promises never to change.

ARCHIVES and STORE are the folders of download.py and prepare.py. None of this
is used in training: the five talkers, the rooms, the noises, the music.
"""

import argparse
import functools
import io
import json
import pathlib
import types
import zipfile

import numpy as np
import scipy.fft
import scipy.io
import scipy.signal
import soundfile

CALLS = 20
TALKERS = ("p226", "p232", "p234", "p257", "p287")  # m f and accents; p234 only up to 16 kHz
PAIRS = [(a, b) for a in TALKERS for b in TALKERS if a != b]
# Measured rooms with 0.3 to 0.7 s of reverberation, and four with more than a second.
ROOMS = ("Office_1", "H3520", "Meeting_Room_1", "Building_Lobby", "Office_2", "H3525", "Meeting_Room_2", "Lecture_Room_1")
HALLS = ("H1527", "Lecture_Room_2", "K-HS1", "K-HS2")
# Loudspeaker and microphone in one device or on one desk: distance in metres,
# and the lowest frequency that such a loudspeaker plays.
DEVICES = {"phone": ((0.08, 0.20), 400), "laptop": ((0.25, 0.50), 200), "speakers": ((0.6, 1.2), 80)}

LOUD = -26.0   # dBFS of the louder of near end and echo while they are active
QUIET = -70.0  # dBFS of the noise of a quiet room

# Who talks when, in seconds: F far end alone, B both, N near end alone.
CALL = (("F", 12), ("B", 12), ("N", 10), ("F", 12))
CHANGE = (("F", 10), ("F", 10), ("B", 12), ("F", 8))  # something changes at 10 and in the middle of B
CHANGES = (10.0, 26.0)
LEAD = 0.5  # seconds of nothing before a call begins


def option(**changes):
    base = dict(parts=CALL, ser=0.0, snr=None, delay=None, jumps=None, moves=None, drift=0, distortion=None,
                music=False, halls=False, echo=True, far=True, far_snr=None, level=0.0, gaps=False, law=False,
                volume=None)
    assert not set(changes) - set(base), changes
    return types.SimpleNamespace(**{**base, **changes})


SETS = {
    "base": option(),
    # How loud the echo is against the voice, in dB at the microphone
    "voice_louder": option(ser=10.0),
    "echo_louder": option(ser=-10.0),
    "echo_much_louder": option(ser=-20.0),
    # What the echo went through
    "delay_0": option(delay=0.0),
    "delay_600": option(delay=600.0),
    "delay_1000": option(delay=1000.0),
    "halls": option(halls=True),
    "distorted": option(distortion=20.0),
    "distorted_much": option(distortion=10.0),
    "distorted_papers": option(distortion=4.0),
    "drift": option(drift=100),
    "drift_much": option(drift=500),
    "phone_line": option(law=True),
    # What there is to hear
    "noise": option(snr=10.0),
    "music": option(music=True),
    "noisy_far": option(far_snr=15.0),
    "faint": option(level=-20.0),
    # What changes during the call
    "start_both": option(parts=(("B", 14), ("F", 12))),
    "jump": option(parts=CHANGE, jumps=(80.0, -55.0)),
    "jump_far": option(parts=CHANGE, jumps=(400.0, -300.0)),
    "jitter": option(parts=CHANGE, jumps="small"),
    "moved": option(parts=CHANGE, moves="step"),
    "moving": option(parts=CHANGE, moves="slow"),
    "volume": option(parts=CHANGE, volume=10.0),
    "gaps": option(gaps=True),
    # A little of everything, as in most real calls
    "everything": option(parts=CHANGE, ser=-5.0, snr=20.0, distortion=20.0, drift=100, moves="slow"),
    # No echo at all: here the canceller has to stay out of the way
    "silent_far": option(parts=(("N", 20),), far=False, echo=False),
    "headphones": option(parts=(("B", 14), ("N", 6)), echo=False),
    "headphones_leak": option(parts=(("B", 14), ("N", 6)), ser=40.0),
}


def dice(*words):
    """Numbers that depend on nothing but the words, and never change."""
    seed = [int.from_bytes(str(word).encode()[-4:].rjust(4, b"\0"), "big") for word in words]
    return np.random.RandomState(np.array(seed, np.uint32))


def loudness(x, rate, floor=-30.0):
    """dBFS of the parts of a signal that are not silence: 20 ms frames within
    30 dB of the loudest one."""
    size = rate // 50
    power = np.square(np.asarray(x[:len(x) // size * size], np.float64).reshape(-1, size)).mean(1)
    if not power.size or not power.max() > 0:
        return -np.inf
    return 10 * np.log10(power[power > power.max() * 10 ** (floor / 10)].mean())


def at_level(x, rate, wanted):
    now = loudness(x, rate)
    return x * 10 ** ((wanted - now) / 20) if np.isfinite(now) else x


class Clips:
    """The recordings of one talker or one kind of sound."""

    def __init__(self, folder, name, choose):
        index = np.load(folder / f"{name}.npz")
        self.samples = np.memmap(folder / f"{name}.i16", np.int16, "r")
        keep = np.array([bool(h) and choose(str(g)) for g, h in zip(index["group"], index["held_out"])])
        self.where = [(int(s), int(n)) for s, n in zip(index["start"][keep], index["length"][keep])]

    def __len__(self):
        return len(self.where)

    def __getitem__(self, i):
        start, size = self.where[i]
        return self.samples[start:start + size].astype(np.float32) / 32768


class Archived:
    """Clips inside a ZIP file, brought to the wanted rate as they are read."""

    def __init__(self, path, rate, choose, less=None):
        self.path, self.rate, self.less = path, rate, less
        with zipfile.ZipFile(path) as archive:
            self.names = sorted(n for n in archive.namelist() if n.endswith(".wav") and choose(pathlib.PurePath(n).name))

    def __len__(self):
        return len(self.names)

    def read(self, path, name):
        with zipfile.ZipFile(path) as archive:
            x, own = soundfile.read(io.BytesIO(archive.read(name)), dtype="float32")
        return x, own

    def __getitem__(self, i):
        x, own = self.read(self.path, self.names[i])
        if self.less:  # what remains of a noisy recording without its voice is the noise
            x = x - self.read(self.less, self.names[i].replace("noisy", "clean"))[0][:len(x)]
        if own != self.rate:
            divisor = np.gcd(own, self.rate)
            x = scipy.signal.resample_poly(x, self.rate // divisor, own // divisor).astype(np.float32)
        return x


def box(size, source, ear, decay, rate, signs, seconds):
    """The response between two points of a box, by mirror sources (as in
    training/prepare.py), from two milliseconds before the direct sound."""
    surface = 2 * (size[0] * size[1] + size[0] * size[2] + size[1] * size[2])
    absorbed = np.clip(0.161 * np.prod(size) / (surface * decay), 0.05, 0.9)
    reach = 343.0 * min(seconds, decay * 1.1)
    counts = np.ceil(reach / (2 * size)).astype(int)
    order = np.stack([g.ravel() for g in np.meshgrid(*(np.arange(-n, n + 1) for n in counts), indexing="ij")], 1)
    response = np.zeros(int(seconds * rate) + 2)
    for number, flip in enumerate(np.ndindex(2, 2, 2)):
        flip = np.array(flip)
        distance = np.linalg.norm((1 - 2 * flip) * source + 2 * order * size - ear, axis=1)
        hits = np.abs(order - flip).sum(1) + np.abs(order).sum(1)
        # A fixed sign per mirror source, the same wherever the two points are:
        # it keeps a perfect box from ringing.
        sign = np.where(dice(signs, number, "signs").random_sample(len(order)) < 0.3, -1, 1)
        near = distance < reach
        gain = np.sqrt(1 - absorbed) ** hits[near] / np.maximum(distance[near], 0.05)
        gain *= np.where(hits[near] > 1, sign[near], 1)
        at = distance[near] / 343.0 * rate
        whole = at.astype(int)
        part, keep = at - whole, whole < len(response) - 1
        np.add.at(response, whole[keep], (gain * (1 - part))[keep])
        np.add.at(response, whole[keep] + 1, (gain * part)[keep])
    start = int(np.linalg.norm(source - ear) / 343.0 * rate) - rate // 500
    return response[start:] if start >= 0 else np.concatenate([np.zeros(-start), response])


def delayed(x, delays):
    """x read at n - delays[n]: exact where the delay is a whole number of
    samples, otherwise through a windowed sinc of 32 points."""
    at = np.arange(len(x)) - delays
    whole = np.floor(at).astype(np.int64)
    part = at - whole
    padded = np.pad(x, (64, 64))
    if not part.any():
        return padded[np.clip(whole, -64, len(x) + 63) + 64].astype(np.float32)
    out = np.zeros(len(x))
    for k in range(-15, 17):
        t = k - part
        weight = np.sinc(t) * (0.5 + 0.5 * np.cos(np.pi * np.clip(t / 16.5, -1, 1)))
        out += weight * padded[np.clip(whole + k, -64, len(x) + 63) + 64]
    return out.astype(np.float32)


def distort(x, wanted, kind, rate):
    """A loudspeaker driven too hard: the part of the output that is not a
    scaled copy of the input is `wanted` dB below the part that is.

    0  soft clipping, both halves of the wave alike
    1  soft clipping, one half earlier than the other
    2  a motor that weakens the further the cone is from its rest, which
       depends on what was played before
    3  the curve of Zhang and Wang (Interspeech 2018) that many papers use. It
       has a kink at zero, so it stays at some 4 dB whatever is asked for."""
    top = np.abs(x).max() + 1e-12
    if kind == 2:
        cone = scipy.signal.sosfilt(scipy.signal.butter(2, 500, fs=rate, output="sos"), x)
        cone = cone / (np.abs(cone).max() + 1e-12)

    def push(drive):
        v = x / top * drive
        if kind == 0:
            y = np.tanh(v)
        elif kind == 1:
            y = np.tanh(v + 0.5)
        elif kind == 2:
            d = cone * drive
            y = v / (1 + 0.6 * d + d * d)
        else:
            b = 1.5 * v - 0.3 * v * v
            y = 2 / (1 + np.exp(-np.where(b > 0, 4.0, 0.5) * b)) - 1
        y = y - y.mean()
        same = (y @ x) / (x @ x) * x
        return y, 10 * np.log10((same @ same) / (np.square(y - same).sum() + 1e-20))

    if kind == 3:
        y, reached = push(1.0)
    else:
        low, high = 1e-3, 50.0
        for _ in range(40):
            middle = np.sqrt(low * high)
            low, high = (middle, high) if push(middle)[1] > wanted else (low, middle)
        y, reached = push(low)
    return (y * loud_ratio(x, y)).astype(np.float32), reached


def loud_ratio(x, y):
    return np.sqrt((x @ x) / (y @ y + 1e-20))


def mu_law(x):
    """There and back through G.711 mu-law, as on a telephone line."""
    pcm = np.clip(np.round(x * 32768), -32635, 32635).astype(np.int64)
    size = np.abs(pcm) + 132
    exponent = np.floor(np.log2(size)).astype(np.int64) - 7
    mantissa = (size >> (exponent + 3)) & 15
    back = (((mantissa << 3) + 132) << exponent) - 132
    return (np.sign(pcm) * back / 32768).astype(np.float32)


class Calls:
    """`store` has a sample rate of 16 or, for calls with 48 kHz, of 48 kHz."""

    def __init__(self, archives, store, rate=16000):
        self.archives, self.store, self.rate = pathlib.Path(archives), pathlib.Path(store), rate
        self.pairs = PAIRS if rate <= 16000 else [p for p in PAIRS if "p234" not in p]

    # Recordings ------------------------------------------------------------

    @functools.lru_cache(None)
    def talker(self, name):
        if name in ("p232", "p257"):
            return Archived(self.archives / "clean_testset_wav.zip", max(self.rate, 16000), lambda n: n.startswith(name))
        return Clips(self.store, "voicebank56" if name == "p234" else "voicebank28", lambda g: g == name)

    @functools.cached_property
    def noises(self):
        """The five places of the VoiceBank-DEMAND test set, which training
        never hears: what is left of its noisy recordings without the voice."""
        return Archived(self.archives / "noisy_testset_wav.zip", max(self.rate, 16000), lambda n: True,
                        self.archives / "clean_testset_wav.zip")

    @functools.cached_property
    def places(self):
        """In which of them every noisy recording was made."""
        with zipfile.ZipFile(self.archives / "logfiles.zip") as archive:
            text = archive.read(next(n for n in archive.namelist() if "log_testset" in n and "__MACOSX" not in n)).decode()
        table = {}
        for line in text.splitlines():
            words = line.split()
            if len(words) == 3:
                table[words[0]] = words[1]
        return table

    @functools.cached_property
    def songs(self):
        if self.rate > 16000:
            return [Clips(self.store, "freesound_test", lambda g: g.startswith("music/"))]
        return [Clips(self.store, "slakh", lambda g: True), Clips(self.store, "guitarset", lambda g: True)]

    @functools.lru_cache(None)
    def measured(self, room):
        """Responses of a room, one array per place of the microphones, with a
        row for each of them."""
        places = []
        for path in sorted((self.archives / "rooms").glob(f"{room}_*")):
            if path.suffix == ".mat":
                file = scipy.io.loadmat(path)["recordings"][0, 0]
                responses, own = file["ir"], int(file["fs"][0, 0])
            else:
                responses, own = soundfile.read(path, dtype="float32", always_2d=True)
            rate = max(self.rate, 16000)
            divisor = np.gcd(own, rate)
            responses = scipy.signal.resample_poly(responses.T, rate // divisor, own // divisor, axis=-1)
            # From two milliseconds before the direct sound, like all of them.
            # Microphones keep their distance in time to the first of them.
            first = np.argmax(np.abs(responses) > 0.3 * np.abs(responses).max(-1, keepdims=True), -1)
            responses = responses[:, max(0, first.min() - rate // 500):][:, :rate]
            fade = np.minimum(1, np.arange(responses.shape[1], 0, -1) / (rate // 20))
            places.append((responses * fade).astype(np.float32))
        return places

    # One call ---------------------------------------------------------------

    def voice(self, name, parts, letters, random, rate):
        """Somebody talks in the parts named by `letters`."""
        clips = self.talker(name)
        total = int((LEAD + sum(s for _, s in parts)) * rate)
        out, at = np.zeros(total, np.float32), LEAD
        for letter, seconds in parts:
            if letter in letters:
                position, end = int(at * rate), int((at + seconds) * rate)
                while position < end - rate // 4:
                    clip = clips[random.randint(len(clips))]
                    clip = clip * 10 ** ((LOUD - loudness(clip, rate)) / 20)
                    clip = clip[:end - position].copy()
                    fade = min(len(clip), rate // 50)
                    clip[-fade:] *= np.linspace(1, 0, fade, dtype=np.float32)
                    out[position:position + len(clip)] = clip
                    position += len(clip) + int(random.uniform(0.05, 0.35) * rate)
            at += seconds
        return out

    def surroundings(self, random, number, length, rate):
        """The noise of one of the five places, 0 dBFS strong."""
        place = ("bus", "cafe", "living", "office", "psquare")[number % 5]
        choices = [i for i, n in enumerate(self.noises.names)
                   if self.places.get(pathlib.PurePath(n).stem) == place]
        sound, position, fade = np.zeros(length + rate, np.float32), 0, rate // 20
        while position < length:
            clip = self.noises[choices[random.randint(len(choices))]]
            clip = clip[rate // 20:-rate // 20] / (clip.std() + 1e-9)
            clip[:fade] *= np.sqrt(np.linspace(0, 1, fade, dtype=np.float32))
            clip[-fade:] *= np.sqrt(np.linspace(1, 0, fade, dtype=np.float32))
            take = min(len(clip), len(sound) - position)
            sound[position:position + take] += clip[:take]
            position += take - fade
        return sound[:length]

    def played(self, parts, letters, random, rate):
        """Music in the parts named by `letters`."""
        total = int((LEAD + sum(s for _, s in parts)) * rate)
        out, at = np.zeros(total, np.float32), LEAD
        for letter, seconds in parts:
            if letter in letters:
                size = int(seconds * rate)
                piece = np.zeros(0, np.float32)
                while len(piece) < size:
                    clips = self.songs[random.randint(len(self.songs))]
                    clip = clips[random.randint(len(clips))]
                    first = random.randint(max(1, len(clip) - size + 1))
                    clip = clip[first:first + size]
                    if loudness(clip, rate) > -60:
                        piece = np.concatenate([piece, clip * 10 ** ((LOUD - loudness(clip, rate)) / 20)])
                piece = piece[:size].copy()
                edge = np.minimum(1, np.minimum(np.arange(size), np.arange(size)[::-1]) / (rate // 100))
                out[int(at * rate):int(at * rate) + size] = piece * edge
            at += seconds
        return out

    @staticmethod
    def around(random, point, size, distance):
        """A place that far from a point, more beside it than above it."""
        step = random.normal(size=3)
        step[2] *= 0.3
        return np.clip(point + step / np.linalg.norm(step) * distance, 0.15, size - 0.15)

    @functools.lru_cache(None)
    def paths(self, number, halls, rate, moves):
        """What a call hears: responses from the loudspeaker to the
        microphone, first where it stands and then, if it moves, along eight
        steps to another place, and from the person, who sits 30 to 80 cm from
        the microphone."""
        random = dice(number, "room")
        # Twelve devices and eight rooms, mixed; in the set "halls" all are halls.
        if halls or number % 5 in (1, 3):
            room = HALLS[number % 4] if halls else ROOMS[(number // 5) * 2 + (number % 5 == 3)]
            places = self.measured(room)
            responses = places[random.randint(len(places))]
            still, moved = responses[random.permutation(len(responses))[:2]]
            steps = [still + (moved - still) * k / 8 for k in range(9 if moves else 1)]
            what = room
            size, decay, seed = random.uniform([2.5, 2.5, 2.3], [6.0, 5.0, 3.0]), random.uniform(0.2, 0.5), 1000 + number
            microphone = random.uniform(0.8, size - 0.8)
            mouth = self.around(random, microphone, size, random.uniform(0.3, 0.8))
        else:
            what = ("phone", None, "laptop", None, "speakers")[number % 5]
            (near, far), lowest = DEVICES[what]
            size = random.uniform([2.5, 2.5, 2.3], [6.0, 5.0, 3.0])
            decay, seed = random.uniform(0.2, 0.6), 1000 + number
            microphone = random.uniform(0.8, size - 0.8)

            speaker = self.around(random, microphone, size, random.uniform(near, far))
            mouth = self.around(random, microphone, size, random.uniform(0.3, 0.8))
            # Afterwards the loudspeaker stands somewhere else, 5 to 15 cm away,
            # or, if it is in a phone, the phone does.
            shift = random.normal(size=3)
            shift *= random.uniform(0.05, 0.15) / np.linalg.norm(shift)
            responses = [box(size, np.clip(speaker + shift * k / 8, 0.1, size - 0.1), microphone, decay, rate, seed, 0.8)
                         for k in range(9 if moves else 1)]
            size_all = min(map(len, responses))
            equaliser = scipy.signal.butter(2, lowest, "highpass", fs=rate, output="sos")
            steps = [scipy.signal.sosfilt(equaliser, r[:size_all]) for r in responses]
        person = box(size, mouth, microphone, decay, rate, seed, 0.8)
        scale = 1 / np.sqrt(np.square(steps[0]).sum())
        return [np.asarray(s * scale, np.float32) for s in steps], np.asarray(person / np.sqrt(np.square(person).sum()), np.float32), what

    def call(self, name, number):
        """The signals of one call, as floats, and what is known about it: far
        and mic for the canceller; near, echo and noise, the parts of mic; and
        timed, the far end as late as it left the loudspeaker."""
        o, out_rate = SETS[name], self.rate
        rate = max(out_rate, 16000)  # telephone calls are made at 16 kHz first
        far_name, near_name = self.pairs[number % len(self.pairs)]
        length = int((LEAD + sum(s for _, s in o.parts)) * rate)
        # The words are the same in all sets with the same parts.
        far = self.played(o.parts, "FB", dice(number, "song"), rate) if o.music \
            else self.voice(far_name, o.parts, "FB", dice(number, "far"), rate)
        if not o.far:
            far = np.zeros(length, np.float32)
        if o.far_snr is not None:  # the other one sits in a noisy place, too
            far = far + self.surroundings(dice(number, "hum"), number + 2, length, rate) * 10 ** ((LOUD - o.far_snr) / 20)
        if o.law:  # coded at 8 kHz on the way to the loudspeaker
            line = mu_law(scipy.signal.resample_poly(far, 1, rate // 8000).astype(np.float32))
            far = scipy.signal.resample_poly(line, rate // 8000, 1).astype(np.float32)[:length]
        near = self.voice(near_name, o.parts, "BN", dice(number, "near"), rate)
        steps, person, room = self.paths(number, o.halls, rate, bool(o.moves))
        near = scipy.signal.fftconvolve(near, person)[:length]

        # When the loudspeaker plays what it was given
        random = dice(number, "delay")
        delay = o.delay if o.delay is not None else float(np.exp(np.log(15) + (np.log(400) - np.log(15))
                                                                 * ((number * 7) % CALLS + random.random_sample()) / CALLS))
        time = np.arange(length) / rate
        shift = np.full(length, round(delay * rate / 1000), np.float64)
        events = []
        if o.jumps == "small":  # a playout buffer that is adjusted now and then
            at, now = 3.0, 0.0
            while at < length / rate - 2:
                step = random.choice([-20, -10, -5, 5, 10, 20])
                step = -step if delay + now + step < 5 else step
                shift[time >= at] += round(step * rate / 1000)
                now += step
                events.append(round(at, 2))
                at += random.uniform(3, 6)
        elif o.jumps:
            for at, step in zip(CHANGES, o.jumps):
                sign = 1 if delay + step > 5 and number % 2 == 0 or delay - step < 5 else -1
                step = sign * step if at == CHANGES[0] else -np.sign(shift[-1] - shift[0]) * abs(step)
                shift[time >= at + LEAD] += round(step * rate / 1000)
                events.append(at + LEAD)
        drift = o.drift * (1 if number % 2 else -1)
        shift = shift + time * drift * 1e-6 * rate
        heard = delayed(far, shift)
        timed = heard.copy()  # what the loudspeaker should play, on the clock of the microphone
        if o.jumps:  # the seams are not audible clicks
            for at in np.flatnonzero(np.abs(np.diff(shift)) > 0.5):
                edge = np.arange(max(0, at - rate // 400), min(length, at + rate // 400))
                heard[edge] *= np.abs(edge - at) / (rate // 400)
        if o.gaps:  # packets that never arrived: the loudspeaker repeats the last one, ever quieter
            size, lost = rate // 50, 0
            for k in range(1, length // size):
                lost = lost + 1 if random.random_sample() < (0.5 if lost else 0.02) else 0
                if lost:
                    heard[k * size:(k + 1) * size] = 0.6 * heard[(k - 1) * size:k * size]
        reached = None
        if o.distortion and heard.any():
            heard, reached = distort(heard, o.distortion, 3 if o.distortion < 5 else number % 3, rate)

        # From the loudspeaker to the microphone
        echo = np.zeros(length, np.float32)
        if o.echo and heard.any():
            still = scipy.signal.fftconvolve(heard, steps[0])[:length]
            if o.moves == "step":
                other, weight = scipy.signal.fftconvolve(heard, steps[-1])[:length], np.zeros(length)
                for at, target in zip(CHANGES, (1, 0)):
                    ramp = np.clip((time - at - LEAD) / 0.05, 0, 1)
                    weight = weight + (target - weight) * ramp
                    events.append(at + LEAD)
                echo = still * (1 - weight) + other * weight
            elif o.moves == "slow":  # there and back again, 8 s each way, from 10 s on
                events.append(10 + LEAD)
                place = 8 * np.abs((np.maximum(0, time - LEAD - 10) / 8 + 1) % 2 - 1)
                echo = np.zeros(length)
                for k, response in enumerate(steps):
                    weight = np.clip(1 - np.abs(place - k), 0, 1)
                    if weight.any():
                        echo += weight * scipy.signal.fftconvolve(heard, response)[:length]
            else:
                echo = still
            if o.volume:  # somebody turns the loudspeaker up, and down again
                turned = (time >= CHANGES[0] + LEAD) & (time < CHANGES[1] + LEAD)
                gain = np.convolve(np.where(turned, 10 ** (o.volume / 20), 1), np.ones(rate // 5) / (rate // 5), "same")
                gain[-rate // 5:] = gain[-rate // 5 - 1]
                echo = echo * gain
                events += [at + LEAD for at in CHANGES]
        voice_level = LOUD + min(0.0, o.ser) + o.level
        near = at_level(near, rate, voice_level)
        echo = at_level(echo, rate, voice_level - o.ser)
        far, timed = far * 10 ** (o.level / 20), timed * 10 ** (o.level / 20)

        # The room is never silent
        random = dice(number, "noise")
        hiss = scipy.fft.irfft(scipy.fft.rfft(random.normal(size=length))
                               / np.sqrt(np.maximum(np.arange(length // 2 + 1) * rate / length, 50)), length)
        noise = hiss * 10 ** ((QUIET + o.level) / 20) / hiss.std()
        if o.snr is not None:
            noise = noise + self.surroundings(random, number, length, rate) * 10 ** ((voice_level - o.snr) / 20)

        signals = {"far": far, "timed": timed, "near": near, "echo": echo, "noise": noise}
        signals = {k: np.asarray(x, np.float32) for k, x in signals.items()}
        if out_rate != rate:
            signals = {k: scipy.signal.resample_poly(x, 1, rate // out_rate).astype(np.float32) for k, x in signals.items()}
        if o.law:
            assert out_rate == 8000, "a telephone line has 8 kHz"
            signals["far"] = line[:len(signals["far"])]
        mic = signals["near"] + signals["echo"] + signals["noise"]
        mic = mu_law(mic) if o.law else np.round(np.clip(mic, -1, 32767 / 32768) * 32768).astype(np.float32) / 32768
        signals["far"] = np.round(np.clip(signals["far"], -1, 32767 / 32768) * 32768).astype(np.float32) / 32768
        parts, at = [], LEAD
        for letter, seconds in o.parts:
            parts.append((letter, at, at + seconds))
            at += seconds
        facts = {"set": name, "number": number, "far_talker": "music" if o.music else far_name, "near_talker": near_name,
                 "room": room, "delay_ms": round(delay, 1), "drift_ppm": drift, "ser_db": o.ser if o.echo else None,
                 "distortion_db": reached and round(float(reached), 1), "events": events, "parts": parts, "rate": out_rate,
                 "clipped": float((np.abs(mic) >= 0.999).mean())}
        return types.SimpleNamespace(mic=mic, rate=out_rate, facts=facts, **signals)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("archives")
    parser.add_argument("store")
    parser.add_argument("out", type=pathlib.Path)
    parser.add_argument("sets", nargs="*", help=f"among {', '.join(SETS)}; default: all")
    parser.add_argument("--rate", type=int, default=16000, choices=(8000, 16000, 48000))
    parser.add_argument("--count", type=int, default=CALLS)
    options = parser.parse_intermixed_args()
    calls = Calls(options.archives, options.store, options.rate)
    for name in options.sets or SETS:
        (options.out / name).mkdir(parents=True, exist_ok=True)
        for number in range(options.count):
            call = calls.call(name, number)
            for kind in ("far", "mic", "near"):
                soundfile.write(options.out / name / f"{number:02}_{kind}.wav", getattr(call, kind), call.rate)
            (options.out / name / f"{number:02}.json").write_text(json.dumps(call.facts))


if __name__ == "__main__":
    main()
