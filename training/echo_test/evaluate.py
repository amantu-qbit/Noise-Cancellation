"""Run an echo canceller over the calls of calls.py and measure what it did.

    python evaluate.py ARCHIVES STORE SYSTEM --save results/name.jsonl [--sets base music]
    python evaluate.py --report results/a.jsonl results/b.jsonl ...

SYSTEM is a command in which {far}, {mic} and {out} stand for WAV files, for
example "quell denoise -q --prime 0 -l {far} {mic} -o {out}"; "none", which
leaves the microphone as it is; or "perfect", which gives the person and the
noise without the echo.

--delay MS     by how much the output trails the microphone; it is taken out
--aligned      hand over the far end as late as its echo comes, less 10 ms, for
               programs that do not look for the delay themselves. Say so
               wherever such numbers are shown.
--rate HZ      8000, 16000 or 48000 (the telephone line always has 8000)
--paired       run the system a second time on every call, with a silent far end
               and no echo, and compare with that, so that its noise
               suppression does not count

A run that was stopped goes on where it stopped. The report gives the mean over
the calls of a set; measures.py explains the columns. Needs the packages pesq,
onnxruntime and those that prepare.py needs.
"""

import argparse
import collections
import json
import multiprocessing
import os
import pathlib
import shlex
import subprocess
import sys
import tempfile

import numpy as np
import soundfile

import aecmos
import calls
import measures

# What to show of each set: the measures that mean something there.
SHOWN = {
    "far end alone": ("echo_down", "left", "echo_down_1s", "echo_down_2s", "echo_down_5s", "t20", "echo_down_again",
                      "mos_echo_start", "mos_echo"),
    "both": ("both_echo_down", "voice_down", "cut_outs", "sdr", "pesq", "mos_both_echo", "mos_both_voice", "own_sdr",
             "own_pesq", "own_kept", "own_lost", "own_added"),
    "person alone, changes": ("near_level", "near_sdr", "near_pesq", "mos_voice", "after_1s", "after_t20", "louder", "late"),
}
STATE = None


def run(system, far, mic, call):
    if system == "none":
        return mic
    if system == "perfect":
        return call.near + call.noise
    with tempfile.TemporaryDirectory() as folder:
        files = {name: f"{folder}/{name}.wav" for name in ("far", "mic", "out")}
        soundfile.write(files["far"], far, call.rate, subtype="PCM_16")
        soundfile.write(files["mic"], mic, call.rate, subtype="PCM_16")
        subprocess.run([word.format(**files) for word in shlex.split(system)], check=True, stderr=subprocess.DEVNULL)
        out, rate = soundfile.read(files["out"], dtype="float32")
    assert rate == call.rate, "the output has another sample rate"
    return out


def start(options):
    global STATE
    STATE = options, {}, aecmos.Judge(pathlib.Path(options.archives) / "aecmos.onnx")


def work(job):
    options, makers, judge = STATE
    name, number = job
    rate = 8000 if calls.SETS[name].law else options.rate
    if rate not in makers:
        makers[rate] = calls.Calls(options.archives, options.store, rate)
    call = makers[rate].call(name, number)

    def heard(far, mic):
        """The output, lined up with the microphone."""
        if options.aligned:
            far = np.concatenate([np.zeros(max(0, round((call.facts["delay_ms"] - 10) * rate / 1000)), np.float32), far])[:len(far)]
        late = round(options.delay * rate / 1000)
        silence = np.zeros(late, np.float32)
        return run(options.system, np.concatenate([far, silence]), np.concatenate([mic, silence]), call)[late:]

    own = heard(0 * call.far, np.round((call.near + call.noise) * 32768).astype(np.float32) / 32768) if options.paired else None
    return {"set": name, "number": number, "rate": rate, "facts": call.facts,
            **measures.measure(call, heard(call.far, call.mic), judge, own)}


def report(paths):
    tables = {}
    for path in paths:
        table = tables[pathlib.Path(path).stem] = collections.defaultdict(list)
        for row in map(json.loads, open(path)):
            table[row["set"], row["rate"]].append(row)
    cases = sorted({case for table in tables.values() for case in table}, key=lambda case: (list(calls.SETS).index(case[0]), case[1]))
    for title, keys in SHOWN.items():
        print(f"\n== {title}\n{'set':21}{'system':17}" + "".join(f"{key:>16}" for key in keys))
        for case in cases:
            for name, table in tables.items():
                words = []
                for key in keys:
                    values = [row[key] for row in table.get(case, []) if row.get(key) is not None]
                    # In how many of the calls it could be measured, if not in all.
                    share = f" ({len(values)})" if values and len(values) < len(table[case]) else ""
                    words.append(f"{f'{np.mean(values):.2f}' + share if values else '':>16}")
                if any(map(str.strip, words)):
                    print(f"{case[0] + ('' if case[1] == 16000 else f'@{case[1] // 1000}k'):21}{name:17}" + "".join(words))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("archives", nargs="?")
    parser.add_argument("store", nargs="?")
    parser.add_argument("system", nargs="?")
    parser.add_argument("--sets", nargs="+", default=list(calls.SETS))
    parser.add_argument("--count", type=int, default=calls.CALLS)
    parser.add_argument("--rate", type=int, default=16000)
    parser.add_argument("--delay", type=float, default=0.0)
    parser.add_argument("--aligned", action="store_true")
    parser.add_argument("--paired", action="store_true")
    parser.add_argument("--jobs", type=int, default=os.cpu_count())
    parser.add_argument("--save", type=pathlib.Path)
    parser.add_argument("--report", nargs="+")
    options = parser.parse_args()
    if options.report:
        return report(options.report)
    if not options.system or not options.save:
        parser.error("what to run, and where to save what it did?")
    options.save.parent.mkdir(parents=True, exist_ok=True)
    done = {(row["set"], row["number"]) for row in map(json.loads, open(options.save))} if options.save.exists() else set()
    jobs = [(name, number) for name in options.sets for number in range(options.count) if (name, number) not in done]
    late = []
    with multiprocessing.get_context("spawn").Pool(options.jobs, start, [options]) as pool, open(options.save, "a") as file:
        for row in pool.imap(work, jobs):
            print(json.dumps(row), file=file, flush=True)
            late.append(row.get("late") or 0)
    print(f"{len(jobs)} calls measured", file=sys.stderr)
    if late and abs(np.median(late)) > 0.5:
        print(f"The output trails by {options.delay + np.median(late):.1f} ms, not by {options.delay:g}: "
              "start again with that --delay, or the figures are wrong.", file=sys.stderr)


if __name__ == "__main__":
    main()
