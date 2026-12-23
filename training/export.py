"""Write the weights of a checkpoint in the form the engine reads.

    python export.py CHECKPOINT CRATE

CRATE is `crates/quell`. The checkpoint needs `above.pt` next to it. Besides
the weights, this writes what the network makes of the noisy recordings in
`tests/data`, computed here. A test compares the engine with that.
"""

import pathlib
import struct
import sys

import numpy as np
import soundfile
import torch

import above
import model as network

GROUP = 16


def halves(tensor):
    half = tensor.detach().contiguous().numpy().astype("<f2")
    assert np.isfinite(half).all(), "a weight does not fit into 16 bits"
    return half.tobytes()


def pad(tensor, multiple=16):
    """Extend the last dimension with zeros to whole registers."""
    missing = -tensor.shape[-1] % multiple
    return torch.nn.functional.pad(tensor, (0, missing))


def weights(net, small):
    options = net.options
    dim, taps = options["dim"], options["taps"]
    assert dim // options["groups"] == GROUP and dim == above.DIM and options["ahead"] == 1
    shape = (network.BANDS, dim, options["blocks"], options["hidden"], GROUP, options["zones"], taps)
    out = [b"QUELLNN1", struct.pack("<7I", *shape)]
    reach = max(network.WIDTHS) + 2
    first = 1
    for band, width in enumerate(network.WIDTHS):
        count = min(first + width + 1, network.BINS) - (first - 1)
        for part in range(3):
            out.append(halves(net.encode.weight[band, part * reach:part * reach + count]))
        first += width
    out.append(halves(net.encode.bias))
    for i in range(options["blocks"]):
        mix, memory = net.blocks[2 * i], net.blocks[2 * i + 1]
        out += [halves(mix.down), halves(mix.bias), halves(mix.up)]
        out += [halves(memory.weight), halves(memory.bias), halves(memory.forget), halves(memory.reset)]
    # The engine wants all bins of one part of the filter side by side.
    decode = net.decode.weight.view(network.BANDS, dim, max(network.WIDTHS), 2 * taps)
    bias = net.decode.bias.view(network.BANDS, 1, max(network.WIDTHS), 2 * taps)
    for source in (decode, bias):
        for band, width in enumerate(network.WIDTHS):
            out.append(halves(pad(source[band, :, :width].transpose(1, 2).flatten(1))))
    out.append(halves(net.voice))
    out.append(halves(pad(net.voice_bias.view(1))))
    out += [halves(small.weight), halves(small.bias), halves(small.forget), halves(small.reset)]
    out += [halves(pad(small.out)), halves(pad(small.out_bias))]
    return b"".join(out)


def rounded(module):
    """Set the weights to what is left of them in 16 bits."""
    with torch.no_grad():
        for p in module.parameters():
            p.copy_(p.half().float())
    return module


def suppress(net, small, noisy, rate):
    """The output for a recording, without delay, all frames but the last,
    and the voice activity in each."""
    hop = rate // 100
    whole = network.analyse(torch.from_numpy(noisy).unsqueeze(0), hop)
    with torch.no_grad():
        out, voice = net.plain(whole[..., :network.BINS])
        if rate > 16000:
            gains = above.spread(small(*above.read(net, whole)))
            out = torch.cat([out, whole[:, :-1, network.BINS:] * gains], -1)
        return network.synthesise(out, hop)[0].numpy(), torch.sigmoid(voice)[0].numpy()


def main():
    checkpoint, crate = map(pathlib.Path, sys.argv[1:])
    state = torch.load(checkpoint, weights_only=True)
    net = network.Suppressor(**state["options"])
    net.load_state_dict(state["net"])
    small = above.Above(net.dim)
    small.load_state_dict(torch.load(checkpoint.parent / "above.pt", weights_only=True))
    data = weights(net, small)
    (crate / "src/neural/weights.bin").write_bytes(data)
    print(f"{len(data)} bytes of weights, step {state['step']}, options {state['options']}")
    rounded(net), rounded(small)
    for name in ("typing", "wide"):
        noisy, rate = soundfile.read(crate / f"tests/data/{name}_noisy.wav", dtype="float32")
        out, voice = suppress(net, small, noisy, rate)
        assert np.abs(out).max() < 1
        soundfile.write(crate / f"tests/data/{name}_expected.wav", out, rate, subtype="PCM_16")
        voice.astype("<f4").tofile(crate / f"tests/data/{name}_expected.voice")


if __name__ == "__main__":
    main()
