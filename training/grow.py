"""Make a deeper network of a trained one, to go on training from there.

    python grow.py CHECKPOINT NEW [--blocks 8]

The new layers come last. At first they let next to nothing out, so the deeper
network does almost the same as the one it comes from: on speech the two differ
by some 50 dB less than the speech itself. That is little enough to lose
nothing, and enough for the new layers to be learnt.
"""

import argparse
import pathlib

import torch

import model as network


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("checkpoint", type=pathlib.Path)
    parser.add_argument("new", type=pathlib.Path, help="the file to write")
    parser.add_argument("--blocks", type=int, default=8)
    options = parser.parse_args()
    old = torch.load(options.checkpoint, weights_only=True)
    torch.manual_seed(5)
    settings = {**old["options"], "blocks": options.blocks}
    net = network.Suppressor(**settings)
    state = {**net.state_dict(), **old["net"]}
    dim = settings["dim"]
    for i in range(old["options"]["blocks"], options.blocks):
        mix, memory = f"blocks.{2 * i}", f"blocks.{2 * i + 1}"
        # What this pair adds goes through `up` and through the last third of
        # the memory's gates: the one is zero, the other nearly shut.
        state[f"{mix}.up"] = torch.zeros_like(state[f"{mix}.up"])
        for name in ("bias", "weight"):
            state[f"{memory}.{name}"] = state[f"{memory}.{name}"].clone()
        state[f"{memory}.bias"][..., 2 * dim:] = -5.0
        state[f"{memory}.weight"][..., 2 * dim:] *= 0.3
    net.load_state_dict(state)
    options.new.parent.mkdir(parents=True, exist_ok=True)
    torch.save({"net": {name: p.detach().clone() for name, p in net.named_parameters()},
                "step": 0, "options": settings}, options.new)


if __name__ == "__main__":
    main()
