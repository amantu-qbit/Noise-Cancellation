"""PyTorch bindings of kernels.c, which makes training on a CPU fast."""

import ctypes
import hashlib
import os
import pathlib
import subprocess
import tempfile

import torch

_SOURCE = pathlib.Path(__file__).with_name("kernels.c")


def _load():
    """Compile the C file once per version of it and machine, and load it."""
    source = _SOURCE.read_bytes()
    command = [
        os.environ.get("CC", "cc"), "-O3", "-march=native", "-ffast-math", "-fopenmp", "-shared",
        "-fPIC",
    ]
    key = source + " ".join(command).encode() + os.uname().nodename.encode()
    cpu = pathlib.Path("/proc/cpuinfo")
    if cpu.exists():
        flags = [line for line in cpu.read_text().splitlines() if line.startswith("flags")]
        key += flags[0].encode() if flags else b""
    cache = pathlib.Path(os.environ.get("XDG_CACHE_HOME", pathlib.Path.home() / ".cache"))
    library = cache / "quell" / f"kernels-{hashlib.sha256(key).hexdigest()[:16]}.so"
    if not library.exists():
        library.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(dir=library.parent, suffix=".so", delete=False) as out:
            pass
        subprocess.run([*command, str(_SOURCE), "-o", out.name, "-lm"], check=True)
        os.replace(out.name, library)
    return ctypes.CDLL(str(library))


_LIB = _load()
_LIB.network_state.restype = ctypes.c_long


class Sizes(ctypes.Structure):
    """`struct sizes` of kernels.c."""

    _fields_ = [(name, ctypes.c_long) for name in (
        "examples", "frames", "bins", "bands", "reach", "widest", "dim", "blocks", "hidden",
        "groups", "zones", "taps", "age", "ahead")] + [("silence", ctypes.c_float), ("level_rate", ctypes.c_float),
                       ("quiet", ctypes.c_float)]


def _run(function, *arguments):
    getattr(_LIB, function)(*(
        ctypes.c_void_p(a.data_ptr()) if isinstance(a, torch.Tensor)
        else ctypes.c_void_p(None) if a is None
        else ctypes.c_float(a) if isinstance(a, float)
        else ctypes.c_long(a) if isinstance(a, int) else a for a in arguments))


class _Network(torch.autograd.Function):
    @staticmethod
    def forward(ctx, sizes, widths, keep, spectrum, heard, carry, weights):
        n, frames, bins = spectrum.shape
        z = ctypes.byref(Sizes(examples=n, frames=frames, bins=bins, **sizes))
        widths = (ctypes.c_long * len(widths))(*widths)
        spectrum = torch.view_as_real(spectrum).contiguous()
        out = torch.empty(n, frames - sizes["ahead"], bins, 2)
        voice = torch.empty(n, frames - sizes["ahead"])
        states = torch.empty(n * _LIB.network_state(z, ctypes.c_long(keep)))
        heard = None if heard is None else heard.contiguous()
        _run("network_forward", z, widths, weights, spectrum, heard, out, voice, states, carry, int(keep))
        if keep:
            ctx.save_for_backward(weights, spectrum, states)
            ctx.shape = z, widths
            ctx.heard = None if heard is None else heard.shape
        return out, voice

    @staticmethod
    def backward(ctx, of_out, of_voice):
        weights, spectrum, states = ctx.saved_tensors
        gradient = torch.empty_like(weights)
        of_heard = None if ctx.heard is None else torch.empty(ctx.heard)
        _run("network_backward", *ctx.shape, weights, spectrum, states, of_out.contiguous(),
             of_voice.contiguous(), gradient, of_heard)
        return None, None, None, None, of_heard, None, gradient


def network(sizes, widths, spectrum, heard, carry, parameters):
    """The same as `Suppressor.plain` in model.py. `heard` is what the hints
    about the echo add to the input of the first block, or None."""
    assert spectrum.dtype == torch.complex64 and carry.dtype == torch.float32
    weights = torch.cat([p.flatten() for p in parameters])
    keep = torch.is_grad_enabled() and weights.requires_grad
    out, voice = _Network.apply(sizes, widths, keep, spectrum, heard, carry, weights)
    return torch.view_as_complex(out), voice


def usual(now, carry, rate, quiet):
    """The running mean of `now`, [examples, frames]; see model.py."""
    level, own = torch.empty(now.shape), carry.contiguous()
    _run("usual", *now.shape, rate, quiet, now.contiguous(), own, level)
    carry.copy_(own)
    return level


class _Distance(torch.autograd.Function):
    @staticmethod
    def forward(ctx, a, b, weight, size, value, lost):
        n, width = a.shape[0], a.shape[-1]
        rows = a[0].numel() // width
        a, b = a.contiguous(), b.contiguous()
        loss, gradient = torch.empty(n), torch.empty_like(a)
        _run("distance", n, rows, width, size, value, lost, weight, a, b, loss, gradient)
        ctx.save_for_backward(gradient)
        return loss

    @staticmethod
    def backward(ctx, share):
        (gradient,) = ctx.saved_tensors
        return gradient * share.view(-1, *[1] * (gradient.dim() - 1)), *[None] * 5


def distance(estimate, target, weight, size=0.7, value=0.3, lost=0.25):
    """How far two spectra are apart, magnitudes compressed to |z| ** 0.25.

    One number per example. `weight` holds a factor for each frequency.
    `size` weighs the difference of the magnitudes, `lost` adds to that where
    the estimate is too small, `value` weighs the difference of the complex
    numbers.
    """
    if estimate.device.type == "cpu":
        return _Distance.apply(estimate, target, weight.contiguous(), size, value, lost)
    return distance_reference(estimate, target, weight, size, value, lost)


def distance_reference(estimate, target, weight, size=0.7, value=0.3, lost=0.25):
    def compress(z):
        power = z.real.square() + z.imag.square() + 1e-9
        return power**0.125, z * power**-0.375

    (sa, a), (sb, b) = compress(estimate), compress(target)
    gap, short = a - b, (sa - sb).clamp(max=0)
    total = (size * ((sa - sb).square() + lost * short.square())
             + value * (gap.real.square() + gap.imag.square()))
    return (total * weight).flatten(1).mean(1)
