"""Builds training examples on the fly: speech, rooms, noise, levels, bands.

Nothing is stored: an example depends only on the seed it is asked for.
"""

import collections
import pathlib

import numpy as np
import scipy.fft

SECONDS = 4

# The sets of prepare.py, and those of gather.py that stand in for some of them.
SPEECH = {"voicebank28": 0.17, "voicebank56": 0.29, "spanish": 0.31, "mandarin": 0.08,
          "german": 0.07, "german_emotional": 0.08, "vctk": 0.29, "fleurs": 0.2, "fleurs2": 0.19}
NOISE = ("demand", "freesound18", "freesound19", "freesound_test", "slakh", "guitarset", "freesound50", "musan")

# Sounds of offices and homes come up more often than the others.
COMMON = {
    "Computer_keyboard": 12, "Writing": 3, "Drawer_open_or_close": 3, "Knock": 3,
    "Keys_jangling": 3, "Telephone": 3, "Printer": 4, "Squeak": 2, "Tap": 3, "Slam": 3,
    "Mechanical_fan": 4, "Walk_and_footsteps": 3, "Dishes_and_pots_and_pans": 3,
    "Cutlery_and_silverware": 3, "Microwave_oven": 2, "Bark": 4, "Cupboard_open_or_close": 3,
    "Traffic_noise_and_roadway_noise": 3, "Car_passing_by": 2, "Cough": 2,
    "Typing": 12, "Door": 3, "Camera": 2, "Tick": 2, "Zipper_(clothing)": 2, "Chink_and_clink": 2,
    "Crumpling_and_crinkling": 2, "Scissors": 2,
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
        # Clicks of lips, tongues and mice in the clean recordings (gather.py).
        self.bursts, place = {}, np.cumsum(keep) - 1
        for clip, first, last in index["bursts"] if "bursts" in index else ():
            if keep[clip]:
                self.bursts.setdefault(int(place[clip]), []).append((int(first), int(last)))

    def clip(self, i, random=None, longest=None):
        start, length = self.start[i], self.length[i]
        if longest and length > longest:
            start += random.integers(length - longest + 1)
            length = longest
        return self.samples[start:start + length].astype(np.float32) * (1 / 32768)

    def parts(self, i, rate):
        """A clip, and what of it is a click that belongs to no word. In the
        rest, a copy of the quietest moment nearby fills the gap."""
        clip = self.clip(i)
        lone = np.zeros_like(clip)
        edge = rate // 500
        for first, last in self.bursts.get(i, ()):
            a, b = max(0, first - edge), min(len(clip), last + 4 * edge)
            size = b - a
            near = range(max(0, a - rate // 2), min(len(clip) - size, b + rate // 2), size // 2 + 1)
            beside = [clip[c:c + size] for c in near if c + size <= a or c >= b]
            fill = min(beside, key=lambda x: np.square(x).sum()) if beside else np.zeros(size, np.float32)
            if np.square(fill).sum() > np.square(clip[a:b]).sum():
                continue
            share = np.minimum(1, np.minimum(np.arange(1, size + 1), np.arange(size, 0, -1)) / edge).astype(np.float32)
            lone[a:b] = share * (clip[a:b] - fill)
        return clip, lone


Source = collections.namedtuple("Source", "store clips weight label")


def level(x):
    """The power of the parts of a signal that are not silence."""
    frames = x[:len(x) // 320 * 320].reshape(-1, 320)
    power = np.einsum("ij,ij->i", frames, frames) / 320
    active = power > power.max() * 1e-3
    return power[active].mean() if active.any() else 0.0


class Mixer:
    """Mixes the stores in a folder, all of which hold audio at `rate`."""

    def __init__(self, folder, held_out=False, rate=16000, seconds=SECONDS, lone=0.0, strip=False, quiet=0.55,
                 stops=0.0, hard=0.0, sudden=0.0, clear=False):
        """`lone` is the share of scenes in which somebody clicks now and then,
        `quiet` that of quiet rooms among these. With `strip`, clicks in the
        clean recordings count as noise. `stops` is the share of clips that get
        pauses where the mouth is closed for a p, t or k, so that more words
        begin with one after a pause; the background of the clip runs on
        through some of them. `hard` is the share of scenes with a voice that
        the network of version 0.2 damages: one that the microphone cuts off,
        a high one, or one without its low tones; `hard_of_example` tells
        whether the last one was of that kind. `sudden` is the share of scenes
        in which something else happens at once: a dog, a door, a horn. They
        are where the clicks are. If `clear`, the clicks keep away from the
        words. With `aside`, the clicks are not in the noisy signal:
        `clicks_of_example` holds those of the last one."""
        folder = pathlib.Path(folder)
        self.lone, self.strip, self.quiet, self.stops, self.aside = lone, strip, quiet, stops, False
        self.hard, self.hard_of_example, self.sudden, self.clear = hard, False, sudden, clear
        self.after = 0.0  # the share of scenes in which somebody falls silent and a sound or music goes on
        self.calm = False  # voices in quiet rooms are `hard_of_example` too, and some rooms are quieter still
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
        # Single clicks: of switches, keys and cameras (events.py), and those
        # that people made with their own mice (mice.py).
        self.sources = []
        for name in ("events", "mice") if stops else ("events",):
            if (folder / f"{name}.npz").exists():
                store = Store(folder, name, held_out)
                self.sources.append([(store, clips) for clips in store.groups.values()])
        rooms = folder / "rooms.npy"
        self.rooms = np.load(rooms, mmap_mode="r") if rooms.exists() else []
        self.measured = len(self.rooms) - 1500

    # Sources ---------------------------------------------------------------

    def talker(self, random):
        store, speakers = self.speech[random.choice(len(self.speech), p=self.speech_weights)]
        return store, store.groups[speakers[random.integers(len(speakers))]]

    def talk(self, random, length, dense=False, apart=False):
        """One person talking, with pauses. If `apart`, the clicks between the
        words come as a second row, and as a third one the background of the
        recording where it fills a pause."""
        store, clips = self.talker(random)
        out = np.zeros((3, length) if apart else length, np.float32)
        runs_on = apart and self.stops and random.random() < 0.5
        position = 0 if dense or random.random() < 0.6 else random.integers(self.rate * 3 // 2)
        first = True
        while position < length:
            i = clips[random.integers(len(clips))]
            if apart:
                clip, lone = store.parts(i, self.rate)
                clip = np.stack([clip - lone, lone, np.zeros_like(lone)])
                still = self.background(clip[0]) if runs_on else None
                if self.stops and random.random() < self.stops:
                    clip = self.opened(random, clip, still)
            else:
                clip = store.clip(i)
            if first and random.random() < 0.5:  # begin within a sentence
                clip = clip[..., random.integers(clip.shape[-1] // 2 + 1):]
            first = False
            take = min(clip.shape[-1], length - position)
            if apart:  # a hard edge is a click as well
                edge = min(self.rate // 50, take // 2)
                ramp = np.square(np.sin(np.linspace(0, np.pi / 2, edge, dtype=np.float32)))
                clip = clip[..., :take].copy()
                clip[..., :edge] *= ramp
                clip[..., take - edge:] *= ramp[::-1]
            out[..., position:position + take] = clip[..., :take]
            pause = 0.3 if dense else random.choice([0.3, 1.5], p=[0.6, 0.4])
            pause = int(random.random() * pause * self.rate)
            position += take
            if apart and still is not None:
                fill = self.filled(still, min(pause, length - position))
                out[2, position:position + len(fill)] = fill
            position += pause
        return out

    def background(self, voice):
        """The quietest 150 ms of a clip."""
        size, hop = self.rate * 3 // 20, self.rate // 100
        if len(voice) < 2 * size:
            return None
        energy = np.concatenate([[0], np.cumsum(np.square(voice[:len(voice) // hop * hop], dtype=np.float64))])[::hop]
        first = int(np.argmin(energy[size // hop:] - energy[:-(size // hop)])) * hop
        return voice[first:first + size]

    def filled(self, still, size):
        """So many samples of that background, forth and back."""
        if size <= 0:
            return np.zeros(0, np.float32)
        loop = np.concatenate([still, still[::-1]])
        out = np.tile(loop, size // len(loop) + 1)[:size].copy()
        edge = min(self.rate // 100, size // 2)
        ramp = np.linspace(0, 1, edge, dtype=np.float32)
        out[:edge] *= ramp
        out[size - edge:] *= ramp[::-1]
        return out

    def opened(self, random, clip, still):
        """Longer pauses where the mouth is closed: what follows, mostly a p,
        t or k, then begins a word."""
        hop = self.rate // 200
        count = clip.shape[1] // hop
        size = 10 * np.log10(np.square(clip[0, :count * hop].reshape(count, hop)).mean(1) + 1e-10)
        top = np.percentile(size, 95)
        quiet = np.lib.stride_tricks.sliding_window_view(size, 4)[:-2].max(1)  # hops i to i + 3 of 5 ms
        rises = np.maximum(size[4:-1], size[5:])  # and the two after them
        places = np.flatnonzero((quiet < top - 20) & (rises > quiet + 14) & (rises > top - 28))
        if not len(places):
            return clip
        cuts, last = [], -100
        for place in sorted(random.permutation(places)[:random.integers(1, 5)]):
            if place - last > 20:
                cuts.append((place + 3) * hop + hop // 2)
                last = place
        parts, before, edge = [], 0, self.rate // 400
        ramp = np.linspace(0, 1, edge, dtype=np.float32)
        for cut in [*cuts, clip.shape[1]]:
            part = clip[:, before:cut].copy()
            if before:
                part[:, :edge] *= ramp[:part.shape[1]]
            if cut < clip.shape[1]:
                part[:, -edge:] *= ramp[::-1][-part.shape[1]:]
                gap = np.zeros((3, int(self.rate * np.exp(random.uniform(np.log(0.15), np.log(1.5))))), np.float32)
                if still is not None:
                    gap[2] = self.filled(still, gap.shape[1])
                part = np.concatenate([part, gap], 1)
            parts.append(part)
            before = cut
        return np.concatenate(parts, 1)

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

    def press(self, random):
        """A button goes down or comes up, computed: one to three hits within a
        few milliseconds, each of which makes the case ring."""
        size = int(self.rate * random.uniform(0.02, 0.07))
        time = np.arange(size, dtype=np.float32) / self.rate
        out = np.zeros(size, np.float32)
        modes = [(np.exp(random.uniform(np.log(350), np.log(1300))), random.uniform(0.002, 0.012),
                  random.uniform(0, 0.8))]
        for _ in range(random.integers(2, 7)):
            modes.append((np.exp(random.uniform(np.log(1500), np.log(0.46 * self.rate))),
                          np.exp(random.uniform(np.log(0.0004), np.log(0.006))), random.uniform(0.2, 1)))
        hiss = np.exp(random.uniform(np.log(0.0003), np.log(0.003)))
        for hit in range(random.choice([1, 2, 3], p=[0.45, 0.35, 0.2])):
            first = int(self.rate * (0.001 + (random.uniform(0.001, 0.008) if hit else 0)))
            late = time[:size - first]
            one = random.uniform(0.3, 2) * random.normal(size=len(late)).astype(np.float32) * np.exp(-late / hiss)
            for hertz, decay, strength in modes:
                one += strength * random.uniform(0.4, 1.3) * np.sin(2 * np.pi * hertz * late + random.uniform(0, 6.3)) \
                    * np.exp(-late / decay)
            out[first:] += one * (random.uniform(0.2, 1) if hit else 1)
        if random.random() < 0.4:  # and the table below
            hertz = random.uniform(70, 300)
            out += random.uniform(0.05, 0.6) * np.sin(2 * np.pi * hertz * time) \
                * np.exp(-time / random.uniform(0.005, 0.025))
        out *= np.minimum(1, (size - np.arange(size)) / (0.3 * size)).astype(np.float32)
        return out / (np.abs(out).max() + 1e-9)

    def button(self, random):
        """One mouse, switch or key: what it sounds like when it goes down, and
        when it comes up. Recorded, or computed."""
        if self.sources and random.random() < (0.7 if self.stops else 0.6):
            kind = self.sources[random.integers(len(self.sources))]
            store, source = kind[random.integers(len(kind))]
            fast = random.uniform(0.75, 1.35)

            def take():
                x = store.clip(source[random.integers(len(source))])
                return np.interp(np.arange(0, len(x) - 1, fast), np.arange(len(x)), x).astype(np.float32)
        else:
            def take():
                return self.press(random)
        down, up = take(), take()
        return down / np.abs(down).max(), up / np.abs(up).max() * 10 ** (-random.uniform(-2, 18) / 20)

    def words(self, speech):
        """Where somebody talks: first and last hop of 10 ms. What is less
        than 70 ms apart belongs together."""
        hop = self.rate // 100
        size = np.square(speech[:len(speech) // hop * hop].reshape(-1, hop)).mean(1)
        talking = size > size.max() * 10**-3.8
        words = []
        for a, b in np.flatnonzero(np.diff(np.r_[0, talking.astype(int), 0])).reshape(-1, 2):
            if words and a - words[-1][1] < 7:
                words[-1][1] = b
            else:
                words.append([a, b])
        return words

    def free(self, words, length):
        """The times in seconds, from and to, at which a click cannot be a
        consonant: from 50 ms after a word to 80 ms before the next one. Under
        the voice nobody hears one, and there the network would only learn to
        distrust everything short in a voice."""
        ends = [0.0, *(b / 100 + 0.05 for _, b in words)]
        starts = [*(a / 100 - 0.08 for a, _ in words), length / self.rate]
        return np.array([(a, b) for a, b in zip(ends, starts) if b - a > 0.02]).reshape(-1, 2)

    def happenings(self, random, speech):
        """Everyday sounds that begin at once, mostly while nobody speaks, for
        a tenth of a second to three. The power of each while it sounds: 1."""
        words, choices = self.words(speech), self.kinds["sound"]
        chance = np.array([choice.weight for choice in choices], float)
        around = zip([[0, 0], *words], [*words, [len(speech) * 100 // self.rate, 0]])
        gaps = [(b, a) for (_, b), (a, _) in around if a - b > 15]
        out = np.zeros(len(speech), np.float32)
        for _ in range(1 + random.poisson(0.8 * len(speech) / (4 * self.rate))):
            store, clips, _, _ = choices[random.choice(len(choices), p=chance / chance.sum())]
            size = int(self.rate * np.exp(random.uniform(np.log(0.1), np.log(3))))
            i = clips[random.integers(len(clips))]
            clip = (store.clip(i)[:size] if random.random() < 0.5 else store.clip(i, random, size)).copy()
            if gaps and random.random() < 0.75:
                a, b = gaps[random.integers(len(gaps))]
                at = int(random.uniform(a, b) / 100 * self.rate)
            else:
                at = random.integers(len(speech))
            clip = clip[:len(speech) - at]
            loud = level(clip) if len(clip) > 640 else 0.0
            if loud > 0:
                first, last = min(len(clip), self.rate // 500), min(len(clip), self.rate // 50)
                clip[:first] *= np.linspace(0, 1, first, dtype=np.float32)
                clip[-last:] *= np.linspace(1, 0, last, dtype=np.float32)
                out[at:at + len(clip)] += clip / np.sqrt(loud) * 10 ** (random.normal() * 4 / 20)
        return out

    def lone_clicks(self, random, speech):
        """Somebody clicks now and then: between the words, shortly before
        one, shortly after one, or while talking. Peak of the loudest: 1."""
        words = self.words(speech)
        out = np.zeros(len(speech) + self.rate, np.float32)
        down, up = self.button(random)
        free = self.free(words, len(speech)) if self.clear else None
        if free is not None and not len(free):  # somebody talks all the time
            return out[:len(speech)]
        for _ in range(1 + random.poisson(3.5 * len(speech) / (4 * self.rate))):
            if random.random() < 0.1:
                down, up = self.button(random)
            where = random.random()
            if self.clear:
                a, b = free[random.choice(len(free), p=(size := np.sqrt(free[:, 1] - free[:, 0])) / size.sum())]
                if where < 0.4:
                    at = random.uniform(a, b)
                elif where < 0.7:  # soon after a word
                    at = min(b, a + random.uniform(0, 0.3))
                else:  # shortly before the next one
                    at = max(a, b - random.uniform(0, 0.3))
            elif not words or where < 0.3:
                at = random.uniform(0, len(speech) / self.rate)
            elif where < 0.62:  # before a word
                at = words[random.integers(len(words))][0] / 100 - random.uniform(0.0, 0.25)
            elif where < 0.9:  # after one
                at = words[random.integers(len(words))][1] / 100 + random.uniform(-0.01, 0.25)
            else:
                a, b = words[random.integers(len(words))]
                at = random.uniform(a, b) / 100
            kind, held = random.random(), random.uniform(0.05, 0.19)
            if kind < 0.6:  # a click
                beats = [(0, down), (held, up)]
            elif kind < 0.72:  # a double click
                again = held + random.uniform(0.05, 0.2)
                beats = [(0, down), (held, up), (again, down), (again + random.uniform(0.05, 0.15), up)]
            elif kind < 0.82:  # something is dragged
                beats = [(0, down), (random.uniform(0.3, 2), up)]
            elif kind < 0.95:
                beats = [(0, down if random.random() < 0.7 else up)]
            else:  # a wheel
                pace = random.uniform(0.03, 0.1)
                beats = [(i * pace, up) for i in range(random.integers(3, 11))]
            loud = 10 ** (random.normal() * 3 / 20)
            for later, sound in beats:
                first = int((at + later) * self.rate)
                if self.clear and not ((free[:, 0] <= at + later) & (at + later <= free[:, 1])).any():
                    continue
                if 0 <= first < len(speech):
                    out[first:first + len(sound)] += sound * loud * 10 ** (random.normal() * 1.5 / 20)
        return out[:len(speech)]

    # Shaping ---------------------------------------------------------------

    def shape(self, random, x, room, stretch, strength):
        """Equalise, place in a room, and change speed and pitch, in one go."""
        size = x.shape[-1]
        spectrum = scipy.fft.rfft(x)
        octave = np.log2(np.maximum(np.arange(spectrum.shape[-1]) * (self.rate / size), 30) / 1000)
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
            if bins <= spectrum.shape[-1]:
                spectrum = spectrum[..., :bins]
            else:
                missing = bins - spectrum.shape[-1]
                spectrum = np.pad(spectrum, [(0, 0)] * (spectrum.ndim - 1) + [(0, missing)])
        return scipy.fft.irfft(spectrum, size)[..., :self.length]

    def room(self, random, chance):
        if random.random() > chance or not len(self.rooms):
            return None
        # Half of them measured rooms, half simulated ones, if there are both.
        if self.measured and random.random() < 0.5:
            return random.integers(self.measured)
        return self.measured + random.integers(len(self.rooms) - self.measured)

    # Examples --------------------------------------------------------------

    def example(self, seed, loudness=None):
        """Returns the noisy signal and the speech in it. `loudness` is that
        of the speech, in dB below the largest value a recording can hold."""
        random = np.random.default_rng(seed)
        speech, smacks, own = np.zeros((3, self.length), np.float32)
        kind = random.choice(["cut", "high", "thin"]) if self.hard and random.random() < self.hard else None
        self.hard_of_example = kind is not None
        if random.random() > 0.06:
            # Faster means higher: laughing, children, excitement.
            fast = random.uniform(1.2, 1.9) if kind == "high" else 1.0
            work = scipy.fft.next_fast_len(int(self.work * fast), real=True) if fast > 1 else self.work
            both = self.talk(random, work, apart=self.strip)
            both = both.reshape(-1, work)
            if random.random() < 0.15:  # after listening for a while
                first = random.integers(1, self.length * 11 // 16)
                both = np.concatenate([np.zeros((len(both), first), np.float32), both[:, :-first]], axis=1)
            room = self.room(random, 0.45)
            stretch = random.uniform(0.88, 1.14) if random.random() < 0.6 else 1.0
            both = self.shape(random, both, room, 1 / fast if fast > 1 else stretch, 6)
            speech = both[0]
            if self.strip:
                smacks, own = both[1:]
        power = level(speech)
        alone = False
        if self.after and kind is None and power > 0 and random.random() < self.after:
            ends = [int((b / 100 + 0.1) * self.rate) for _, b in self.words(speech)]
            ends = [end for end in ends if 0.1 * self.length < end < 0.7 * self.length]
            if ends:
                end, alone, fade = ends[random.integers(len(ends))], True, self.rate // 20
                gone = np.zeros(self.length, np.float32)
                gone[:end] = 1
                gone[end:end + fade] = np.linspace(1, 0, fade, dtype=np.float32)
                speech, smacks, own = speech * gone, smacks * gone, own * gone
                self.hard_of_example = True
        # Nobody clicks near voices that have to be learnt first.
        clicking = random.random() < self.lone and kind is None
        noise = np.zeros(self.length, np.float32)
        quiet = True  # unless there is any noise
        # A few microphones are silent when nobody speaks.
        if alone:
            noise += self.noise(random, ["sound", "sound", "sound", "music"][random.integers(4)])
        elif power == 0 or random.random() > (0.12 if clicking and self.stops else 0.04):
            for _ in range(random.choice([1, 2, 3], p=[0.6, 0.3, 0.1])):
                noise += self.noise(random)
        loud = level(noise)
        if power > 0 and loud > 0:
            # Every fourth voice is in a quiet room, and more of those among clicks.
            quiet = random.random() < (self.quiet if clicking else 0.25)
            snr = random.uniform(20, 45) if quiet else np.clip(random.normal(6, 9), -10, 35)
            if alone:
                snr = random.uniform(-3, 20)
            elif quiet and self.calm:
                snr = random.uniform(20, 65)
            noise *= np.sqrt(power / loud) * 10 ** (-snr / 20)
        if self.calm and quiet and power > 0:
            self.hard_of_example = True
        track = np.zeros(self.length, np.float32)
        if clicking:
            track = self.shape(random, self.lone_clicks(random, speech), self.room(random, 0.5), 1.0, 8)
            # So far the loudest one goes beyond the usual level of the voice.
            usual = power if power > 0 else level(noise)
            # For people's own mice that is -19 to +11 dB (10 and 90 %), but
            # the loudest are those that somebody complains about.
            peak = random.uniform(-24 if self.stops else -14, 27)
            track *= np.sqrt(usual) * 10 ** (peak / 20) / (np.abs(track).max() + 1e-9)
        if self.sudden and kind is None and random.random() < self.sudden:
            other = self.shape(random, self.happenings(random, speech), self.room(random, 0.5), 1.0, 8)
            usual = power if power > 0 else level(noise)
            track += other * np.sqrt(usual) * 10 ** (random.uniform(-28, 10) / 20)
        # With `aside`, the clicks of lips and mice go where the others go.
        noisy = speech + noise + own
        noisy, track = (noisy, track + smacks) if self.aside else (noisy + smacks + track, track)
        # Bring the whole to a level found in calls and recordings.
        reference = power if power > 0 else level(noisy)
        if reference > 0:
            if loudness is None:
                loudness = random.uniform(-48, -14)
            gain = 10 ** (loudness / 20) / np.sqrt(reference)
            gain = min(gain, 1 / (np.abs(speech).max() + 1e-9))
            after = 1.0
            if kind == "cut" and power > 0:  # the voice is too loud for the microphone, or for what comes after it
                gain = 10 ** (random.uniform(2, 14) / 20) / (np.abs(speech).max() + 1e-9)
                after = min(1, 10 ** (loudness / 20) / (gain * np.sqrt(reference))) if random.random() < 0.7 else 1.0
            # Whatever is louder than a recording can hold is cut off.
            whole = np.clip((noisy + track) * gain, -1, 1)
            speech, noisy = np.clip(speech * gain, -1, 1) * after, np.clip(noisy * gain, -1, 1) * after
            track = whole * after - noisy
        if kind == "thin":
            low = random.uniform(80, 300)
            speech, noisy, track = (self.band_limit(x, low, self.rate) for x in (speech, noisy, track))
        choice = random.random()
        if self.rate == 16000 and choice < 0.24:
            low = random.choice([0, 0, 120, 300])
            high = 4000 if choice < 0.16 else random.uniform(3400, 7900)
            speech, noisy, track = (self.band_limit(x, low, high) for x in (speech, noisy, track))
        elif self.rate > 16000 and choice < 0.35:
            high = random.uniform(9000, 0.47 * self.rate)
            speech, noisy, track = (self.band_limit(x, 0, high) for x in (speech, noisy, track))
        self.clicks_of_example = track
        return noisy, speech

    def noise(self, random, only=None):
        kinds = ["place", "sound", "music", "babble", "clicks", "synthetic"]
        chance = np.array([0.20, 0.36, 0.13, 0.11, 0.10, 0.10])
        chance *= [bool(self.kinds.get(kind, True)) for kind in kinds]
        kind = only or random.choice(kinds, p=chance / chance.sum())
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
