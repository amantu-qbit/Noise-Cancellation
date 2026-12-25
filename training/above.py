"""The part above 8 kHz: a small network of its own on top of the trained one.

    python above.py STORE48 CHECKPOINT [--steps N]

Whatever the sample rate, the network reads and filters the spectrum up to
8 kHz. What lies above is lowered in eight bands. This small network says by
how much, from the levels of those bands and from what the large one knows
about its highest bands. Nothing up there has been taken out of an echo, but
the large one knows that there is one. It is trained last, on audio at 48 kHz,
while the large one stays as it is. The result goes to `above.pt` next to the
checkpoint.
"""

import argparse
import collections
import itertools
import json
import math
import multiprocessing
import os
import pathlib
import sys
import time

from train import MEMORY

if __name__ == "__main__" and "GLIBC_TUNABLES" not in os.environ:
    os.execve(sys.executable, [sys.executable, *sys.argv], {**os.environ, **MEMORY})

import numpy as np
import torch
from torch import nn

import model as network
from data import SECONDS, Mixer
from echo import Echo
from evaluate import load
from kernels import distance
from train import hearing

RATE = 48000
HOP = RATE // 100
# How many frequencies, 50 Hz apart, each band covers: 8 to 24 kHz.
WIDTHS = [20, 20, 30, 30, 40, 50, 50, 80]
# It looks at this many of the bands of the large network, the highest ones.
READS = 8
DIM = 32
VALIDATION = 64


class Above(nn.Module):
    def __init__(self, dim):
        super().__init__()
        inputs = READS * dim + 2 * len(WIDTHS)
        self.weight = nn.Parameter(torch.randn(inputs, 3 * DIM) / math.sqrt(inputs))
        keep = torch.linspace(0.0, 4.5, DIM)
        self.bias = nn.Parameter(torch.cat([torch.zeros(DIM), keep, torch.zeros(DIM)]))
        self.forget = nn.Parameter(torch.zeros(DIM))
        self.reset = nn.Parameter(torch.zeros(DIM))
        self.out = nn.Parameter(torch.randn(DIM, len(WIDTHS)) / math.sqrt(DIM))
        self.out_bias = nn.Parameter(torch.ones(len(WIDTHS)))

    def forward(self, levels, known, memory=None):
        """[examples, frames, 8] and [examples, frames, READS * dim] -> gains
        for all frames but the last: like the large network, this one is a
        frame ahead of its output. `memory` is what the audio before has left
        behind, and is brought up to date."""
        memory = torch.zeros(len(levels), DIM) if memory is None else memory
        before = nn.functional.pad(levels[:, :-1], (0, 0, 1, 0))
        told = torch.cat([known, levels, before], -1) @ self.weight + self.bias
        x, last = network.recurrence(told, torch.zeros(*told.shape[:2], DIM), memory.clone(),
                                     self.forget, self.reset)
        memory[:] = last.detach()
        return torch.sigmoid(x @ self.out + self.out_bias)[:, 1:]


def read(net, mixed, hints=None, carry=None):
    """What the small network is told, from spectra at 48 kHz."""
    low, high = mixed[..., :network.BINS], mixed[..., network.BINS:]
    carry = net.nothing(len(mixed)) if carry is None else carry
    _, level = network.loudness(low, carry[:, :2].clone())
    known = net.understand(low, carry, hints)[:, -READS:].permute(0, 2, 1, 3).flatten(2)
    power = (high.real.square() + high.imag.square()) / network.HOP
    levels = torch.stack([band.mean(-1) for band in power.split(WIDTHS, -1)], -1)
    return (levels + network.SILENCE) ** 0.125 / level, known


def spread(gains):
    return gains.repeat_interleave(torch.tensor(WIDTHS), -1)


def loss(mixed, speech, gains, power):
    own = 1 / torch.sqrt(power * network.HOP).view(-1, 1, 1)
    high = slice(network.BINS, None)
    weight = hearing(network.BINS + sum(WIDTHS), 1.0, top=RATE / 2)[high]
    return distance(mixed[:, :-1, high] * spread(gains) * own, speech[:, :-1, high] * own,
                    weight / weight.mean())


def rule(net, mixed, hints):
    """What to do without this network: lower all of it as much as the large
    one lowers 5 to 8 kHz."""
    out, _ = net(mixed[..., :network.BINS], None, hints)
    before, after = (x[..., 100:network.BINS].abs().square().sum(-1, keepdim=True)
                     for x in (mixed[:, :-1], out))
    return (after / (before + 1e-20)).sqrt().clamp(max=1).expand(-1, -1, len(WIDTHS))


MIXER = None


def start(folder, held_out, seconds, lone, strip, stops=0.0):
    global MIXER
    torch.set_num_threads(1)
    MIXER = Mixer(folder, held_out, RATE, seconds, lone, strip, stops=stops, clear=stops > 0)


def examples(seeds, share):
    """Scenes, `share` of them with a loudspeaker: what the network hears, the
    speech, the hints of the canceller and the power of the speech."""
    scenes = []
    for seed in seeds:
        noisy, speech = MIXER.example(seed)
        hints = np.zeros((len(noisy) // HOP, 2, network.BINS), np.float32)
        random = np.random.default_rng([*seed, 3])
        if random.random() < share:
            noisy, speech, hints = Echo(MIXER).add(random, noisy, speech)
        scenes.append((noisy, speech, hints))
    noisy, speech, hints = (torch.from_numpy(np.stack(part)) for part in zip(*scenes))
    power = speech.square().mean(1)
    power = torch.where(power > 0, power, noisy.square().mean(1)) + 1e-12
    return tuple(part.numpy() for part in (network.analyse(noisy, HOP), network.analyse(speech, HOP), hints, power))


def ahead(pool, seeds, share, count=8):
    """Examples in order, of which no more than `count` are made in advance."""
    waiting = collections.deque(pool.apply_async(examples, (s, share)) for s in itertools.islice(seeds, count))
    while waiting:
        part = waiting.popleft().get()
        waiting.extend(pool.apply_async(examples, (s, share)) for s in itertools.islice(seeds, 1))
        yield part


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("store", type=pathlib.Path)
    parser.add_argument("checkpoint", type=pathlib.Path)
    parser.add_argument("--steps", type=int, default=2000)
    parser.add_argument("--batch", type=int, default=8)
    parser.add_argument("--workers", type=int, default=3)
    parser.add_argument("--echo", type=float, default=0.0, help="how many of the scenes have a loudspeaker")
    parser.add_argument("--lone", type=float, default=0.0,
                        help="in how many of the scenes somebody clicks now and then")
    parser.add_argument("--strip", action="store_true",
                        help="count clicks of lips and mice in the clean recordings as noise")
    parser.add_argument("--stops", type=float, default=0.0, help="how many clips get pauses before a p, t or k")
    options = parser.parse_args()
    net = load(options.checkpoint)
    torch.set_num_threads(2)
    torch.manual_seed(1)
    small = Above(net.dim)
    spawn = multiprocessing.get_context("spawn")

    seeds = [[[8, i + k] for k in range(8)] for i in range(0, VALIDATION, 8)]
    held_out = {}
    for lone in (0.0, 1.0):
        with spawn.Pool(options.workers, start, (options.store, True, SECONDS, lone, True)) as pool:
            for name, share in (("validation", 0), ("echo_validation", 1)):
                parts = pool.starmap(examples, [(eight, share) for eight in seeds], chunksize=1)
                held_out[("click_" if lone else "") + name] = [tuple(map(torch.from_numpy, part)) for part in parts]

    def validate(gains):
        with torch.no_grad():
            return {name: round(sum(float(loss(mixed, speech, gains(mixed, hints), power).sum())
                                    for mixed, speech, hints, power in parts) / VALIDATION, 5)
                    for name, parts in held_out.items()}

    print("left as it is", validate(lambda x, _: torch.ones(*x[:, 1:].shape[:2], len(WIDTHS))), flush=True)
    print("by the rule", validate(lambda x, hints: rule(net, x, hints)), flush=True)

    optimiser = torch.optim.AdamW(small.parameters(), lr=3e-3, weight_decay=0.01)
    plan = torch.optim.lr_scheduler.OneCycleLR(optimiser, 3e-3, options.steps, pct_start=0.1)
    # As in train.py, two steps in a row are of the same scenes, and what the
    # networks remember goes on into the next ones, except where a call begins.
    seeds = ([[3, scene, i] for i in range(options.batch)] for scene in range((options.steps + 1) // 2))
    carry, memory = net.nothing(options.batch), torch.zeros(options.batch, DIM)
    began, total = time.time(), 0.0
    with spawn.Pool(options.workers, start, (options.store, False, 2 * SECONDS, options.lone, options.strip,
                                               options.stops)) as pool:
        halves = ((part, half) for part in ahead(pool, seeds, options.echo) for half in (0, 1))
        for step, (part, half) in enumerate(itertools.islice(halves, options.steps), 1):
            mixed, speech, hints, power = map(torch.from_numpy, part)
            mixed, speech, hints = (x.chunk(2, 1)[half] for x in (mixed, speech, hints))
            if half == 0:
                begins = torch.rand(options.batch) < 0.4
                carry[begins], memory[begins] = 0, 0
            with torch.no_grad():
                told = read(net, mixed, hints, carry)
            value = loss(mixed, speech, small(*told, memory), power).mean()
            optimiser.zero_grad()
            value.backward()
            nn.utils.clip_grad_norm_(small.parameters(), 1.0)
            optimiser.step()
            plan.step()
            total += value.item()
            if step % 250 == 0 or step == options.steps:
                line = {"step": step, "loss": round(total / (step % 250 or 250), 5),
                        **validate(lambda x, hints: small(*read(net, x, hints))),
                        "seconds_per_step": round((time.time() - began) / step, 3)}
                print(json.dumps(line), flush=True)
                total = 0.0
                torch.save(small.state_dict(), options.checkpoint.parent / "above.pt")


if __name__ == "__main__":
    main()
