"""Turn the weights of the engine back into a checkpoint: the reverse of export.py.

    python restore.py FILE RUN

FILE is `crates/quell/src/neural/weights.bin` or `echo.bin`. RUN is a folder,
which receives `checkpoint.pt` for train.py --start, evaluate.py and above.py,
and `above.pt` with the part above 8 kHz.

The file holds every number that has an effect, in 16 bits. What it does not
hold is zero here: weights for frequencies beyond the last one, for filters of
frequencies that a band does not have, and in weights.bin those for the hints
about an echo. None of them ever gets a gradient. Neither the numbers before
they were rounded nor what the optimisers remember can be brought back.
"""

import argparse
import pathlib
import struct

import numpy as np
import torch

import above
import model as network
from export import GROUP

HEADER = 8 + 4 * 7


class Reader:
    def __init__(self, data):
        self.numbers, self.at = np.frombuffer(data, "<f2").astype(np.float32), 0

    def take(self, *shape):
        count = int(np.prod(shape))
        part = self.numbers[self.at:self.at + count]
        assert len(part) == count, "the file is too short"
        self.at += count
        return torch.from_numpy(part.copy()).view(*shape)

    def rows(self, count, width, multiple=16):
        """The reverse of `pad` in export.py: rows that were filled up with
        zeros to whole registers."""
        whole = self.take(count, width + -width % multiple)
        assert not whole[:, width:].any(), "what fills up a register is not zero"
        return whole[:, :width]


def reading(file, weight, planes):
    """The reverse of `reading` in export.py."""
    reach = max(network.WIDTHS) + 2
    first = 1
    for band, width in enumerate(network.WIDTHS):
        count = min(first + width + 1, network.BINS) - (first - 1)
        for plane in range(planes):
            weight[band, plane * reach:plane * reach + count] = file.take(count, weight.shape[-1])
        first += width


def restore(data):
    """The network and the small one above it, and whether the file is the one
    for streams with a loudspeaker."""
    assert data[:8] == b"QUELLNN1", "not a file with weights"
    bands, dim, blocks, hidden, group, zones, taps = struct.unpack("<7I", data[8:HEADER])
    assert bands == network.BANDS and group == GROUP and dim == above.DIM
    net = network.Suppressor(dim=dim, blocks=blocks, hidden=hidden, groups=dim // group, zones=zones,
                             taps=taps, ahead=1)
    small = above.Above(dim)
    file = Reader(data[HEADER:])
    with torch.no_grad():
        for p in net.parameters():
            p.zero_()
        reading(file, net.encode.weight, 3)
        net.encode.bias.copy_(file.take(*net.encode.bias.shape))
        for i in range(blocks):
            mix, memory = net.blocks[2 * i], net.blocks[2 * i + 1]
            for p in (mix.down, mix.bias, mix.up, memory.weight, memory.bias, memory.forget, memory.reset):
                p.copy_(file.take(*p.shape))
        widest = max(network.WIDTHS)
        decode = net.decode.weight.view(bands, dim, widest, 2 * taps)
        bias = net.decode.bias.view(bands, 1, widest, 2 * taps)
        for target in (decode, bias):
            for band, width in enumerate(network.WIDTHS):
                rows = target.shape[1]
                part = file.rows(rows, 2 * taps * width).view(rows, 2 * taps, width)
                target[band, :, :width] = part.transpose(1, 2)
        net.voice.copy_(file.take(*net.voice.shape))
        net.voice_bias.copy_(file.rows(1, 1)[0, 0])
        for p in (small.weight, small.bias, small.forget, small.reset):
            p.copy_(file.take(*p.shape))
        small.out.copy_(file.rows(*small.out.shape))
        small.out_bias.copy_(file.rows(1, len(small.out_bias))[0])
        hints = file.at < len(file.numbers)
        if hints:
            reading(file, net.hear, 2)
    assert file.at == len(file.numbers), "the file is too long"
    return net, small, hints


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("file", type=pathlib.Path)
    parser.add_argument("run", type=pathlib.Path)
    options = parser.parse_args()
    net, small, hints = restore(options.file.read_bytes())
    options.run.mkdir(parents=True, exist_ok=True)
    state = {name: p.detach().clone() for name, p in net.named_parameters()}
    torch.save({"net": state, "raw": state, "step": 0, "options": net.options}, options.run / "checkpoint.pt")
    torch.save(small.state_dict(), options.run / "above.pt")
    count = sum(p.numel() for p in net.parameters())
    print(f"{options.file.name}: {count} numbers of the large network, "
          f"{sum(p.numel() for p in small.parameters())} of the small one, "
          f"{'with' if hints else 'without'} hints about an echo, options {net.options}")


if __name__ == "__main__":
    main()
