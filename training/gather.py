"""Make the sample stores of data.py from what Hugging Face has.

    python -I gather.py ARCHIVES STORE [name ...] [--rate 48000] [--every N] [--keep]

The same recordings as in prepare.py where there is a copy, others under CC0 or
CC BY where there is none: no share-alike, no non-commercial. A shard is
fetched, read, and deleted again, unless --keep is given. The format is that of
prepare.py, with one addition for speech: `bursts` in NAME.npz lists the short
bursts that stand alone in a clip, before the first word or long after the last
one, as (clip, first sample, last sample). They come from lips, tongues and
mice, and data.py counts them as noise.
"""

import argparse
import collections
import csv
import functools
import io
import itertools
import json
import multiprocessing
import os
import pathlib
import re
import sys
import time
import urllib.error
import urllib.request

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import numpy as np
import pyarrow.parquet as parquet
import scipy.signal
import soundfile

from prepare import FREE, HELD_OUT_SPEAKERS, MUSIC, VOICES, _simulated, convert, trimmed

HUB = "https://huggingface.co/datasets/{}/resolve/main/{}"

# Speakers of the benchmark. Nothing may ever learn from them.
BENCHMARK = {"p232", "p257"}

# FLEURS: read sentences, many speakers. Among them languages with clicks as
# consonants (Xhosa, Zulu) and with ejectives (Amharic, Georgian, Hausa), which
# a network that has learned to take out clicks must leave alone.
LANGUAGES = {
    "fleurs": "es_419 xh_za cmn_hans_cn pt_br fr_fr ar_eg hi_in ru_ru ja_jp tr_tr am_et it_it nl_nl en_us".split(),
    "fleurs2": """zu_za ka_ge de_de da_dk sv_se fi_fi pl_pl cs_cz ro_ro hu_hu el_gr uk_ua he_il fa_ir bn_in ta_in
        yue_hant_hk ko_kr vi_vn th_th id_id sw_ke ha_ng""".split(),
}

# Places of DEMAND but for the five that the test set was made with (download.py).
PLACES = {"DKITCHEN", "DWASHING", "NFIELD", "NPARK", "NRIVER", "OHALLWAY", "OMEETING", "PCAFETER", "PRESTO",
          "PSTATION", "STRAFFIC", "TCAR", "TMETRO"}

# Classes of FSD50K in which somebody talks, sings, laughs or breathes.
HUMAN = VOICES | {"Human_voice", "Speech", "Singing", "Shout", "Chatter", "Conversation", "Crying_and_sobbing", "Giggle",
                  "Chuckle_and_chortle", "Speech_synthesizer", "Breathing", "Human_group_actions", "Respiratory_sounds"}
# How many clips of a class: many of what is heard in offices and homes.
OFFICE = {"Computer_keyboard", "Typing", "Writing", "Drawer_open_or_close", "Knock", "Keys_jangling", "Telephone", "Printer",
          "Squeak", "Tap", "Slam", "Mechanical_fan", "Walk_and_footsteps", "Dishes_and_pots_and_pans", "Door",
          "Cutlery_and_silverware", "Microwave_oven", "Bark", "Cupboard_open_or_close", "Traffic_noise_and_roadway_noise",
          "Car_passing_by", "Camera", "Tick", "Tick-tock", "Chink_and_clink", "Crumpling_and_crinkling", "Zipper_(clothing)",
          "Scissors", "Typewriter", "Water_tap_and_faucet", "Coin_(dropping)", "Thump_and_thud", "Ringtone", "Sliding_door"}


# Fetching ---------------------------------------------------------------------


def request(url):
    for attempt in range(12):
        try:
            return urllib.request.urlopen(url, timeout=90)
        except urllib.error.HTTPError as error:
            if error.code not in (429, 500, 502, 503, 504):
                raise
            time.sleep(10 * (attempt + 1))
        except OSError:
            time.sleep(3 * (attempt + 1))
    raise OSError(f"gave up on {url}")


def fetch(archives, name, path):
    """A file of a data set, on disk."""
    target = archives / name.replace("/", "_") / path.replace("/", "_")
    if not target.exists():
        target.parent.mkdir(parents=True, exist_ok=True)
        part = target.with_name(target.name + ".part")
        for attempt in range(5):
            try:
                with request(HUB.format(name, path)) as reply, open(part, "wb") as file:
                    size = int(reply.headers["Content-Length"])
                    while data := reply.read(1 << 22):
                        file.write(data)
                if part.stat().st_size == size:
                    break
            except OSError as error:
                print(f"{path}: {error}, trying again", flush=True)
        else:
            raise OSError(f"gave up on {path}")
        os.replace(part, target)
    return target


KEEP = False


def rows(archives, name, path, columns, choose=lambda row: True):
    """The rows of a parquet file. `columns` without the sound are read first,
    so that only what `choose` wants gets decoded."""
    file = fetch(archives, name, path)
    table = parquet.ParquetFile(file)
    light = [c for c in columns if not c.startswith(("audio", "clean"))]
    first = 0
    for group in range(table.metadata.num_row_groups):
        count = table.metadata.row_group(group).num_rows
        chosen = [choose(row) for row in table.read_row_group(group, columns=light).to_pylist()]
        if any(chosen):
            for row, wanted in zip(table.read_row_group(group, columns=columns).to_pylist(), chosen):
                if wanted:
                    yield row
        first += count
    if not KEEP:
        file.unlink()


def sound(row, column="audio"):
    data = row[column]
    return data["bytes"] if isinstance(data, dict) else data


# Speech -----------------------------------------------------------------------


def voicebank28(archives):
    for part in range(5):
        for row in rows(archives, "JacobLinCool/VoiceBank-DEMAND-16k", f"data/train-0000{part}-of-00005.parquet",
                        ["id", "clean"]):
            speaker = row["id"].split("_")[0]
            assert speaker not in BENCHMARK
            yield row["id"], speaker, speaker in HELD_OUT_SPEAKERS, sound(row, "clean")


VOICEBANK28 = {"p226", "p227", "p228", "p230", "p231", "p233", "p236", "p239", "p243", "p244", "p250", "p254", "p256",
               "p258", "p259", "p267", "p268", "p269", "p270", "p273", "p274", "p276", "p277", "p278", "p279", "p282",
               "p286", "p287"}


def files(name, prefix):
    with request(f"https://huggingface.co/api/datasets/{name}/tree/main?recursive=true&limit=1000") as reply:
        return sorted(f["path"] for f in json.load(reply) if f["path"].startswith(prefix))


def vctk(archives):
    """The speakers of VCTK that voicebank28 does not have, instead of its
    larger sister voicebank56, which is made from the same recordings."""
    def choose(row):
        speaker = row["name"].split("/")[0]
        return speaker not in VOICEBANK28 | BENCHMARK

    for path in files("philgzl/vctk", "data/train-mic1") + files("philgzl/vctk", "data/val-mic1") + \
            files("philgzl/vctk", "data/test-mic1"):
        for row in rows(archives, "philgzl/vctk", path, ["name", "audio"], choose):
            speaker = row["name"].split("/")[0]
            yield row["name"], speaker, speaker in HELD_OUT_SPEAKERS, sound(row)


def fleurs(archives, part="fleurs"):
    for language in LANGUAGES[part]:
        for row in rows(archives, "google/fleurs", f"parquet-data/{language}/validation-00000-of-00001.parquet",
                        ["id", "path", "gender", "audio"]):
            yield f"{language}/{row['id']}/{pathlib.PurePath(row['path']).name}", f"{language}-{row['gender']}", False, sound(row)


def german(archives):
    for row in rows(archives, "Thorsten-Voice/TV-44kHz-Full", "TV-2022.10-Neutral/train-00000-of-00008.parquet",
                    ["id", "audio"]):
        yield row["id"], "thorsten", False, sound(row)


def german_emotional(archives):
    for part in range(2):
        for row in rows(archives, "Thorsten-Voice/TV-44kHz-Full", f"TV-2021.06-Emotional/train-0000{part}-of-00002.parquet",
                        ["id", "style", "audio"]):
            yield row["id"], f"thorsten-{row['style'].split()[0]}", False, sound(row)


# Noise ------------------------------------------------------------------------


def demand(archives):
    def choose(row):
        place, name = row["name"].split("/")
        return place.split("_")[0] in PLACES and name.startswith(("ch01", "ch09"))

    for path in files("philgzl/demand", "data/48k"):
        for row in rows(archives, "philgzl/demand", path, ["name", "audio"], choose):
            yield row["name"], f"place/{row['name'].split('_')[0]}", False, sound(row)


KAGGLE = "artist/FSDKaggle2018"


def reserved(archives):
    """Freesound numbers that training must not hear: the test clips of
    FSDKaggle2018, on which evaluate.py builds, and all of ESC-50, with whose
    mouse clicks the result is tested."""
    file = archives / "reserved.json"
    if not file.exists():
        taken = set()
        for part in range(2):
            path = fetch(archives, KAGGLE, f"data/test-0000{part}-of-00002.parquet")
            taken |= set(parquet.read_table(path, columns=["freesound_id"])["freesound_id"].to_pylist())
        for part in ESC50:
            names = parquet.read_table(fetch(archives, "ashraq/esc50", part), columns=["filename"])["filename"].to_pylist()
            taken |= {name.split("-")[1] for name in names}
        file.write_text(json.dumps(sorted(taken)))
    return set(json.loads(file.read_text()))


ESC50 = ["data/train-00000-of-00002-2f1ab7b824ec751f.parquet", "data/train-00001-of-00002-27425e5c1846b494.parquet"]
FSD50K = "Fhrozen/FSD50k"
LICENCES = {"http://creativecommons.org/publicdomain/zero/1.0/", "http://creativecommons.org/licenses/by/3.0/",
            "http://creativecommons.org/licenses/by/4.0/"}


def freesound_test(archives):
    names = None
    for part in range(2):
        path = fetch(archives, KAGGLE, f"data/test-0000{part}-of-00002.parquet")
        if names is None:
            about = json.loads(parquet.read_schema(path).metadata[b"huggingface"])
            names = about["info"]["features"]["label"]["names"]
        for row in rows(archives, KAGGLE, f"data/test-0000{part}-of-00002.parquet",
                        ["id", "label", "source_license", "audio"]):
            label = names[row["label"]]
            if row["source_license"] in FREE and label not in VOICES:
                yield row["id"], f"{'music' if label in MUSIC else 'sound'}/{label}", True, sound(row)


def fsd50k_table(archives):
    """Clips of FSD50K (the part for development) under CC0 or CC BY without a
    voice in them: name -> labels, title and tags."""
    taken = reserved(archives)
    about = json.loads(fetch(archives, FSD50K, "metadata/dev_clips_info_FSD50K.json").read_text())
    with open(fetch(archives, FSD50K, "labels/dev.csv")) as file:
        for row in csv.DictReader(file):
            name, labels = row["fname"], row["labels"].split(",")
            if about[name]["license"] in LICENCES and name not in taken and not HUMAN & set(labels):
                yield name, labels, f"{about[name]['title']} {' '.join(about[name]['tags'])}"


def freesound50(archives):
    """Everyday sounds and single instruments."""
    count, wanted = collections.Counter(), {}
    table = sorted(fsd50k_table(archives), key=lambda clip: hash_of(clip[0]))
    for name, labels, _ in table:
        kind = "music" if "Music" in labels or "Musical_instrument" in labels else "sound"
        most = 12 if kind == "music" else 90 if labels[0] in OFFICE else 22
        if count[labels[0]] < most:
            count[labels[0]] += 1
            wanted[name] = f"{kind}/{labels[0]}"
    print(f"freesound50: {len(wanted)} clips wanted, {len(count)} classes", flush=True)

    def number(row):  # dev_audio/10000_0.ogg
        return pathlib.PurePath(row["name"]).stem.split("_")[0]

    for path in files("philgzl/fsd50k", "data/dev"):
        for row in rows(archives, "philgzl/fsd50k", path, ["name", "audio"], lambda row: number(row) in wanted):
            yield number(row), wanted[number(row)], False, sound(row)


def hash_of(name):
    return (int(name) * 2654435761) % 2**32


CLICK = re.compile(r"\b(mouse|click(s|ing|ed)?|clicky|button(s)?|switch(es)?|latch|toggle|pen|lighter|stapler|snap|tick|tap"
                   r"|trigger|shutter|clasp|lever|knob|plug|usb|keypad|remote|relay|solenoid|clack|clunk|typewriter"
                   r"|keyboard|key(s)?press|spacebar|space bar)\b", re.I)
NOT_CLICK = re.compile(r"\b(guitar|piano|synth|drum|snare|kick|hihat|hi-hat|cymbal|loop|beat|bpm|percussion|gun|rifle|pistol"
                       r"|weapon|reload|shotgun|glitch|bass|vocal|voice|mouth|tongue|beatbox|music|chord|organ|trumpet"
                       r"|violin|flute|sax|harp|cello|dtmf|beep|beeps|buzzer|tone|tones|water|fire|squeak)\b", re.I)


def clicks(archives):
    """Recordings with single clicks: switches, buttons, keys, shutters, mice.
    As they are, not as a copy after a codec, which would smear them."""
    wanted = {name: labels[0] for name, labels, text in fsd50k_table(archives)
              if CLICK.search(text) and not NOT_CLICK.search(text)
              and not {"Music", "Musical_instrument", "Animal", "Vehicle", "Fire", "Water", "Liquid", "Alarm"} & set(labels)}
    print(f"clicks: {len(wanted)} recordings wanted", flush=True)
    from concurrent.futures import ThreadPoolExecutor

    def one(name):
        with request(HUB.format(FSD50K, f"clips/dev/{name}.wav")) as reply:
            return name, reply.read()

    with ThreadPoolExecutor(6) as pool:
        for name, data in pool.map(one, sorted(wanted)):
            yield name, f"click/{name}", False, data


def musan(archives):
    """Music without singing, whose licence allows any use with attribution."""
    seen = 0
    for path in ("data/other-00000.parquet", "data/other-00003.parquet", "data/other-00007.parquet"):
        for row in rows(archives, "livekit/musan-music", path, ["name", "vocals", "license", "audio"],
                        lambda row: not row["vocals"] and row["license"] in ("CC BY", "public domain")):
            seen += 1
            yield row["name"], f"music/{row['name']}", seen % 20 == 0, sound(row)


def guitarset(archives):
    for part in (0, 4, 8, 12, 17):
        for row in rows(archives, "jhartquist/guitarset", f"data/train/00{part:02}.parquet",
                        ["track_id", "player", "style", "audio_mono_mic"], lambda row: row["style"] == "comp"):
            yield row["track_id"], f"music/player0{row['player']}", row["player"] == 5, sound(row, "audio_mono_mic")


SPEECH = {"voicebank28": voicebank28, "vctk": vctk, "fleurs": fleurs,
          "fleurs2": functools.partial(fleurs, part="fleurs2"), "german": german, "german_emotional": german_emotional}
NOISE = {"demand": demand, "freesound50": freesound50, "freesound_test": freesound_test, "musan": musan,
         "guitarset": guitarset, "clicks": clicks}
# Take every so many clips, at 16 kHz.
EVERY = {"voicebank28": 2, "vctk": 4}
# Sets of mixed quality: the least distance between voice and background in dB,
# and how many clips of a group at most.
STRICT = {"fleurs": (42, 45), "fleurs2": (42, 45)}
# Long tracks are cut.
LONGEST = {"musan": 100}


# Bursts -------------------------------------------------------------------------


def bursts(x, rate, rise=12.0, longest=0.040, joined=0.010):
    """Short bursts that stand alone: (first, last sample, level of the loudest
    5 ms in dB below the voice, distance to the sound before and after that is
    longer, in seconds), and by how much the voice stands out from the
    background. Lone means: over within `longest`."""
    y = scipy.signal.sosfilt(scipy.signal.butter(2, 200, "highpass", fs=rate, output="sos"), x)
    size, hop = rate // 200, rate // 400
    if len(y) < 60 * hop:
        return [], 0.0
    power = 10 * np.log10(np.square(np.lib.stride_tricks.sliding_window_view(y, size)[::hop]).mean(1) + 1e-12)
    voice, floor = np.percentile(power, 95), np.percentile(power, 10)
    wide = 121
    around = np.lib.stride_tricks.sliding_window_view(np.pad(power, wide // 2, mode="edge"), wide)
    around = np.percentile(around, 30, axis=1)
    above = power > np.maximum(np.minimum(around, voice - 25), floor) + rise
    runs = []
    for a, b in np.flatnonzero(np.diff(np.r_[0, above.astype(int), 0])).reshape(-1, 2):
        if runs and (a - runs[-1][1]) * hop < joined * rate:
            runs[-1][1] = b
        else:
            runs.append([a, b])
    whole = [run for run in runs if (run[1] - run[0]) * hop > longest * rate]
    found = []
    for a, b in runs:
        if (b - a) * hop > longest * rate:
            continue
        since = min([(a - d) * hop / rate for _, d in whole if d <= a], default=np.inf)
        until = min([(c - b) * hop / rate for c, _ in whole if c >= b], default=np.inf)
        loud = power[a:b].max()
        if loud > max(voice - 50, floor + 15):
            found.append((a * hop, min(b * hop + size, len(x)), loud - voice, since, until))
    return found, voice - floor


def alone(found):
    """Those of them that cannot belong to a word: a stop is let go within
    about 150 ms of the sound before it, and what follows it follows at once."""
    return [(a, b) for a, b, _, since, until in found if since >= 0.2 and until >= 0.1]


def _convert(rate, strict, longest, speech, item):
    key, group, held, data = item
    audio, problem = convert(data, rate)
    marks = []
    if audio is not None and longest:
        audio = audio[:longest * rate]
    if audio is not None and speech:
        found, distance = bursts(audio / 32768, rate)
        if strict and distance < strict:
            return key, group, held, None, "too noisy", marks
        marks = alone(found)
    return key, group, held, audio, problem, marks


def write_store(store, name, members, pool, rate):
    out, index = store / f"{name}.i16", store / f"{name}.npz"
    strict, most = STRICT.get(name, (0, 10**9))
    starts, lengths, groups, held_out, names, marks = [], [], [], [], [], []
    problems, count = collections.Counter(), collections.Counter()
    position = 0
    with open(out, "wb") as file:
        work = functools.partial(_convert, rate, strict, LONGEST.get(name), name in SPEECH)
        for key, group, held, audio, problem, found in pool.imap(work, members, chunksize=4):
            if audio is not None and count[group] >= most:
                audio, problem = None, "enough of that group"
            if audio is None:
                problems[problem] += 1
                continue
            count[group] += 1
            file.write(audio.tobytes())
            marks += [(len(starts), a, b) for a, b in found]
            starts.append(position)
            lengths.append(len(audio))
            groups.append(group)
            held_out.append(held)
            names.append(key)
            position += len(audio)
    np.savez(index, start=np.array(starts, np.int64), length=np.array(lengths, np.int64), group=np.array(groups),
             held_out=np.array(held_out, bool), name=np.array(names), bursts=np.array(marks, np.int64).reshape(-1, 3))
    print(f"{name}: {len(starts)} clips, {len(set(groups))} groups, {position / rate / 3600:.2f} h, "
          f"{2 * position / 1e9:.2f} GB, {sum(held_out)} held out, {len(marks)} lone bursts in "
          f"{len({m[0] for m in marks})} clips, skipped {dict(problems)}", flush=True)


def rooms(archives, store, pool, rate, simulated=1500):
    """The survey of 270 places by Traer and McDermott (CC BY 4.0), and boxes
    computed as in prepare.py. The measured ones come first; data.py takes
    their number from `rooms.npz`."""
    responses = []
    name = "TaterTotterson/MIT_environmental_impulse_responses"
    there = files(name, "16khz/") if rate <= 16000 else []  # nothing above 8 kHz in them
    from concurrent.futures import ThreadPoolExecutor

    def one(path):
        with request(HUB.format(name, path)) as reply:
            return reply.read()

    with ThreadPoolExecutor(6) as threads:
        for data in threads.map(one, there):
            response, theirs = soundfile.read(io.BytesIO(data), dtype="float32", always_2d=True)
            response = response[:, 0]
            if theirs != rate:
                divisor = np.gcd(theirs, rate)
                response = scipy.signal.resample_poly(response, rate // divisor, theirs // divisor)
            if len(response) > rate // 50 and np.abs(response).max() > 0:
                responses.append(trimmed(response, rate))
    measured = len(responses)
    responses += pool.starmap(_simulated, [(seed, rate) for seed in range(simulated)], chunksize=16)
    np.save(store / "rooms.npy", np.stack(responses))
    print(f"rooms: {measured} measured, {simulated} simulated", flush=True)


def main():
    global KEEP
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("archives", type=pathlib.Path)
    parser.add_argument("store", type=pathlib.Path)
    parser.add_argument("names", nargs="*", help=f"among {', '.join([*SPEECH, *NOISE])}, rooms; default: all")
    parser.add_argument("--rate", type=int, default=16000)
    parser.add_argument("--every", type=int, default=0)
    parser.add_argument("--workers", type=int, default=2)
    parser.add_argument("--keep", action="store_true", help="do not delete the shards")
    options = parser.parse_intermixed_args()
    KEEP = options.keep
    options.archives.mkdir(parents=True, exist_ok=True)
    options.store.mkdir(parents=True, exist_ok=True)
    with multiprocessing.Pool(options.workers) as pool:
        for name in options.names or [*SPEECH, *NOISE, "rooms"]:
            if (options.store / (f"{name}.npz" if name != "rooms" else "rooms.npy")).exists():
                print(f"{name}: already there", flush=True)
            elif name == "rooms":
                rooms(options.archives, options.store, pool, options.rate)
            else:
                members = {**SPEECH, **NOISE}[name](options.archives)
                every = options.every or EVERY.get(name, 1)
                write_store(options.store, name, itertools.islice(members, 0, None, every), pool, options.rate)


if __name__ == "__main__":
    main()
