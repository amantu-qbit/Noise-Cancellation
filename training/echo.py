"""Puts a loudspeaker into the scenes of data.py, and the echo canceller of the
engine behind the microphone.

What the network learns to clean is what that canceller leaves, so it runs here
as it does in the engine: the same code, called through ctypes.
"""

import ctypes
import os
import pathlib
import subprocess

import numpy as np
import scipy.fft

import model as network
from data import level

BINS = 161
# For so long at most the canceller has been listening when a scene begins.
LEAD = 8


def _load():
    # That of another version of the engine, if somebody wants it.
    folder = pathlib.Path(os.environ.get("QUELL_CANCELLER") or pathlib.Path(__file__).with_name("canceller"))
    subprocess.run(["cargo", "build", "--release", "--quiet", "--manifest-path", folder / "Cargo.toml",
                    "--target-dir", folder / "target"], check=True)
    built = folder / "target/release"
    return ctypes.CDLL(str(next(path for path in built.glob("libcanceller.*") if path.suffix in (".so", ".dylib"))))


_LIB = None


def cancel(heard, played, rate, skip=0):
    """What the canceller leaves of `heard` when a loudspeaker plays `played`,
    and its two hints, [frames, 2, bins], as powers on the scale of `analyse`
    in model.py. Both without the first `skip` frames."""
    global _LIB
    _LIB = _LIB or _load()
    heard, played = np.ascontiguousarray(heard, np.float32), np.ascontiguousarray(played, np.float32)
    hop = rate // 100
    frames = len(heard) // hop
    assert len(played) == len(heard) == frames * hop
    left = np.empty((frames - skip) * hop, np.float32)
    hints = np.empty((frames - skip, 2, BINS), np.float32)
    _LIB.cancel(*(ctypes.c_size_t(n) for n in (rate, frames, skip)),
                *(a.ctypes.data_as(ctypes.c_void_p) for a in (heard, played, left, hints)))
    # At every rate, spectra in the engine are smaller by this factor.
    return left, hints * network.HOP**2


def convolve(x, response):
    size = scipy.fft.next_fast_len(len(x) + len(response), real=True)
    return scipy.fft.irfft(scipy.fft.rfft(x, size) * scipy.fft.rfft(response, size), size)[:len(x)]


def late(x, samples):
    return np.concatenate([np.zeros(samples, x.dtype), x[:len(x) - samples]]) if samples else x


def loud(x, db):
    """x with so many dB below the largest value in its loud parts."""
    return x * (10 ** (db / 20) / np.sqrt(level(x) + 1e-12))


class Echo:
    """`mixer` is the one that made the scenes; its voices, sounds and rooms
    serve here as well."""

    def __init__(self, mixer):
        self.mixer, self.rate = mixer, mixer.rate

    def content(self, random, length):
        """What comes out of a loudspeaker: mostly somebody in a call."""
        mixer, kind = self.mixer, random.random()
        if kind < 0.14:
            sound = mixer.recorded(random, length, "music")
        else:
            sound = mixer.talk(random, length)
            if kind < 0.24:  # two people, now and then at the same time
                sound = sound + mixer.talk(random, length)
        if not sound.any():
            sound = mixer.talk(random, length, dense=True)
        if 0.24 < kind < 0.39:  # and the noise around them
            behind = mixer.recorded(random, length, "place" if kind < 0.34 else "sound")
            sound = loud(sound, 0) + loud(behind, -random.uniform(3, 25))
        spectrum = scipy.fft.rfft(sound)
        hertz = np.maximum(np.arange(len(spectrum)) * (self.rate / length), 30)
        curve = random.uniform(-2, 2) * np.log2(hertz / 1000)
        if random.random() < 0.3:  # by telephone
            curve -= 60 * np.clip((hertz - random.uniform(3300, 7000)) / 300, 0, 1)
        return scipy.fft.irfft(spectrum * 10 ** (curve / 20), length).astype(np.float32)

    def loudspeaker(self, random):
        """The response of a small loudspeaker and the case around it: hardly
        any bass, a few bumps, an uneven top."""
        size = 512
        hertz = np.maximum(np.arange(size // 2 + 1) * (self.rate / size), 20)
        lowest = np.exp(random.uniform(np.log(80), np.log(600)))
        curve = -10 * random.uniform(1, 2.5) * np.log10(1 + (lowest / hertz) ** 4)
        for _ in range(random.integers(2, 7)):
            centre = np.exp(random.uniform(np.log(200), np.log(self.rate * 15 / 32)))
            width = random.uniform(0.1, 0.6)
            curve += random.uniform(-10, 10) * np.exp(-((np.log2(hertz / centre) / width) ** 2))
        # With the least delay that goes with these magnitudes.
        cepstrum = np.fft.irfft(np.maximum(curve, -80) * (np.log(10) / 20), size)
        cepstrum[1:size // 2] *= 2
        cepstrum[size // 2 + 1:] = 0
        response = np.fft.irfft(np.exp(np.fft.rfft(cepstrum)), size)
        return response * np.concatenate([np.ones(size // 2), np.hanning(size)[size // 2:]])

    def way(self, random):
        """The way from the loudspeaker to the microphone, with a power of one."""
        rooms, scale = self.mixer.rooms, self.rate // 16000
        room = np.array(rooms[random.integers(len(rooms))])
        first = int(np.argmax(np.abs(room)))
        room[:first + 40 * scale] = 0
        direct = np.zeros(len(room) + 512, np.float32)
        near = first if random.random() < 0.5 else random.integers(0, 40) * scale
        direct[near] = 1
        for _ in range(random.integers(1, 5)):  # table and case
            direct[near + random.integers(1, 60) * scale] += random.uniform(-0.6, 0.6)
        direct /= np.sqrt(np.square(direct).sum())
        room /= np.sqrt(np.square(room).sum()) + 1e-9
        # From a telephone at the ear to a loudspeaker across the room.
        direct[:len(room)] += room * 10 ** (-random.uniform(-6, 25) / 20)
        response = convolve(direct, self.loudspeaker(random))
        return (response / np.sqrt(np.square(response).sum())).astype(np.float32)

    def overdrive(self, random, x):
        """A loudspeaker that is asked too much of gives way, not to the same
        degree in both directions, and rattles."""
        peak = np.quantile(np.abs(x[::7]), 0.9995) + 1e-9
        y, strength = x / peak, random.uniform(0.1, 1)
        if random.random() < 0.5:
            edge = random.uniform(0.25, 1)
            y = np.clip(y, -edge, edge * random.uniform(0.8, 1.2))
        bent = 1.5 * y - 0.3 * y * y
        bent = 2 / (1 + np.exp(-np.where(bent > 0, 4.0, 0.5 + 3.5 * (1 - strength)) * bent)) - 1
        y = (1 - strength) * y + strength * bent
        if random.random() < 0.2:
            y += random.uniform(0.01, 0.1) * np.sign(y) * np.maximum(np.abs(y) - 0.3, 0) ** 0.5
        return (y * peak).astype(np.float32)

    def leveller(self, random, x):
        """The system makes loud parts quieter, or quiet ones louder."""
        block = self.rate // 50
        size = np.sqrt(np.square(x[:len(x) // block * block].reshape(-1, block)).mean(1)) + 1e-4
        smooth = np.empty_like(size)
        now, rise, fall = size[0], random.uniform(0.2, 0.9), random.uniform(0.005, 0.1)
        for i, s in enumerate(size):
            now += (rise if s > now else fall) * (s - now)
            smooth[i] = now
        gain = (smooth / smooth.max()) ** -random.uniform(0.1, 0.5)
        return x * np.interp(np.arange(len(x)), np.arange(len(gain)) * block, gain).astype(np.float32)

    def drift(self, x, ppm):
        """Played by a clock that is so many millionths too fast."""
        fine = scipy.fft.irfft(scipy.fft.rfft(x), 4 * len(x)) * 4
        at = np.arange(len(x)) * (4 * (1 + ppm * 1e-6))
        return np.interp(at, np.arange(len(fine)), fine).astype(np.float32)

    def coded(self, random, x):
        """After a speech codec that has to do with few bits: every band has a
        noise of its own, louder towards the top, or nothing but that noise."""
        size, hop = self.rate // 50, self.rate // 100
        count = len(x) // hop - 1
        window = np.sin(np.pi * (np.arange(size) + 0.5) / size)
        frames = np.lib.stride_tricks.sliding_window_view(x, size)[::hop][:count]
        spectrum = scipy.fft.rfft(frames * window)
        bins = spectrum.shape[1]
        power = np.square(np.abs(spectrum))
        around = np.cumsum(np.pad(power, ((0, 0), (4, 3))), 1)
        around = np.sqrt((around[:, 7:] - around[:, :-7]) / 7)
        noise = random.normal(size=(2, count, bins))
        noise = around * (noise[0] + 1j * noise[1]) * np.sqrt(0.5)
        share = 10 ** (-np.linspace(random.uniform(14, 30), random.uniform(5, 20), bins) / 20)
        if random.random() < 0.3:
            share[int(bins * random.uniform(0.4, 0.9)):] = 1
        frames = scipy.fft.irfft(np.sqrt(1 - share**2) * spectrum + share * noise, size) * window
        out = np.zeros_like(x)
        for half in range(2):  # those with even and those with odd numbers do not overlap
            part = frames[half::2].ravel()
            out[half * hop:half * hop + len(part)] += part.astype(np.float32)
        return out

    def lost(self, random, x):
        """Some packets do not arrive. What came before fills the gap."""
        size, chance = self.rate // 50, random.uniform(0.005, 0.06)
        packets = x[:len(x) // size * size].reshape(-1, size).copy()
        missing = False
        for i in range(1, len(packets)):
            missing = random.random() < (0.4 if missing else chance)
            if missing:
                packets[i] = packets[i - 1] * 0.6
        return np.concatenate([packets.ravel(), x[packets.size:]])

    def buffered(self, random, x, delay):
        """x, late by about `delay` samples: by a little more or less every few
        seconds, because packets come early or late."""
        out, at, edge = np.zeros_like(x), 0, self.rate // 400
        fade = np.linspace(0, 1, edge, dtype=np.float32)
        while at < len(x):
            end = min(len(x), at + int(random.uniform(1, 6) * self.rate))
            first = max(at, delay)
            if first < end:
                piece = x[first - delay:end - delay].copy()
                if len(piece) > 2 * edge:
                    piece[:edge] *= fade
                    piece[-edge:] *= fade[::-1]
                out[first:end] = piece
            at, delay = end, max(0, delay + int(random.normal() * 0.015 * self.rate))
        return out

    def through(self, random, played, scene):
        """What of `played` comes into the microphone. Whatever happens on the
        way happens within the last `scene` samples, or anywhere."""
        rate, length = self.rate, len(played)
        sound = played
        # A server only knows what it has sent.
        remote = random.random() < 0.25
        if remote and random.random() < 0.7:
            sound = self.coded(random, sound)
        if remote and random.random() < 0.4:
            sound = self.lost(random, sound)
        if random.random() < 0.15:
            sound = self.leveller(random, sound)
        if random.random() < 0.45:
            sound = self.overdrive(random, sound)
        if random.random() < 0.3:
            sound = self.drift(sound, random.normal() * 80)
        delay = random.uniform(0, 0.12) if random.random() < 0.5 else random.uniform(0.1, 0.5)
        delay = int(delay * rate)
        first = self.way(random)
        if remote and random.random() < 0.3:
            return convolve(self.buffered(random, sound, delay), first).astype(np.float32)
        echo = convolve(late(sound, delay), first)
        change = random.random()
        when = length - random.integers(scene) if random.random() < 0.7 else random.integers(length)
        if change < 0.12:  # a buffer somewhere has become longer or shorter
            other = max(0, delay + int(random.normal() * 0.08 * rate))
            echo[when:] = convolve(late(sound, other), first)[when:]
        elif change < 0.45:  # somebody has moved, or moves all the time
            second = self.way(random)
            other = convolve(late(sound, delay), second)
            time = np.arange(length) / rate
            if change < 0.3:
                share = np.clip((time - when / rate) / random.uniform(0.01, 1), 0, 1)
            else:
                share = 0.5 + 0.5 * np.sin(2 * np.pi * (random.uniform(0.05, 0.6) * time + random.random()))
                share *= random.uniform(0.1, 1)
            echo += share * (other - echo)
        elif change < 0.52:  # louder or softer
            echo[when:] *= 10 ** (random.uniform(-15, 15) / 20)
        return echo.astype(np.float32)

    def add(self, random, noisy, speech):
        """The scene with an echo in it, after the canceller, the speech, and
        the hints of the canceller."""
        length, rate = len(noisy), self.rate
        if random.random() < 0.3:  # nobody talks on this side
            noisy, speech = noisy - speech, np.zeros_like(speech)
        hop = rate // 100
        lead = int(random.uniform(0, LEAD) * 100) * hop if random.random() < 0.7 else 0
        played = loud(self.content(random, lead + length), random.uniform(-42, -12))
        # What the canceller has heard before is like what comes after.
        heard = np.tile(noisy, 1 + -(-lead // length))[-lead - length:]
        if random.random() > (0.33 if self.mixer.hard else 0.08):  # else somebody wears headphones
            echo = self.through(random, played, length)
            usual = level(speech) if speech.any() else 0
            if usual > 0:
                strength = 10 * np.log10(usual) - np.clip(random.normal(0, 9), -22, 22)
            else:
                strength = random.uniform(-50, -14)
            echo = loud(echo, min(strength, -8))
            if random.random() < 0.5:  # the hiss of any room and microphone
                hiss = random.normal(size=len(echo)) * 10 ** (random.uniform(-90, -55) / 20)
                echo += hiss.astype(np.float32)
            if random.random() < 0.1:  # a codec on the way back
                echo = self.coded(random, echo)
            heard = heard + echo
        elif self.mixer.hard:
            self.mixer.hard_of_example = True
        if random.random() < 0.15:  # the microphone sets its own level
            points = np.cumsum(random.normal(size=len(heard) // rate + 2)) * random.uniform(0.3, 2)
            gain = 10 ** (np.interp(np.arange(len(heard)) / rate, np.arange(len(points)), points) / 20)
            gain /= gain[lead:].max()
            heard, speech = heard * gain, (speech * gain[lead:]).astype(np.float32)
        left, hints = cancel(np.clip(heard, -1, 1), played, rate, lead // hop)
        return left, speech, hints
