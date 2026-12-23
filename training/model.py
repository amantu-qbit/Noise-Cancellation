"""The network: which part of each frequency is speech, from what came before.

It works on the frames of the engine: 20 ms windows, one every 10 ms, 161
frequencies up to 8 kHz. Those are gathered into 32 bands of `dim` numbers.
Each block first lets the bands talk to each other, then gives every band a
memory (a gated recurrence whose matrix eight neighbouring bands share). At the
end every frequency gets a short complex filter over the last few frames.

Where a loudspeaker plays into the microphone, the echo canceller of the engine
has already taken out what it could. The network then gets two hints: how loud
the echo was that has been taken out, and how loud the signal is that it stems
from, for every frequency.

What follows is the definition of the network. For training on a CPU
`Suppressor.forward` hands over to kernels.c, which computes the same.

Layout inside the network: [examples, bands, frames, channels].
"""

import math

import torch
from torch import nn

import kernels

HOP = 160
BINS = HOP + 1
# How many frequencies, 50 Hz apart, each band covers.
WIDTHS = [2] * 10 + [3] * 4 + [4] * 4 + [5] * 3 + [6] * 3 + [8] * 3 + [10] * 3 + [12, 13]
BANDS = len(WIDTHS)
# Power below this counts as silence (full scale is 1).
SILENCE = 1e-9
# The level is a mean over about two seconds, of all frames but those that are
# on average quieter than this, white noise at -62 dB: an idle line or a quiet
# room says nothing about how loud somebody is who talks next.
LEVEL_RATE = 0.005
QUIET = 0.16


def window(size=2 * HOP, device=None):
    x = torch.arange(size, dtype=torch.float64, device=device) + 0.5
    return torch.sin(math.pi / 2 * torch.sin(math.pi * x / size) ** 2).float()


def analyse(x, hop=HOP):
    """[examples, samples] -> complex [examples, frames, bins], as the engine
    does it. The scale is that of 16 kHz whatever the rate."""
    frames = nn.functional.pad(x, (hop, 0)).unfold(-1, 2 * hop, hop)
    return torch.fft.rfft(frames * window(2 * hop, x.device)) * (HOP / hop)


def synthesise(spectrum, hop=HOP):
    """The inverse: the result is as long as the input and not delayed."""
    frames = torch.fft.irfft(spectrum, n=2 * hop) * window(2 * hop, spectrum.device) * (hop / HOP)
    first, second = frames[..., :hop], frames[..., hop:]
    out = second + nn.functional.pad(first[..., 1:, :], (0, 0, 0, 1))
    return out.flatten(-2)


def compress(power):
    """|X| ** 0.25 from |X| ** 2, which at the scale of `analyse`."""
    return (power / HOP + SILENCE).sqrt().sqrt().sqrt()


def loudness(spectrum, carry):
    """|X| ** 0.25 for every frequency, and the running mean of that. The mean
    starts as the plain one of what there was so far. `carry` holds the mean
    and the number of frames that it is of, and is brought up to date."""
    root = compress(spectrum.real.square() + spectrum.imag.square())
    return root, usual(root.mean(-1), carry).unsqueeze(-1)


def usual(now, carry):
    """The running mean of the level `now` of every frame."""
    if now.device.type == "cpu" and not now.requires_grad:
        return kernels.usual(now, carry, LEVEL_RATE, QUIET)
    (mean, frames), means = carry.clone().unbind(-1), []
    for now in now.unbind(1):
        counts = (frames == 0) | (now > QUIET)
        frames = frames + counts
        mean = mean + counts * (now - mean) * (1 / frames).clamp(min=LEVEL_RATE)
        means.append(mean)
    carry[:] = torch.stack([mean, frames], -1).detach()
    return torch.stack(means, 1)


def features(spectrum, carry):
    """Magnitude, real and imaginary part, all with the range of |X| ** 0.25
    and divided by the running mean of that magnitude: loudness drops out."""
    root, level = loudness(spectrum, carry)
    turn = math.sqrt(1 / HOP) / (root**3 * level)
    return torch.cat([root / level, spectrum.real * turn, spectrum.imag * turn], dim=-1)


def hinted(spectrum, hints, carry, carry_played):
    """The two hints, [examples, frames, 2, bins] of power, in the terms of
    `features`: nothing is zero, the echo is measured against the usual level
    of the microphone and the signal it stems from against its own."""
    root = compress(hints)
    level = loudness(spectrum, carry.clone())[1]
    played = usual(root[:, :, 1].mean(-1), carry_played).clamp(min=QUIET)
    root = root - SILENCE**0.125
    return torch.cat([root[:, :, 0] / level, root[:, :, 1] / played.unsqueeze(-1)], -1)


def unit(x):
    """Scale the last dimension to a mean square of one."""
    return x * torch.rsqrt(x.square().mean(-1, keepdim=True) + 1e-5)


def recurrence(u, x, memory, forget, reset):
    """A memory that takes in some of u in every frame and lets some of itself
    out in the place of x: x is [..., frames, channels], u has three times as
    many channels. Returns the memory after the last frame as well."""
    out = []
    for now, told in zip(x.unbind(-2), u.unbind(-2)):
        fresh, keep, show = told.chunk(3, -1)
        keep = torch.sigmoid(keep + forget * memory)
        show = torch.sigmoid(show + reset * memory)
        memory = keep * memory + (1 - keep) * fresh
        out.append(show * memory + (1 - show) * now)
    return torch.stack(out, -2), memory


class Bands(nn.Module):
    """A matrix of its own for every band."""

    def __init__(self, inputs, outputs, gain=1.0):
        super().__init__()
        self.weight = nn.Parameter(torch.randn(BANDS, inputs, outputs) * gain / math.sqrt(inputs))
        self.bias = nn.Parameter(torch.zeros(BANDS, 1, outputs))

    def forward(self, x):  # [bands, any, inputs]
        return torch.baddbmm(self.bias, x, self.weight)


class Mix(nn.Module):
    """Lets the bands talk: bands -> hidden -> bands, one pair of matrices per
    group of channels."""

    def __init__(self, dim, hidden, groups):
        super().__init__()
        self.groups = groups
        self.down = nn.Parameter(torch.randn(groups, hidden, BANDS) / math.sqrt(BANDS))
        self.up = nn.Parameter(torch.randn(groups, BANDS, hidden) * 0.3 / math.sqrt(hidden))
        self.bias = nn.Parameter(torch.zeros(groups, hidden, 1, dim // groups))

    def forward(self, x):
        n, b, t, d = x.shape
        g = self.groups
        y = unit(x)
        if g > 1:
            y = y.view(n, b, t, g, d // g).permute(0, 3, 1, 2, 4)
        y = y.reshape(n * g, b, t * d // g)
        y = torch.matmul(self.down.repeat(n, 1, 1), y)
        y = y.view(n, g, -1, t, d // g) + self.bias
        y = nn.functional.hardswish(y)
        y = torch.matmul(self.up.repeat(n, 1, 1), y.reshape(n * g, -1, t * d // g))
        y = y.view(n, g, b, t, d // g)
        if g > 1:
            y = y.permute(0, 2, 3, 1, 4)
        return x + y.reshape(n, b, t, d)


class Memory(nn.Module):
    """A gated recurrence along time for every band. The bands of a zone,
    which are neighbours, share a matrix."""

    def __init__(self, dim, zones):
        super().__init__()
        self.zones = zones
        self.weight = nn.Parameter(torch.randn(zones, dim, 3 * dim) / math.sqrt(dim))
        # Start with memories between a few frames and about a second long.
        keep = torch.linspace(0.0, 4.5, dim)[torch.randperm(dim)]
        self.bias = nn.Parameter(torch.cat([torch.zeros(dim), keep, torch.zeros(dim)]))
        self.forget = nn.Parameter(torch.zeros(dim))
        self.reset = nn.Parameter(torch.zeros(dim))

    def forward(self, x, memory):
        n, b, t, d = x.shape
        told = unit(x).reshape(n, self.zones, -1, d) @ self.weight
        return recurrence(told.view(n, b, t, 3 * d) + self.bias, x, memory, self.forget, self.reset)


class Suppressor(nn.Module):
    def __init__(self, dim=32, blocks=4, hidden=32, groups=2, zones=4, taps=3, ahead=1):
        super().__init__()
        self.options = dict(dim=dim, blocks=blocks, hidden=hidden, groups=groups, zones=zones, taps=taps,
                            ahead=ahead)
        self.dim, self.taps, self.ahead = dim, taps, ahead
        # The filter covers the frame it is for and its neighbours, as far as
        # they are known. Tap 0 is this many frames old.
        self.age = max(0, ahead - taps // 2)
        reach = max(WIDTHS) + 2
        # Band b sees its own frequencies and one more on each side.
        gather = torch.full((BANDS, 3 * reach), 3 * BINS)
        gather_hints = torch.full((BANDS, 2 * reach), 2 * BINS)
        scatter = torch.zeros(BINS, dtype=torch.long)
        first = 1
        for b, width in enumerate(WIDTHS):
            low, high = max(first - 1, 0), min(first + width + 1, BINS)
            for part in range(3):
                gather[b, part * reach:part * reach + high - low] = torch.arange(low, high) + part * BINS
            gather_hints[b] = torch.where(gather[b, :2 * reach] < 2 * BINS, gather[b, :2 * reach], 2 * BINS)
            for i in range(width):
                scatter[first + i] = b * max(WIDTHS) + i
            first += width
        assert first == BINS
        self.register_buffer("gather", gather, persistent=False)
        self.register_buffer("gather_hints", gather_hints, persistent=False)
        self.register_buffer("scatter", scatter[1:], persistent=False)
        self.encode = Bands(3 * reach, dim)
        self.blocks = nn.ModuleList()
        for _ in range(blocks):
            self.blocks.append(Mix(dim, hidden, groups))
            self.blocks.append(Memory(dim, zones))
        self.decode = Bands(dim, max(WIDTHS) * 2 * taps, 0.1)
        with torch.no_grad():  # begin by letting the sound through
            self.decode.bias.view(BANDS, max(WIDTHS), taps, 2)[:, :, ahead - self.age, 0] = 0.7
        self.voice = nn.Parameter(torch.zeros(BANDS, dim))
        self.voice_bias = nn.Parameter(torch.zeros(()))
        # What the hints add to the encoded bands. At first: nothing.
        self.hear = nn.Parameter(torch.zeros(BANDS, 2 * reach, dim))
        self.sizes = dict(
            bands=BANDS, reach=reach, widest=max(WIDTHS), dim=dim, blocks=blocks, hidden=hidden,
            groups=groups, zones=zones, taps=taps, age=self.age, ahead=ahead, silence=SILENCE, level_rate=LEVEL_RATE,
            quiet=QUIET)

    def nothing(self, examples):
        """What the audio before has left behind when there was none: the usual
        level, the number of frames it is of, the memory of every block, and the
        level of what the loudspeaker plays and its number of frames."""
        return torch.zeros(examples, 4 + self.options["blocks"] * BANDS * self.dim, device=self.voice.device)

    def heard(self, spectrum, hints, carry):
        """What the hints about the echo add to the encoded bands:
        [examples, frames, bands, dim]."""
        n, t = hints.shape[:2]
        f = nn.functional.pad(hinted(spectrum, hints, carry[:, :2], carry[:, -2:]), (0, 1))
        f = f.index_select(-1, self.gather_hints.flatten()).view(n * t, BANDS, -1).transpose(0, 1)
        return torch.bmm(f, self.hear).transpose(0, 1).reshape(n, t, BANDS, self.dim)

    def understand(self, spectrum, carry=None, hints=None):
        """What the network knows about every band after the last block:
        [examples, bands, frames, dim]."""
        n, t, _ = spectrum.shape
        carry = self.nothing(n) if carry is None else carry
        heard = 0 if hints is None else self.heard(spectrum, hints, carry).transpose(1, 2)
        f = nn.functional.pad(features(spectrum, carry[:, :2]), (0, 1))
        f = f.index_select(-1, self.gather.flatten()).view(n * t, BANDS, -1).transpose(0, 1)
        x = self.encode(f.contiguous()).view(BANDS, n, t, self.dim).transpose(0, 1).contiguous() + heard
        memories = carry[:, 2:-2].view(n, -1, BANDS, self.dim).unbind(1)
        for mix, remember, memory in zip(self.blocks[::2], self.blocks[1::2], memories):
            x, last = remember(mix(x), memory.clone())
            memory[:] = last.detach()
        return unit(x)

    def coefficients(self, spectrum, carry=None, hints=None):
        """Filter taps [examples, frames, bins 1.., taps] (complex) and the
        voice activity [examples, frames] as a logit."""
        n, t, _ = spectrum.shape
        x = self.understand(spectrum, carry, hints)
        voice = torch.einsum("nbtd,bd->nt", x, self.voice) / BANDS + self.voice_bias
        y = self.decode(x.transpose(0, 1).reshape(BANDS, n * t, self.dim))
        y = y.view(BANDS, n * t, -1, 2 * self.taps).transpose(1, 2).flatten(0, 1)
        y = y.index_select(0, self.scatter).permute(1, 0, 2).reshape(n, t, BINS - 1, self.taps, 2)
        return torch.view_as_complex(y.contiguous()), voice

    def forward(self, spectrum, carry=None, hints=None):
        """Returns the speech and the voice activity (a logit), `ahead` frames
        shorter than the input: frame i needs frame i + ahead of the input.
        `carry` is what the audio before has left behind, see `nothing`, and
        is brought up to date. `hints` are the powers of the echo that has been
        taken out and of what it stems from: [examples, frames, 2, bins]."""
        whole = all(size % 16 == 0 for size in (BANDS, self.sizes["hidden"], self.dim // self.sizes["groups"]))
        if whole and spectrum.device.type == "cpu":
            carry = self.nothing(len(spectrum)) if carry is None else carry
            heard = None if hints is None else self.heard(spectrum, hints, carry)
            others = [p for p in self.parameters() if p is not self.hear]
            own = carry[:, :-2].contiguous()
            result = kernels.network(self.sizes, WIDTHS, spectrum, heard, own, others)
            carry[:, :-2] = own
            return result
        return self.plain(spectrum, carry, hints)

    def plain(self, spectrum, carry=None, hints=None):
        taps, voice = self.coefficients(spectrum, carry, hints)
        out = 0
        for tap in range(self.taps):
            age = tap + self.age
            late = nn.functional.pad(spectrum[:, :spectrum.shape[1] - age, 1:], (0, 0, age, 0))
            out = out + late * taps[..., tap]
        return nn.functional.pad(out, (1, 0))[:, self.ahead:], voice[:, self.ahead:]

    def cost(self):
        """Multiplications per frame that the engine will need with an echo."""
        d = self.dim
        inputs = sum(5 * (min(width + 2, BINS)) for width in WIDTHS)
        total = inputs * d + sum(WIDTHS) * 2 * self.taps * d + BANDS * d
        for block in self.blocks:
            if isinstance(block, Mix):
                total += 2 * block.down.shape[1] * BANDS * d
            else:
                total += BANDS * (3 * d * d + 7 * d)
        return total
