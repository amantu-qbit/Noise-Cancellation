"""What a canceller did to a call of calls.py.

`measure(call, out, judge)` wants the output lined up with the microphone and gives a
dictionary. All in dB unless said otherwise:

Echo, where only the far end talks (frames in which the echo is loud and the
person silent):
  echo_down          how much quieter the last part of the call got, without
                     its first second (what the literature calls ERLE)
  echo_down_1s, _2s, _5s   the same over the first second of echo in the call,
                     the second one, and the third to fifth
  t20                seconds of echo until half a second of it is 20 dB down
  after_1s, after_t20      the same after the first change during the call
  echo_down_again    the same over the first second of echo after the person
                     has talked, to see whether that led the canceller astray
  left               loudness of what is left in the last part against the
                     noise of the room: 0 is perfect, less than 0 means that
                     the noise is swallowed with the echo and pumps
Echo, while both talk:
  both_echo_down     how much quieter those moments and pitches got in which the
                     echo is 25 dB above the voice and the noise. What is left
                     of the voice there is part of the output, so even the
                     perfect answer does not get beyond some 34 dB.
The person, while both talk:
  voice_down         how much the voice was turned down, averaged over third
                     octaves from 200 Hz to 7 kHz
  cut_outs           % of the loud tenths of a second of the voice of which
                     less than a quarter of the amplitude is left
  sdr                the voice against all else, any fixed filter of 32 ms allowed
  pesq               listening quality, wide band (narrow band at 8 kHz)
  own_sdr, own_pesq  the same against what the system makes of the person alone,
                     with a silent far end, so that its noise suppression and
                     its filters do not count (only with --paired)
  own_kept, own_lost, own_added   from the same comparison, after the idea of
                     3GPP TS 26.132: % of the person's talking time in which the
                     level is within 4 dB; in which it is more than 15 dB too
                     low; and % of the time with 4 dB too much, which is echo
The person alone:
  near_level         by how much the voice changed in level
  near_sdr           output against microphone
  near_pesq
Anywhere:
  louder             most that a fifth of a second came out louder than it went in
  late               ms by which the voice trails after lining up (should be 0)
AECMOS (see aecmos.py), 1 to 5; even the perfect answer does not reach 5, so
read them beside those of the system "perfect" of evaluate.py:
  mos_echo_start, mos_echo      echo, only the far end talking, first and last part
  mos_both_echo, mos_both_voice   both talking
  mos_voice                     near end alone
"""

import numpy as np
import pesq
import scipy.fft
import scipy.linalg
import scipy.signal

from calls import loudness

FLOOR = -44.0  # dB below the louder of voice and echo, see `mos`


def power(x, rate, step=100):
    """Mean power of steps of 1/step seconds."""
    size = rate // step
    return np.square(np.asarray(x[:len(x) // size * size], np.float64).reshape(-1, size)).mean(1)


def ratio(a, b):
    return 10 * np.log10((np.sum(a) + 1e-12) / (np.sum(b) + 1e-12))


def spread(mask, frames):
    return np.convolve(mask, np.ones(2 * frames + 1), "same") > 0


def lag(out, near, longest):
    """By how many samples `out` comes after `near`."""
    size = scipy.fft.next_fast_len(len(out) + longest + 1, real=True)
    cross = scipy.fft.irfft(scipy.fft.rfft(out, size) * np.conj(scipy.fft.rfft(near, size)), size)
    cross = np.concatenate([cross[-longest:], cross[:longest + 1]])
    return int(np.abs(cross).argmax()) - longest


def distortion_ratio(near, out, rate):
    """Energy of the part of `out` that a fixed filter of 32 ms makes from
    `near`, over the energy of the rest, as in BSS Eval."""
    taps, lead = rate * 32 // 1000, rate // 500
    out = np.concatenate([np.zeros(lead), out[:-lead]])  # the filter may look back a little
    size = scipy.fft.next_fast_len(len(near) + taps, real=True)
    n, o = scipy.fft.rfft(near, size), scipy.fft.rfft(out, size)
    own = scipy.fft.irfft(np.abs(n) ** 2, size)[:taps]
    both = scipy.fft.irfft(np.conj(n) * o, size)[:taps]
    own[0] = own[0] * (1 + 1e-6) + 1e-12
    part = scipy.signal.fftconvolve(near, scipy.linalg.solve_toeplitz(own, both))[:len(out)]
    return ratio(part**2, (out - part)**2)


def voice_loss(near, out, rate):
    """How far each third of an octave of the voice was turned down: the part
    of the output that moves with it, which echo does not. Phase and a delay of
    a few milliseconds do not matter."""
    size = rate * 32 // 1000
    _, _, n = scipy.signal.stft(near, rate, nperseg=size, noverlap=size * 3 // 4)
    f, _, o = scipy.signal.stft(out, rate, nperseg=size, noverlap=size * 3 // 4)
    cross, own = (o * n.conj()).sum(1), np.square(np.abs(n)).sum(1)
    losses = []
    centre = 200.0
    while centre * 1.12 < min(7000, 0.45 * rate):
        band = (f >= centre / 1.122) & (f < centre * 1.122)
        if band.any() and own[band].sum() > 1e-6 * own.sum():
            losses.append(-20 * np.log10(np.clip(np.abs(cross[band]).sum() / own[band].sum(), 0.03, 10)))
        centre *= 2 ** (1 / 3)
    return float(np.mean(losses))


def cells(x, rate):
    size = rate * 32 // 1000
    f, _, z = scipy.signal.stft(x, rate, nperseg=size, noverlap=size * 3 // 4)
    return np.square(np.abs(z[(f >= 200) & (f <= min(7000, 0.45 * rate))]))


def echo_loss(near, echo, noise, mic, out, rate, above=25.0):
    """See both_echo_down; also gives the share of the echo's cells used."""
    n, e, v, m, o = (cells(x, rate) for x in (near, echo, noise, mic, out))
    strong = e > 1e-3 * e.max(1, keepdims=True)
    clear = strong & (e > 10 ** (above / 10) * n) & (e > 10 ** (above / 10) * v)
    return (ratio(m[clear], o[clear]) if clear.sum() > 500 else np.nan), clear.sum() / max(1, strong.sum())


def quality(near, out, rate):
    try:
        return float(pesq.pesq(rate if rate < 16000 else 16000, at_16k(near, rate), at_16k(out, rate), "nb" if rate < 16000 else "wb"))
    except Exception:  # nothing left to judge
        return 1.0


def at_16k(x, rate):
    if rate <= 16000:
        return np.asarray(x, np.float32)
    return scipy.signal.resample_poly(x, 1, rate // 16000).astype(np.float32)


def settled(mic, out, wanted=20.0, window=50):
    """Hundredths of a second of echo until a window of them is `wanted` dB down."""
    if len(mic) < window:
        return np.nan
    sums = [np.convolve(x, np.ones(window), "valid") for x in (mic, out)]
    good = np.flatnonzero(10 * np.log10((sums[0] + 1e-12) / (sums[1] + 1e-12)) >= wanted)
    return good[0] / 100 if len(good) else np.nan


def mos(judge, call, out, part, scenario):
    """AECMOS for one part of a call, made fair in three ways:
    - The far end is handed over as late as it left the loudspeaker, because
      the network forgives a late echo.
    - A noise 44 dB below the louder of voice and echo is added to the output,
      as loud as that of the quiet room. The network does not know
      how loud anything is, and without a floor it hears an echo of -90 dBFS
      as well as one of -20, and takes digital silence for perfect speech.
    - The far end gets a trace of noise, because the network scores a voice
      lower when the far end is digital silence.
    """
    rate = call.rate
    random = np.random.RandomState(1)
    far = call.timed + random.normal(size=len(call.timed)).astype(np.float32) * 10 ** (-90 / 20)
    floor = max(loudness(call.near, rate), loudness(call.echo, rate)) + FLOOR
    out = out + random.normal(size=len(out)).astype(np.float32) * 10 ** (floor / 20)
    begin, end = (int(t * rate) for t in part)
    signals = [np.asarray(x[begin:end], np.float32) for x in (far, call.mic, out)]
    if rate != 16000:
        signals = [scipy.signal.resample_poly(x, 16000 // np.gcd(rate, 16000), rate // np.gcd(rate, 16000)) for x in signals]
    return judge(*signals, scenario)


def measure(call, out, judge, own=None):
    """`judge` is that of aecmos.py; `own` what the system makes of the person
    alone, if the measures that begin with own_ are wanted."""
    rate, facts = call.rate, call.facts
    out = np.asarray(out[:len(call.mic)], np.float64)
    out = np.pad(out, (0, len(call.mic) - len(out)))
    near, mic = call.near.astype(np.float64), call.mic.astype(np.float64)
    p = {k: power(x, rate) for k, x in (("mic", mic), ("out", out), ("near", near), ("echo", call.echo))}
    time = (np.arange(len(p["mic"])) + 0.5) / 100
    near_level, echo_level = loudness(near, rate), loudness(call.echo, rate)
    result = {}

    def within(a, b):
        return (time >= a) & (time < b)

    # Where there is echo, and where there is none of the person: in the parts
    # in which the person does not talk only what still rings counts.
    echo_on = p["echo"] > 10 ** ((echo_level - 25) / 10) if np.isfinite(echo_level) else np.zeros(len(time), bool)
    near_off = ~spread(p["near"] > 10 ** ((near_level - 35) / 10), 5) if np.isfinite(near_level) else np.ones(len(time), bool)
    quiet = near_off & ((p["near"] < 1e-2 * p["echo"]) | (p["near"] < 1e-9))

    fars = [(a, b) for letter, a, b in facts["parts"] if letter == "F"]
    boths = [(a, b) for letter, a, b in facts["parts"] if letter == "B"]
    # What was still on its way when the far end fell silent is not near end alone.
    ring = 0.0 if not echo_on.any() else 0.5 + facts["delay_ms"] / 1000
    nears = [(a + ring, b) for letter, a, b in facts["parts"] if letter == "N"]
    alone = np.zeros(len(time), bool)
    for a, b in fars:
        alone |= within(a, b)
    alone &= echo_on & quiet

    if fars and echo_on.any():
        again, last = np.split(np.flatnonzero(alone & within(*fars[-1])), [100])
        result["echo_down"] = ratio(p["mic"][last], p["out"][last])
        result["left"] = 10 * np.log10((p["out"][last].mean() + 1e-12) / (np.square(call.noise.astype(np.float64)).mean() + 1e-12))
        result["echo_down_again"] = ratio(p["mic"][again], p["out"][again])
        if facts["parts"][0][0] == "F":
            first = np.flatnonzero(alone & within(*fars[0]))
            for name, a, b in (("1s", 0, 100), ("2s", 100, 200), ("5s", 200, 500)):
                s = first[a:b]
                result[f"echo_down_{name}"] = ratio(p["mic"][s], p["out"][s])
            result["t20"] = settled(p["mic"][first], p["out"][first])
        event = next((e for e in facts["events"] if any(a <= e < b for a, b in fars)), None)
        if event is not None and facts["events"] and len(facts["events"]) <= 2:
            after = np.flatnonzero(alone & within(event, event + 10))
            result["after_1s"] = ratio(p["mic"][after[:100]], p["out"][after[:100]])
            result["after_t20"] = settled(p["mic"][after], p["out"][after])

    for a, b in boths:
        s = slice(int((a + 1) * rate), int(b * rate))
        if echo_on.any():
            result["both_echo_down"] = echo_loss(near[s], call.echo[s], call.noise[s], mic[s], out[s], rate)[0]
        result["voice_down"] = voice_loss(near[s], out[s], rate)
        size = rate // 10
        n, o = (np.square(x[s][:(s.stop - s.start) // size * size].reshape(-1, size)).mean(1) for x in (near, out))
        loud = n > 10 ** ((near_level - 10) / 10)
        result["cut_outs"] = 100 * float((o[loud] < n[loud] / 16).mean())
        result["sdr"] = distortion_ratio(near[s], out[s], rate)
        result["pesq"] = quality(near[s], out[s], rate)

    for a, b in nears:
        s = slice(int((a + 0.5) * rate), int(b * rate))
        result["near_level"] = loudness(out[s], rate) - loudness(mic[s], rate)
        result["near_sdr"] = distortion_ratio(mic[s], out[s], rate)
        result["near_pesq"] = quality(near[s], out[s], rate)

    blocks = {k: power(x, rate, 5) for k, x in (("mic", mic), ("out", out))}
    heard = blocks["out"] > 10 ** (-60 / 10)
    if heard.any():
        result["louder"] = float((10 * np.log10(blocks["out"][heard] / np.maximum(blocks["mic"][heard], 1e-6))).max())
    if nears or boths:
        a, b = (nears or boths)[0]
        s = slice(int(a * rate), int(b * rate))
        result["late"] = lag(out[s], near[s], rate // 20) * 1000 / rate

    if fars and facts["parts"][0][0] == "F":
        result["mos_echo_start"] = mos(judge, call, out, fars[0], "st")[0]
    if fars:
        result["mos_echo"] = mos(judge, call, out, fars[-1], "st")[0]
    if boths:
        result["mos_both_echo"], result["mos_both_voice"] = mos(judge, call, out, boths[-1], "dt")
    if nears:
        result["mos_voice"] = mos(judge, call, out, nears[-1], "nst")[1]
    if own is not None:
        # Against what the same system makes of the person alone.
        own = np.pad(np.asarray(own[:len(mic)], np.float64), (0, max(0, len(mic) - len(own))))
        for a, b in boths:
            s = slice(int((a + 1) * rate), int(b * rate))
            result["own_sdr"] = distortion_ratio(own[s], out[s], rate)
            # A meter with a time constant of 12.5 ms, read every 5 ms; talk is
            # what comes within 15.9 dB of the level of the voice.
            keep = np.exp(-5 / 12.5)
            o, w = (10 * np.log10(scipy.signal.lfilter([1 - keep], [1, -keep], power(x[s], rate, 200)) + 1e-12) for x in (out, own))
            talk = w > loudness(own[s], rate) - 15.9
            result["own_kept"] = 100 * float((np.abs(o - w)[talk] <= 4).mean())
            result["own_lost"] = 100 * float(((o - w)[talk] < -15).mean())
            result["own_added"] = 100 * float(((o - w >= 4) & (o > max(near_level, echo_level) + FLOOR + 10)).mean())
            result["own_pesq"] = quality(own[s], out[s], rate)
    return {k: None if v is None or not np.isfinite(v) else round(float(v), 3) for k, v in result.items()}
