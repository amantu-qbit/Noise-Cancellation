"""Compares kernels.c and its gradients with plain PyTorch: python kernels_test.py"""

from unittest import mock

import torch

import kernels
import model


def compare(name, fast, slow, inputs):
    """`fast` and `slow` return tuples of tensors that depend on `inputs`."""
    found = []
    for function in (fast, slow):
        outputs = [torch.view_as_real(x) if x.is_complex() else x for x in function()]
        torch.manual_seed(5)
        total = sum((x * torch.randn(x.shape)).sum() for x in outputs)
        found.append([x.detach() for x in outputs] + list(torch.autograd.grad(total, inputs)))
    errors = [float((a - b).abs().max() / b.abs().max()) for a, b in zip(*found)]
    values = len(errors) - len(inputs)
    print(f"{name}: values within {max(errors[:values]):.1e}, gradients within {max(errors[values:]):.1e}")
    assert max(errors) < 1e-4, name


def after(function, spectrum, carry, hints):
    """The results, and what is left behind, after audio that left `carry`."""
    carry = carry.clone()
    return *function(spectrum, carry, hints), carry


def distance_to_kinks(net, spectrum, carry, hints):
    """How close anything comes to -3 or 3, where the slope of hardswish jumps."""
    bend = torch.nn.functional.hardswish
    with mock.patch.object(torch.nn.functional, "hardswish", side_effect=bend) as calls:
        with torch.no_grad():
            net.plain(spectrum, carry.clone(), hints)
    return min(float((call.args[0].abs() - 3).abs().min()) for call in calls.call_args_list)


def main():
    torch.manual_seed(1)
    sound = torch.randn(3, 60 * model.HOP) * torch.logspace(-5, -1, 60 * model.HOP)
    spectrum = model.analyse(sound)
    echo = 10 ** (torch.rand(3, 60, 2, model.BINS) * 8 - 9)
    for options in ({}, dict(dim=64, blocks=1, groups=1, taps=2, ahead=2),
                    dict(blocks=2, hidden=16, zones=1, taps=5, ahead=0)):
        hints = echo if options.get("blocks") != 1 else None
        near = 0.0
        while near < 1e-5:  # there, rounding decides which slope each of the two takes
            net = model.Suppressor(**options)
            with torch.no_grad():
                for weight in net.parameters():
                    weight += 0.02 * torch.randn_like(weight)
            carry = 0.5 * torch.randn_like(net.nothing(3))
            carry[:, :2] = carry[:, -2:] = torch.tensor([[0.0, 0.0], [0.3, 50.0], [0.2, 9000.0]])
            near = distance_to_kinks(net, spectrum, carry, hints)
        weights = [p for p in net.parameters() if p is not net.hear or hints is not None]
        compare(f"network {options}, {'an' if hints is not None else 'no'} echo",
                lambda: after(net, spectrum, carry, hints),
                lambda: after(net.plain, spectrum, carry, hints), weights)
        with torch.no_grad():
            out, wanted = net(spectrum, None, hints)[0], net.plain(spectrum, None, hints)[0]
            assert (out - wanted).abs().max() < 1e-4 * wanted.abs().max(), "without gradients"
    a, b = (torch.randn(4, 9, 33, dtype=torch.complex64) for _ in range(2))
    b *= 10 ** (torch.rand(4, 9, 33) * 4 - 3)
    weight = torch.rand(33) + 0.5
    a.requires_grad_()
    compare("distance", lambda: (kernels.distance(a, b, weight),),
            lambda: (kernels.distance_reference(a, b, weight),), [a])
    print("the kernels agree with PyTorch")


if __name__ == "__main__":
    main()
