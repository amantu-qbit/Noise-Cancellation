"""Train the suppressor on a CPU.

    python train.py STORE RUN [--steps N] [--batch N] [--workers N] [--set dim=32 ...]

RUN is a folder for checkpoints and the log. Started again with the same
folder, the run goes on where it stopped. `--minutes` ends this invocation
early, with a checkpoint. Several workers each take their own examples and
average their gradients.
"""

import argparse
import json
import math
import os
import pathlib
import sys
import time

# Reusing memory instead of asking the system for it every time makes
# training on a CPU two to three times as fast. This has to be set before the
# process starts.
MEMORY = {
    "GLIBC_TUNABLES": "glibc.malloc.hugetlb=1:glibc.malloc.mmap_threshold=4294967295:"
                      "glibc.malloc.trim_threshold=8589934592:glibc.malloc.top_pad=268435456",
}
if __name__ == "__main__" and "GLIBC_TUNABLES" not in os.environ:
    os.execve(sys.executable, [sys.executable, *sys.argv], {**os.environ, **MEMORY, "OMP_NUM_THREADS": "1"})

import numpy as np
import torch
from torch import nn

import model as network
from data import SECONDS, Mixer, level
from kernels import distance

VALIDATION = 96


class Stream:
    """Audio without end for one place in the batch. Two examples in a row are
    of one scene, the next two of another one. The network remembers what it
    heard in the examples before, as it does in a long call, except that some
    scenes begin a new call."""

    def __init__(self, mixer, seed, place):
        self.mixer, self.seed, self.place, self.scene = mixer, seed, place, None

    def example(self, step):
        """The noisy signal, the speech, how strong the speech is in the whole
        scene, and whether a new call begins."""
        number, second = divmod(step + self.place, 2)
        begins = self.scene is None
        if begins or not second:
            # People keep about the same distance to the microphone for a while.
            usual = np.random.default_rng([self.seed, number // 5, self.place, 1]).uniform(-45, -17)
            random = np.random.default_rng([self.seed, number, self.place, 2])
            loudness = float(np.clip(usual + 4 * random.normal(), -48, -14))
            begins = begins or random.random() < 0.4
            self.scene = self.mixer.example([self.seed, number, self.place], loudness)
            noisy, speech = self.scene
            self.power = float(np.square(speech).mean() or np.square(noisy).mean())
            self.disturb(random, noisy, speech)
        part = slice(second * SECONDS * self.mixer.rate, (second + 1) * SECONDS * self.mixer.rate)
        return self.scene[0][part], self.scene[1][part], self.power, begins

    def disturb(self, random, noisy, speech):
        """Now and then somebody blows into the microphone or bumps against
        it, or it is off for a while. Either way what the network takes for the
        usual loudness is far off afterwards, and it has to get over that."""
        chance = random.random()
        if chance > 0.1:
            return
        length = int(self.mixer.rate * np.exp(random.uniform(np.log(0.05), np.log(4))))
        first = random.integers(len(noisy) - length)
        part = slice(first, first + length)
        if chance < 0.03:  # these pull harder at the weights than any other scene
            blow = self.mixer.synthetic(random, length)
            blow *= 10 ** (random.uniform(-20, 3) / 20) / np.sqrt(level(blow) + 1e-12)
            noisy[part] = np.clip(noisy[part] + blow, -1, 1)
        else:
            off = 10 ** (-random.uniform(40, 100) / 20)
            noisy[part] *= off
            speech[part] *= off


def hearing(bins, strength, device=None, top=8000):
    """Weights for `bins` frequencies up to `top` Hz with a mean of one. With
    a strength of 1 every band that the ear tells apart counts the same, with
    0 every frequency."""
    hertz = torch.linspace(0, top, bins, device=device)
    weight = (1 + 0.00437 * hertz) ** -strength
    return weight / weight.mean()


def long_spectrum(x, size):
    window = torch.hann_window(size, device=x.device)
    return torch.stft(x, size, size // 4, window=window, center=False, return_complex=True,
                      normalized=False).transpose(1, 2) * math.sqrt(1 / window.square().sum())


def objective(net, noisy, speech, ear=0.0, carry=None, power=None):
    """Loss per example, and the parts of it worth watching. `power` is that
    of the speech, if the examples are parts of something longer: somebody may
    be silent in one of them."""
    # Loudness is not part of the task: compare at a common level.
    if power is None:
        power = speech.square().mean(1)
        power = torch.where(power > 0, power, noisy.square().mean(1))
    power = power.unsqueeze(1) + 1e-12
    spectrum = network.analyse(noisy)
    estimate, voice = net(spectrum, carry)
    frames = estimate.shape[1]
    scale = 1 / power.sqrt()
    target = network.analyse(speech)[:, :frames]
    own = scale.unsqueeze(-1) / math.sqrt(network.HOP)
    loss = distance(estimate * own, target * own, hearing(network.BINS, ear, noisy.device))
    # The same after the way back to samples, at a finer and a coarser view.
    samples = (frames - 1) * network.HOP
    heard = network.synthesise(estimate)[:, :samples] * scale
    wanted = speech[:, :samples] * scale
    for size in (128, 640):
        weight = hearing(size // 2 + 1, ear, noisy.device)
        loss = loss + distance(long_spectrum(heard, size), long_spectrum(wanted, size), weight)
    # Voice activity: the speech itself is within 35 dB of its usual level.
    energy = (target.real.square() + target.imag.square()).mean(-1) / network.HOP
    active = (energy > power * 10**-3.5).float()
    active = nn.functional.max_pool1d(active.unsqueeze(1), 5, 1, 2).squeeze(1)
    speaking = nn.functional.binary_cross_entropy_with_logits(voice, active, reduction="none").mean(1)
    return loss + 0.03 * speaking, loss.detach(), speaking.detach()


def snr(net, noisy, speech):
    """Scale-invariant SNR of the output, for the log."""
    estimate, _ = net(network.analyse(noisy))
    samples = (estimate.shape[1] - 1) * network.HOP
    heard, wanted = network.synthesise(estimate)[:, :samples], speech[:, :samples]
    part = (heard * wanted).sum(1, keepdim=True) / (wanted.square().sum(1, keepdim=True) + 1e-9) * wanted
    return 10 * torch.log10(part.square().sum(1) / ((heard - part).square().sum(1) + 1e-12) + 1e-9)


def rate(step, steps, peak):
    first = min(500, steps // 10)
    if step < first:
        return peak * (step + 1) / first
    return peak * (0.02 + 0.98 * 0.5 * (1 + math.cos(math.pi * (step - first) / (steps - first))))


def even(x):
    """The matrix closest to x that stretches every direction by about as
    much, from five steps of Newton's method. Also takes stacks of them."""
    if x.shape[-2] > x.shape[-1]:
        return even(x.mT).mT
    x = x / (x.norm(dim=(-2, -1), keepdim=True) + 1e-9)
    for _ in range(5):
        square = x @ x.mT
        x = (-4.7750 * square + 2.0315 * square @ square) @ x + 3.4445 * x
    return x


class Muon(torch.optim.Optimizer):
    """Changes a matrix by as much in directions with weak gradients as in
    those with strong ones, which gets further with every example than Adam:
    https://kellerjordan.github.io/posts/muon/. A step is about as large as
    one of Adam at the same rate."""

    def __init__(self, matrices, momentum=0.95, weight_decay=0.01):
        super().__init__(matrices, dict(lr=0.0, momentum=momentum, weight_decay=weight_decay))

    @torch.no_grad()
    def step(self):
        for group in self.param_groups:
            for p in group["params"]:
                past = self.state[p].setdefault("past", torch.zeros_like(p))
                past.lerp_(p.grad, 1 - group["momentum"])
                step = even(p.grad.lerp(past, group["momentum"]))
                p.mul_(1 - group["lr"] * group["weight_decay"])
                p.add_(step, alpha=-group["lr"] * 0.2 * max(p.shape[-2:]) ** 0.5)


def average(tensors, workers):
    if workers > 1:
        flat = torch.cat([tensor.flatten() for tensor in tensors])
        torch.distributed.all_reduce(flat)
        flat /= workers
        for tensor, part in zip(tensors, flat.split([tensor.numel() for tensor in tensors])):
            tensor.copy_(part.view_as(tensor))


def run(rank, options):
    workers = options.workers
    torch.set_num_threads(options.threads)
    if workers > 1:
        torch.distributed.init_process_group(
            "gloo", init_method=f"file://{options.run.resolve()}/meeting-{options.started}",
            rank=rank, world_size=workers)
    settings = dict(pair.split("=") for pair in options.set)
    settings = {key: int(value) for key, value in settings.items()}
    torch.manual_seed(options.seed)
    net = network.Suppressor(**settings)
    parameters = list(net.parameters())
    matrices = [p for name, p in net.named_parameters() if name.endswith(("weight", "down", "up"))]
    others = [p for p in parameters if not any(p is matrix for matrix in matrices)]
    optimisers = [Muon(matrices), torch.optim.AdamW(others, betas=(0.9, 0.98), weight_decay=0.0, foreach=True)]
    smooth = [p.detach().clone() for p in parameters]
    step = 0
    if options.start:
        net.load_state_dict(torch.load(options.start, weights_only=True)["net"])
        smooth = [p.detach().clone() for p in parameters]
    checkpoint = options.run / "checkpoint.pt"
    if checkpoint.exists():
        state = torch.load(checkpoint, weights_only=True)
        net.load_state_dict(state["raw"])
        for optimiser, value in zip(optimisers, state["optimisers"]):
            optimiser.load_state_dict(value)
        step = state["step"]
        smooth = [value.clone() for value in state["net"].values()]
    names = [name for name, _ in net.named_parameters()]
    mixer = Mixer(options.store, seconds=2 * SECONDS)
    streams = [Stream(mixer, options.seed, rank * options.batch + i) for i in range(options.batch)]
    carry = net.nothing(options.batch)

    def save():
        if rank == 0:
            state = {"net": dict(zip(names, smooth)), "raw": dict(net.named_parameters()),
                     "optimisers": [optimiser.state_dict() for optimiser in optimisers],
                     "step": step, "options": net.options}
            torch.save(state, checkpoint.with_suffix(".new"))
            os.replace(checkpoint.with_suffix(".new"), checkpoint)

    share = range(rank, VALIDATION, workers)
    held_out = Mixer(options.store, held_out=True).batch([[7, 7, i] for i in share])

    def validate():
        current = [p.detach().clone() for p in parameters]
        totals = torch.zeros(4)
        with torch.no_grad():
            for p, value in zip(parameters, smooth):
                p.copy_(value)
            for i in range(0, len(share), 8):
                noisy, speech = (torch.from_numpy(part[i:i + 8]) for part in held_out)
                _, loss, speaking = objective(net, noisy, speech, options.ear)
                there = speech.square().sum(1) > 0
                gain = (snr(net, noisy, speech))[there]
                totals += torch.tensor([loss.sum(), speaking.sum(), gain.sum(), there.sum()])
            for p, value in zip(parameters, current):
                p.copy_(value)
        if workers > 1:
            torch.distributed.all_reduce(totals)
        return {"validation": round(float(totals[0]) / VALIDATION, 5),
                "voice": round(float(totals[1]) / VALIDATION, 4),
                "si_snr": round(float(totals[2] / totals[3]), 3)}

    began, seen, total = time.time(), 0, torch.zeros(1)
    while step < options.steps:
        lr = rate(step, options.steps, options.rate)
        for optimiser in optimisers:
            for group in optimiser.param_groups:
                group["lr"] = lr
        noisy, speech, power, begins = zip(*(stream.example(step) for stream in streams))
        noisy, speech = (torch.from_numpy(np.stack(part)) for part in (noisy, speech))
        carry[torch.tensor(begins)] = 0
        net.zero_grad(set_to_none=False)
        # In pieces, which fit the cache of a processor better.
        for noise, voice, memory, level in zip(*(whole.split(options.piece) for whole in (
                noisy, speech, carry, torch.tensor(power)))):
            loss, plain, _ = objective(net, noise, voice, options.ear, memory, level)
            (loss.sum() / options.batch).backward()
            total += plain.sum() / options.batch
        average([p.grad for p in parameters], workers)
        size = nn.utils.clip_grad_norm_(parameters, 1.0)
        if torch.isfinite(size):
            for optimiser in optimisers:
                optimiser.step()
        step += 1
        seen += 1
        keep = min(0.999, step / (step + 20))
        torch._foreach_lerp_(smooth, [p.detach() for p in parameters], 1 - keep)
        late = options.minutes and time.time() - options.started > options.minutes * 60
        if workers > 1 and options.minutes:
            flag = torch.tensor([float(late)])
            torch.distributed.all_reduce(flag)
            late = bool(flag > 0)
        if step % options.every == 0 or step == options.steps or late:
            average([total], workers)
            line = {"step": step, "loss": round(float(total) / seen, 5), **validate(), "rate": round(lr, 6),
                    "seconds_per_step": round((time.time() - began) / seen, 3)}
            if rank == 0:
                print(json.dumps(line), flush=True)
                with open(options.run / "log.jsonl", "a") as file:
                    file.write(json.dumps(line) + "\n")
            save()
            began, seen, total = time.time(), 0, torch.zeros(1)
        if late:
            break
    if workers > 1:
        torch.distributed.destroy_process_group()


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("store", type=pathlib.Path)
    parser.add_argument("run", type=pathlib.Path)
    parser.add_argument("--steps", type=int, default=40000)
    parser.add_argument("--batch", type=int, default=8, help="examples per worker")
    parser.add_argument("--piece", type=int, default=2, help="examples worked on at a time")
    parser.add_argument("--ear", type=float, default=0.0,
                        help="how much more low frequencies count than high ones, 0 to 1")
    parser.add_argument("--workers", type=int, default=1)
    parser.add_argument("--threads", type=int, default=1, help="threads per worker")
    parser.add_argument("--rate", type=float, default=4e-3)
    parser.add_argument("--every", type=int, default=500, help="steps between validations")
    parser.add_argument("--minutes", type=float, default=0)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--start", type=pathlib.Path, help="begin from the weights of this checkpoint")
    parser.add_argument("--set", nargs="*", default=[], help="options of the network, name=value")
    options = parser.parse_args()
    options.run.mkdir(parents=True, exist_ok=True)
    options.started = time.time()
    if options.workers > 1:
        torch.multiprocessing.start_processes(run, (options,), options.workers, start_method="spawn")
    else:
        run(0, options)


if __name__ == "__main__":
    main()
