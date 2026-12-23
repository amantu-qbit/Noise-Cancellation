"""AECMOS, a network that predicts how listeners would judge an echo canceller.

Computes what AECMOS_local/aecmos.py of github.com/microsoft/AEC-Challenge
computes with the model Run_1663915512_Stage_0.onnx, without librosa. It gives
two scores from 1 (bad) to 5: "echo" (5: none to be heard) and "other" (5:
nothing else is wrong with the voice). What to read of them depends on who
talks: "st", only the far end: echo; "nst", only the person nearby: other;
"dt", both: echo and other.

Things to know before trusting a number:
- Only the first 20 s of what is handed over are judged.
- The network sees each of the three signals relative to its own loudest
  point. Turning the output down as a whole changes nothing at all.
- An output that is digital silence is nothing that the network knows.
"""

import numpy as np
import onnxruntime
import scipy.fft
import scipy.signal

RATE = 16000
SIZE, HOP = 513, 256  # a transform of 513 points, as in the original
LONGEST = 20  # seconds
BANDS, HIDDEN = 160, 64


def mel_filters():
    """Triangles on Slaney's mel scale with unit area, as librosa makes them."""
    step, corner, log_step = 200 / 3, 1000.0, np.log(6.4) / 27
    top = corner / step + np.log(RATE / 2 / corner) / log_step
    mels = np.linspace(0, top, BANDS + 2)
    hertz = np.where(mels < corner / step, mels * step, corner * np.exp(log_step * (mels - corner / step)))
    ramps = hertz[:, None] - np.fft.rfftfreq(SIZE, 1 / RATE)[None]
    width = np.diff(hertz)
    weights = np.maximum(0, np.minimum(-ramps[:-2] / width[:-1, None], ramps[2:] / width[1:, None]))
    return (weights * (2 / (hertz[2:] - hertz[:-2]))[:, None]).astype(np.float32)


class Judge:
    def __init__(self, path):
        options = onnxruntime.SessionOptions()
        options.intra_op_num_threads = options.inter_op_num_threads = 1
        self.session = onnxruntime.InferenceSession(str(path), options, providers=["CPUExecutionProvider"])
        self.window = scipy.signal.get_window("hann", SIZE, fftbins=True)
        self.filters = mel_filters()

    def features(self, x):
        """Decibels below the loudest point of this very signal, -80 to 0, brought to -1 to 1."""
        padded = np.pad(np.asarray(x, np.float32), SIZE // 2)
        frames = np.lib.stride_tricks.sliding_window_view(padded, SIZE)[::HOP]
        power = np.abs(scipy.fft.rfft(frames * self.window, axis=1).astype(np.complex64)) ** 2
        mel = power @ self.filters.T
        decibels = 10 * np.log10(np.maximum(1e-10, mel)) - 10 * np.log10(max(1e-10, mel.max()))
        return (np.maximum(decibels, decibels.max() - 80) + 40) / 40

    def __call__(self, far, mic, out, scenario):
        """`far`, `mic`, `out`: samples at 16 kHz. Returns the echo and the other score."""
        size = min(len(far), len(mic), len(out), LONGEST * RATE)
        # Behind each signal twenty frames that say who talks, then twenty of zeros.
        talks = (scenario != "nst", scenario != "st", True)
        parts = [np.concatenate([self.features(x[:size]), np.full((20, BANDS), float(on)), np.zeros((20, BANDS))])
                 for x, on in zip((far, mic, out), talks)]
        given = {self.session.get_inputs()[0].name: np.stack(parts)[None].astype(np.float32),
                 "h0": np.zeros((4, 1, HIDDEN), np.float32)}
        echo, other = self.session.run([], given)[0][:2]
        return float(echo), float(other)
