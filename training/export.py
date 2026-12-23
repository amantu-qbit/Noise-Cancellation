"""Write the weights of a checkpoint in the form the engine reads.

    python export.py [--echo] CHECKPOINT CRATE

CRATE is `crates/quell`. The checkpoint needs `above.pt` next to it. The engine
carries two networks: with --echo this is the one for streams with a
loudspeaker next to the microphone, without it the one for all others. Besides
the weights, this writes what the network makes of the recordings in
`tests/data`, computed here. Tests compare the engine with that.
"""

import argparse
import pathlib
import struct

import numpy as np
import soundfile
import torch

import above
import echo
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


def reading(weight, planes):
    """What every band makes of the bins it reads in so many planes, without
    those that lie beyond the last bin."""
    reach = max(network.WIDTHS) + 2
    first = 1
    for band, width in enumerate(network.WIDTHS):
        count = min(first + width + 1, network.BINS) - (first - 1)
        for plane in range(planes):
            yield halves(weight[band, plane * reach:plane * reach + count])
        first += width


def weights(net, small, hints):
    options = net.options
    dim, taps = options["dim"], options["taps"]
    assert dim // options["groups"] == GROUP and dim == above.DIM and options["ahead"] == 1
    shape = (network.BANDS, dim, options["blocks"], options["hidden"], GROUP, options["zones"], taps)
    out = [b"QUELLNN1", struct.pack("<7I", *shape)]
    out += reading(net.encode.weight, 3)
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
    if hints:
        out += reading(net.hear, 2)
    return b"".join(out)


def rounded(module):
    """Set the weights to what is left of them in 16 bits."""
    with torch.no_grad():
        for p in module.parameters():
            p.copy_(p.half().float())
    return module


def suppress(net, small, noisy, rate, hints=None):
    """The output for a recording, without delay, all frames but the last,
    and the voice activity in each."""
    hop = rate // 100
    whole = network.analyse(torch.from_numpy(noisy).unsqueeze(0), hop)
    with torch.no_grad():
        hints = None if hints is None else torch.from_numpy(hints).unsqueeze(0)
        out, voice = net.plain(whole[..., :network.BINS], hints=hints)
        if rate > 16000:
            gains = above.spread(small(*above.read(net, whole)))
            out = torch.cat([out, whole[:, :-1, network.BINS:] * gains], -1)
        return network.synthesise(out, hop)[0].numpy(), torch.sigmoid(voice)[0].numpy()


def conversation(noisy, clean):
    """A loudspeaker that says the sentence backwards, twice, and what a
    microphone hears: the first time the echo alone, the second time somebody
    talks as well. The engine's test makes the same."""
    played = np.tile(clean[::-1], 2)
    heard = np.zeros_like(played)
    for later, strength in ((600, 0.5), (713, -0.25), (1130, 0.125), (1900, 0.0625)):
        heard[later:] += np.float32(strength) * played[:-later]
    heard[len(noisy):] += noisy
    return played, heard


def scenes(files, echo_too):
    """The recordings for the tests: name, rate, sound and hints."""
    def read(name):
        return soundfile.read(files / f"{name}.wav", dtype="float32")

    if not echo_too:
        for name in ("typing", "wide"):
            noisy, rate = read(f"{name}_noisy")
            yield name, rate, noisy, None
        return
    wide = read("wide_noisy")[0][:19200]
    for name, rate, noisy, clean in (("echo", 16000, read("typing_noisy")[0], read("typing_clean")[0]),
                                     ("wide_echo", 48000, wide, wide)):
        played, heard = conversation(noisy, clean)
        yield name, rate, *echo.cancel(heard, played, rate)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("checkpoint", type=pathlib.Path)
    parser.add_argument("crate", type=pathlib.Path)
    parser.add_argument("--echo", action="store_true", help="the network for streams with a loudspeaker")
    options = parser.parse_args()
    state = torch.load(options.checkpoint, weights_only=True)
    net = network.Suppressor(**state["options"])
    net.load_state_dict({"hear": net.hear, **state["net"]})
    small = above.Above(net.dim)
    small.load_state_dict(torch.load(options.checkpoint.parent / "above.pt", weights_only=True))
    data = weights(net, small, options.echo)
    name = "echo.bin" if options.echo else "weights.bin"
    (options.crate / "src/neural" / name).write_bytes(data)
    print(f"{name}: {len(data)} bytes, step {state['step']}, options {state['options']}")
    rounded(net), rounded(small)
    files = options.crate / "tests/data"
    for name, rate, sound, hints in scenes(files, options.echo):
        out, voice = suppress(net, small, sound, rate, hints)
        assert np.abs(out).max() < 1
        soundfile.write(files / f"{name}_expected.wav", out, rate, subtype="PCM_16")
        voice.astype("<f4").tofile(files / f"{name}_expected.voice")


if __name__ == "__main__":
    main()
