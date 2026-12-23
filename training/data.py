"""Builds training examples on the fly: speech, rooms, noise, levels, bands.

Nothing is stored: an example depends only on the seed it is asked for.
"""

import collections
import pathlib

import numpy as np
import scipy.fft

SECONDS = 4

SPEECH = {"voicebank28": 0.17, "voicebank56": 0.29, "spanish": 0.31, "mandarin": 0.08,
          "german": 0.07, "german_emotional": 0.08}
NOISE = ("demand", "freesound18", "freesound19", "freesound_test", "slakh", "guitarset")

# Sounds of offices and homes come up more often than the others.
COMMON = {
    "Computer_keyboard": 12, "Writing": 3, "Drawer_open_or_close": 3, "Knock": 3,
    "Keys_jangling": 3, "Telephone": 3, "Printer": 4, "Squeak": 2, "Tap": 3, "Slam": 3,
    "Mechanical_fan": 4, "Walk_and_footsteps": 3, "Dishes_and_pots_and_pans": 3,
    "Cutlery_and_silverware": 3, "Microwave_oven": 2, "Bark": 4, "Cupboard_open_or_close": 3,
    "Traffic_noise_and_roadway_noise": 3, "Car_passing_by": 2, "Cough": 2,
}


class Store:
    """The clips of one data set, read from disk as they are needed."""

    def __init__(self, folder, name, held_out=False):
        index = np.load(folder / f"{name}.npz")
        keep = index["held_out"] == held_out
        self.samples = np.memmap(folder / f"{name}.i16", np.int16, "r")
        self.start, self.length = index["start"][keep], index["length"][keep]
        self.groups = {}
        for i, group in enumerate(index["group"][keep]):
            self.groups.setdefault(str(group), []).append(i)

    def clip(self, i, random=None, longest=None):
        start, length = self.start[i], self.length[i]
        if longest and length > longest:
            start += random.integers(length - longest + 1)
            length = longest
        return self.samples[start:start + length].astype(np.float32) * (1 / 32768)


Source = collections.namedtuple("Source", "store clips weight label")


def level(x):
    """The power of the parts of a signal that are not silence."""
    frames = x[:len(x) // 320 * 320].reshape(-1, 320)
    power = np.einsum("ij,ij->i", frames, frames) / 320
    active = power > power.max() * 1e-3
    return power[active].mean() if active.any() else 0.0


class Mixer:
    """Mixes the stores in a folder, all of which hold audio at `rate`."""

    def __init__(self, folder, held_out=False, rate=16000, seconds=SECONDS):
        folder = pathlib.Path(folder)
        self.rate, self.length = rate, seconds * rate
        # Sources are made a little longer than an example, because changing
        # the pitch shortens some of them, and long enough for the response of
        # a room to end.
        self.work = scipy.fft.next_fast_len(self.length * 5 // 4, real=True)
        self.speech, weights = [], []
        for name, weight in SPEECH.items():
            if (folder / f"{name}.npz").exists():
                store = Store(folder, name, held_out)
                if store.groups:
                    self.speech.append((store, list(store.groups)))
                    weights.append(weight)
        self.speech_weights = np.array(weights) / np.sum(weights)
        self.kinds = {"place": [], "sound": [], "music": []}
        for name in NOISE:
            if not (folder / f"{name}.npz").exists():
                continue
            store = Store(folder, name, held_out and name != "demand")
            for group, clips in store.groups.items():
                kind, label = group.split("/")
                # A whole track counts for more than a clip of one instrument.
                weight = COMMON.get(label, 6 if name in ("slakh", "guitarset") else 1)
                self.kinds[kind].append(Source(store, clips, weight, label))
        rooms = folder / "rooms.npy"
        self.rooms = np.load(rooms, mmap_mode="r") if rooms.exists() else []
        self.measured = len(self.rooms) - 1500

    # Sources ---------------------------------------------------------------

    def talker(self, random):
        store, speakers = self.speech[random.choice(len(self.speech), p=self.speech_weights)]
        return store, store.groups[speakers[random.integers(len(speakers))]]

    def talk(self, random, length, dense=False):
        """One person talking, with pauses."""
        store, clips = self.talker(random)
        out = np.zeros(length, np.float32)
        position = 0 if dense or random.random() < 0.6 else random.integers(self.rate * 3 // 2)
        first = True
        while position < length:
            clip = store.clip(clips[random.integers(len(clips))])
            if first and random.random() < 0.5:  # begin within a sentence
                clip = clip[random.integers(len(clip) // 2 + 1):]
            first = False
            take = min(len(clip), length - position)
            out[position:position + take] = clip[:take]
            pause = 0.3 if dense else random.choice([0.3, 1.5], p=[0.6, 0.4])
            position += take + int(random.random() * pause * self.rate)
        return out

    def babble(self, random, length):
        out = np.zeros(length, np.float32)
        for _ in range(random.integers(4, 10)):
            voice = self.talk(random, length, dense=True)
            out += voice * (10 ** (random.uniform(-9, 0) / 20) / np.sqrt(level(voice) + 1e-9))
        return out

    def recorded(self, random, length, kind):
        """A place, a string of sounds of one class, or music."""
        choices = self.kinds[kind]
        weights = np.array([choice.weight for choice in choices], float)
        store, clips, _, _ = choices[random.choice(len(choices), p=weights / weights.sum())]
        out = np.zeros(length, np.float32)
        position = 0
        dense = kind != "sound" or random.random() < 0.4
        if not dense:
            position = random.integers(self.rate)
        repeat = clips[random.integers(len(clips))]
        while position < length:
            i = repeat if random.random() < 0.5 else clips[random.integers(len(clips))]
            clip = store.clip(i, random, length)
            take = min(len(clip), length - position)
            gain = 10 ** (random.normal() * 3 / 20)
            out[position:position + take] += clip[:take] * gain
            position += take
            if not dense:
                position += int(random.exponential(0.6) * self.rate)
        return out

    def synthetic(self, random, length):
        """Steady noise of any colour, that of a voice included, hum, or the
        whine of a machine."""
        bins = length // 2 + 1
        hertz = np.arange(bins, dtype=np.float32) * (self.rate / length)
        slope = random.uniform(-2.2, 0.4) / 2
        shape = (np.maximum(hertz, 40) / 1000) ** slope
        for _ in range(random.integers(4)):
            centre, width = np.exp(random.uniform(np.log(80), np.log(7000))), random.uniform(0.1, 1)
            octave = np.log2(np.maximum(hertz, 20) / centre) / width
            shape *= 10 ** (random.uniform(-15, 15) / 20 * np.exp(-octave * octave))
        if random.random() < 0.3:
            shape = np.abs(scipy.fft.rfft(self.talk(random, length, dense=True)))
        noise = random.normal(size=(2, bins)).astype(np.float32)
        spectrum = (noise[0] + 1j * noise[1]) * shape
        if random.random() < 0.35:
            base = random.choice([50, 60, random.uniform(70, 700)])
            harmonics = np.arange(1, random.integers(2, 30)) * base
            harmonics = harmonics[harmonics < 0.49 * self.rate]
            at = np.round(harmonics * length / self.rate).astype(int)
            strength = random.uniform(0.2, 1, len(at)) * np.arange(1, len(at) + 1) ** -random.uniform(0, 1.5)
            level = np.sqrt((np.abs(spectrum) ** 2).sum()) * random.uniform(0.3, 3)
            spectrum[at] += level * strength * np.exp(2j * np.pi * random.random(len(at)))
        out = scipy.fft.irfft(spectrum.astype(np.complex64), length)
        if random.random() < 0.3:  # comes and goes
            time = np.arange(length, dtype=np.float32) / self.rate
            swing = np.sin(2 * np.pi * (random.uniform(0.1, 3) * time + random.random()))
            out *= 10 ** (random.uniform(1, 8) / 20 * swing)
        return out

    def clicks(self, random, length):
        """Somebody types, taps or clicks: short bursts, each with the sound of
        one of a few keys."""
        keys = []
        for _ in range(random.integers(2, 8)):
            time = np.arange(int(self.rate * random.uniform(0.01, 0.06)), dtype=np.float32) / self.rate
            burst = random.normal(size=len(time)) * np.exp(-time / random.uniform(0.0005, 0.008))
            for _ in range(random.integers(0, 4)):  # what rings along
                hertz = np.exp(random.uniform(np.log(150), np.log(0.45 * self.rate)))
                burst += random.uniform(0.2, 3) * np.sin(2 * np.pi * (hertz * time + random.random())) \
                    * np.exp(-time / random.uniform(0.001, 0.015))
            keys.append(burst / np.sqrt(np.square(burst).sum()))
        out = np.zeros(length + self.rate, np.float32)
        pace, release = np.exp(random.uniform(np.log(0.05), np.log(0.8))), random.random() < 0.7
        at = random.exponential(0.3)
        while at * self.rate < length:
            key, loud = keys[random.integers(len(keys))], 10 ** (random.normal() * 4 / 20)
            where = int(at * self.rate)
            out[where:where + len(key)] += key * loud
            if release:
                key, where = keys[random.integers(len(keys))], where + int(random.uniform(0.03, 0.15) * self.rate)
                out[where:where + len(key)] += key * loud * random.uniform(0.1, 0.7)
            at += pace * random.gamma(3) / 3 + (random.exponential(1.0) if random.random() < 0.07 else 0)
        return out[:length]

    # Shaping ---------------------------------------------------------------

    def shape(self, random, x, room, stretch, strength):
        """Equalise, place in a room, and change speed and pitch, in one go."""
        size = len(x)
        spectrum = scipy.fft.rfft(x)
        octave = np.log2(np.maximum(np.arange(len(spectrum)) * (self.rate / size), 30) / 1000)
        curve = random.uniform(-1, 1) * strength / 3 * octave
        for _ in range(3):
            centre, width = random.uniform(-4.5, 3), random.uniform(0.4, 1.5)
            curve += random.uniform(-1, 1) * strength * np.exp(-(((octave - centre) / width) ** 2))
        spectrum *= (10 ** (curve / 20)).astype(np.float32)
        if room is not None:
            spectrum *= scipy.fft.rfft(self.rooms[room], size)
        if stretch != 1.0:
            size = scipy.fft.next_fast_len(int(size * stretch), real=True)
            bins = size // 2 + 1
            if bins <= len(spectrum):
                spectrum = spectrum[:bins]
            else:
                spectrum = np.pad(spectrum, (0, bins - len(spectrum)))
        return scipy.fft.irfft(spectrum, size)[:self.length]

    def room(self, random, chance):
        if random.random() > chance or not len(self.rooms):
            return None
        # Half of them measured rooms, half simulated ones.
        if random.random() < 0.5:
            return random.integers(self.measured)
        return self.measured + random.integers(len(self.rooms) - self.measured)

    # Examples --------------------------------------------------------------

    def example(self, seed, loudness=None):
        """Returns the noisy signal and the speech in it. `loudness` is that
        of the speech, in dB below the largest value a recording can hold."""
        random = np.random.default_rng(seed)
        speech = np.zeros(self.length, np.float32)
        if random.random() > 0.06:
            speech = self.talk(random, self.work)
            if random.random() < 0.15:  # after listening for a while
                first = random.integers(1, self.length * 11 // 16)
                speech = np.concatenate([np.zeros(first, np.float32), speech[:-first]])
            speech = self.shape(random, speech, self.room(random, 0.45),
                                random.uniform(0.88, 1.14) if random.random() < 0.6 else 1.0, 6)
        power = level(speech)
        noise = np.zeros(self.length, np.float32)
        if power == 0 or random.random() > 0.04:
            for _ in range(random.choice([1, 2, 3], p=[0.6, 0.3, 0.1])):
                noise += self.noise(random)
        loud = level(noise)
        if power > 0 and loud > 0:
            # Every fourth voice is in a quiet room.
            quiet = random.random() < 0.25
            snr = random.uniform(20, 45) if quiet else np.clip(random.normal(6, 9), -10, 35)
            noise *= np.sqrt(power / loud) * 10 ** (-snr / 20)
        noisy = speech + noise
        # Bring the whole to a level found in calls and recordings.
        reference = power if power > 0 else level(noisy)
        if reference > 0:
            if loudness is None:
                loudness = random.uniform(-48, -14)
            gain = 10 ** (loudness / 20) / np.sqrt(reference)
            gain = min(gain, 1 / (np.abs(speech).max() + 1e-9))
            # Whatever is louder than a recording can hold is cut off.
            speech, noisy = speech * gain, np.clip(noisy * gain, -1, 1)
        choice = random.random()
        if self.rate == 16000 and choice < 0.24:
            low = random.choice([0, 0, 120, 300])
            high = 4000 if choice < 0.16 else random.uniform(3400, 7900)
            speech, noisy = self.band_limit(speech, low, high), self.band_limit(noisy, low, high)
        elif self.rate > 16000 and choice < 0.35:
            high = random.uniform(9000, 0.47 * self.rate)
            speech, noisy = self.band_limit(speech, 0, high), self.band_limit(noisy, 0, high)
        return noisy, speech

    def noise(self, random):
        kinds = ["place", "sound", "music", "babble", "clicks", "synthetic"]
        chance = np.array([0.20, 0.36, 0.13, 0.11, 0.10, 0.10])
        chance *= [bool(self.kinds.get(kind, True)) for kind in kinds]
        kind = random.choice(kinds, p=chance / chance.sum())
        if kind == "synthetic":
            out = self.synthetic(random, self.work)[:self.length]
        else:
            source = self.babble(random, self.work) if kind == "babble" \
                else self.clicks(random, self.work) if kind == "clicks" \
                else self.recorded(random, self.work, kind)
            out = self.shape(random, source, self.room(random, 0.1 if kind == "place" else 0.35),
                             random.uniform(0.85, 1.15) if random.random() < 0.6 else 1.0, 9)
        return out * (10 ** (random.uniform(-12, 0) / 20) / np.sqrt(level(out) + 1e-12))

    def batch(self, seeds):
        pairs = [self.example(seed) for seed in seeds]
        return np.stack([a for a, _ in pairs]), np.stack([b for _, b in pairs])

    def band_limit(self, x, low, high):
        spectrum = scipy.fft.rfft(x)
        hertz = np.arange(len(spectrum)) * (self.rate / len(x))
        spectrum *= np.clip((hertz - low) / 40 + 1, 0, 1) * np.clip((high - hertz) / 40, 0, 1)
        return scipy.fft.irfft(spectrum.astype(np.complex64), len(x))
