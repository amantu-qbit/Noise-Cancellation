"""Turn the downloaded archives into the sample stores that data.py reads.

    python prepare.py ARCHIVES STORE [name ...] [--rate 48000] [--every N]

Every data set becomes two files: NAME.i16, all its clips one after the other
as 16-bit samples at 16 kHz, and NAME.npz, which says where each clip starts,
how long it is, which group it belongs to (a speaker, a sound class, a track)
and whether it is kept out of training. Archives are read in place, not
unpacked. A store that exists is not made again. `--every 4` takes only every
fourth clip.
"""

import argparse
import collections
import csv
import functools
import io
import itertools
import multiprocessing
import pathlib
import subprocess
import tarfile
import zipfile

import numpy as np
import scipy.signal
import soundfile

RATE = 16000

# Sounds with a voice in them are left out: the network must not learn that a
# voice is noise. Musical instruments go to the "music" group.
VOICES = {
    "Laughter", "Child_speech_and_kid_speaking", "Female_singing", "Male_singing",
    "Female_speech_and_woman_speaking", "Male_speech_and_man_speaking", "Whispering", "Screaming",
    "Yell", "Gasp", "Sigh", "Cheering", "Crowd",
}
MUSIC = {
    "Accordion", "Acoustic_guitar", "Bass_drum", "Bass_guitar", "Cello", "Chime", "Church_bell",
    "Clarinet", "Cowbell", "Double_bass", "Electric_guitar", "Electric_piano", "Flute",
    "Glockenspiel", "Gong", "Harmonica", "Hi-hat", "Marimba_and_xylophone", "Oboe", "Saxophone",
    "Snare_drum", "Strum", "Tambourine", "Trumpet", "Violin_or_fiddle",
}
FREE = {"CC0", "CC-BY", "Creative Commons 0", "Attribution"}

# Speakers of VoiceBank that no training run hears.
HELD_OUT_SPEAKERS = {"p226", "p234", "p287"}


def convert(data, wanted):
    """Decode one file and bring it to the wanted rate, one channel, 16 bits."""
    try:
        audio, rate = soundfile.read(io.BytesIO(data), dtype="float32", always_2d=True)
    except Exception as error:  # a few Freesound clips are empty
        return None, str(error)
    audio = audio[:, 0] if audio.shape[1] else audio.reshape(-1)
    if len(audio) < rate // 10:
        return None, "too short"
    if rate != wanted:
        divisor = np.gcd(rate, wanted)
        audio = scipy.signal.resample_poly(audio, wanted // divisor, rate // divisor)
    audio = audio - audio.mean()
    peak = np.abs(audio).max()
    if not peak > 1e-4:
        return None, "silent"
    # Use the 16 bits: the original level means nothing here.
    return np.round(audio * (0.7 * 32767 / peak)).astype(np.int16), None


def _convert(rate, item):
    key, group, held, data = item
    audio, problem = convert(data, rate)
    return key, group, held, audio, problem


def zip_members(path, choose):
    with zipfile.ZipFile(path) as archive:
        for name in sorted(archive.namelist()):
            if chosen := choose(name):
                yield (name, *chosen, archive.read(name))


def tar_members(path, choose):
    with tarfile.open(path, "r|*") as archive:
        for member in archive:
            if member.isfile() and (chosen := choose(member.name)):
                yield (member.name, *chosen, archive.extractfile(member).read())


def rar_members(path, choose):
    """bsdtar reads RAR and hands it on as a tar stream. It gives up on some
    files, so what matters is that all the wanted ones came through."""
    listing = subprocess.run(["bsdtar", "-tf", str(path)], capture_output=True, text=True).stdout
    missing = {name for name in listing.splitlines() if choose(name)}
    with subprocess.Popen(["bsdtar", "-cf", "-", f"@{path}"], stdout=subprocess.PIPE) as process:
        try:
            with tarfile.open(fileobj=process.stdout, mode="r|") as archive:
                for member in archive:
                    if member.isfile() and (chosen := choose(member.name)):
                        missing.discard(member.name)
                        yield (member.name, *chosen, archive.extractfile(member).read())
                        if not missing:
                            break
        except tarfile.ReadError as error:
            print(f"{path.name}: {error}, {len(missing)} files missing", flush=True)
        process.kill()


def write_store(store, name, members, pool, rate):
    out = store / f"{name}.i16"
    index = store / f"{name}.npz"
    if index.exists():
        print(f"{name}: already there")
        return
    starts, lengths, groups, held_out, names = [], [], [], [], []
    problems = collections.Counter()
    position = 0
    with open(out, "wb") as file:
        work = functools.partial(_convert, rate)
        for key, group, held, audio, problem in pool.imap(work, members, chunksize=8):
            if audio is None:
                problems[problem] += 1
                continue
            file.write(audio.tobytes())
            starts.append(position)
            lengths.append(len(audio))
            groups.append(group)
            held_out.append(held)
            names.append(key)
            position += len(audio)
    np.savez(index, start=np.array(starts, np.int64), length=np.array(lengths, np.int64),
             group=np.array(groups), held_out=np.array(held_out, bool), name=np.array(names))
    print(f"{name}: {len(starts)} clips, {len(set(groups))} groups, {position / rate / 3600:.2f} h, "
          f"{sum(held_out)} held out, skipped {dict(problems)}", flush=True)


def voicebank(archives, speakers):
    def choose(name):
        if name.endswith(".wav"):
            speaker = pathlib.PurePath(name).name.split("_")[0]
            return speaker, speaker in HELD_OUT_SPEAKERS
        return None

    return zip_members(archives / f"clean_trainset_{speakers}spk_wav.zip", choose)


def mandarin(archives):
    """Only the sentences, whose names are numbers: the set also holds noise."""
    def choose(name):
        path = pathlib.PurePath(name)
        return (path.parts[0], False) if path.suffix == ".wav" and path.stem.isdigit() else None

    return rar_members(archives / "mandarin_matrix.rar", choose)


def spanish(archives):
    """Only the real recordings: the set also holds synthetic voices."""
    def choose(name):
        path = pathlib.PurePath(name)
        return (path.parent.name, False) if path.suffix == ".wav" and "Real" in path.parts else None

    return rar_members(archives / "latam_spanish.rar", choose)


def german(archives):
    def choose(name):
        return ("thorsten", False) if name.endswith(".wav") else None

    return zip_members(archives / "thorsten2022.zip", choose)


def german_emotional(archives):
    def choose(name):
        path = pathlib.PurePath(name)
        return (f"thorsten-{path.parent.name}", False) if path.suffix == ".wav" else None

    return tar_members(archives / "thorsten_emotional.tgz", choose)


def freesound_table(archives):
    """fname -> (group, held out) for the clips whose licence allows any use."""
    def rows(archive, member):
        with zipfile.ZipFile(archives / archive) as file:
            text = io.TextIOWrapper(file.open(member), encoding="utf8")
            return list(csv.DictReader(text))

    # The test clips of 2018 are for evaluation, so nothing in training may
    # come from the same upload.
    test = rows("FSDKaggle2018.meta.zip", "FSDKaggle2018.meta/test_post_competition_scoring_clips.csv")
    reserved = {row["freesound_id"] for row in test}
    table = {}
    sets = (
        ("2018", rows("FSDKaggle2018.meta.zip", "FSDKaggle2018.meta/train_post_competition.csv"), False),
        ("2019", rows("FSDKaggle2019.meta.zip", "FSDKaggle2019.meta/train_curated_post_competition.csv"), False),
        ("test", test, True),
    )
    seen = set()
    for which, clips, held in sets:
        for row in clips:
            labels = (row.get("label") or row.get("labels")).split(",")
            if row["license"] not in FREE or any(label in VOICES for label in labels):
                continue
            if not held and (row["freesound_id"] in reserved or row["freesound_id"] in seen):
                continue
            seen.add(row["freesound_id"])
            kind = "music" if any(label in MUSIC for label in labels) else "sound"
            table[which, row["fname"]] = (f"{kind}/{labels[0]}", held)
    return table


def freesound(archives, which, archive):
    table = freesound_table(archives)
    return zip_members(archives / archive,
                       lambda name: table.get((which, pathlib.PurePath(name).name)))


def slakh(archives):
    def choose(name):
        path = pathlib.PurePath(name)
        if path.name == "mix.wav":
            return f"music/{path.parent.name}", path.parent.name >= "Track00018"
        return None

    return tar_members(archives / "babyslakh_16k.tar.gz", choose)


def guitarset(archives):
    def choose(name):
        if name.endswith(".wav") and "comp" in name:
            player = pathlib.PurePath(name).name[:2]
            return f"music/player{player}", player == "05"
        return None

    return zip_members(archives / "guitarset_mic.zip", choose)


def demand(archives):
    """Two of the sixteen channels, without the five places of the test set."""
    for path in sorted((archives / "demand").glob("*.wav")):
        yield path.name, f"place/{path.stem.split('_')[0]}", False, path.read_bytes()


def simulated_room(random, rate, seconds=1.0):
    """The response between two points of a random box, by mirror sources."""
    size = random.uniform([2.2, 2.0, 2.2], [9.0, 7.0, 3.6])
    source, ear = (random.uniform(0.3, size - 0.3) for _ in range(2))
    if random.random() < 0.6:  # most people sit close to their microphone
        step = random.normal(size=3)
        ear = np.clip(source + step / np.linalg.norm(step) * random.uniform(0.1, 0.8), 0.1, size - 0.1)
    decay = random.uniform(0.12, 0.7)
    surface = 2 * (size[0] * size[1] + size[0] * size[2] + size[1] * size[2])
    absorbed = np.clip(0.161 * size.prod() / (surface * decay), 0.05, 0.9)
    reflection = np.sqrt(1 - absorbed)
    reach = 343.0 * min(seconds, decay * 1.1)
    counts = np.ceil(reach / (2 * size)).astype(int)
    grids = np.meshgrid(*(np.arange(-n, n + 1) for n in counts), indexing="ij")
    order = np.stack([grid.ravel() for grid in grids], axis=1)
    response = np.zeros(int(seconds * rate) + 2)
    for flip in np.ndindex(2, 2, 2):
        flip = np.array(flip)
        image = (1 - 2 * flip) * source + 2 * order * size
        distance = np.linalg.norm(image - ear, axis=1)
        hits = np.abs(order - flip).sum(axis=1) + np.abs(order).sum(axis=1)
        near = distance < reach
        # A random sign now and then avoids the ringing of a perfect box.
        gain = reflection ** hits[near] / np.maximum(distance[near], 0.1)
        gain *= np.where(random.random(near.sum()) < 0.3, -1, 1) ** (hits[near] > 1)
        at = distance[near] / 343.0 * rate
        whole = at.astype(int)
        part = at - whole
        keep = whole < len(response) - 1
        np.add.at(response, whole[keep], (gain * (1 - part))[keep])
        np.add.at(response, whole[keep] + 1, (gain * part)[keep])
    high_pass = scipy.signal.butter(2, 60, "highpass", fs=rate, output="sos")
    return scipy.signal.sosfilt(high_pass, response)


def trimmed(response, rate):
    """One second that starts two milliseconds before the direct sound, with
    unit energy."""
    start = max(0, int(np.argmax(np.abs(response) > 0.3 * np.abs(response).max())) - rate // 500)
    response = response[start:start + rate].astype(np.float32)
    response = np.pad(response, (0, rate - len(response)))
    fade = rate // 20
    response[-fade:] *= np.linspace(1, 0, fade, dtype=np.float32)
    return response / np.sqrt((response**2).sum())


def _simulated(seed, rate):
    return trimmed(simulated_room(np.random.default_rng([seed, 51]), rate), rate)


def rooms(archives, store, pool, rate, simulated=1500):
    """Room responses: 25 measured rooms (six capsules each) and simulated ones."""
    index = store / "rooms.npy"
    if index.exists():
        print("rooms: already there")
        return
    import h5py

    responses = []
    with zipfile.ZipFile(archives / "ok5_measurements.zip") as archive:
        for name in sorted(archive.namelist()):
            if name.startswith("measurements/") and name.endswith(".sofa"):
                with h5py.File(io.BytesIO(archive.read(name))) as file:
                    theirs = int(file["Data.SamplingRate"][0])
                    for response in file["Data.IR"][...].reshape(-1, file["Data.IR"].shape[-1]):
                        response = scipy.signal.resample_poly(response, 1, theirs // rate)
                        responses.append(trimmed(response, rate))
    measured = len(responses)
    responses += pool.starmap(_simulated, [(seed, rate) for seed in range(simulated)], chunksize=16)
    np.save(index, np.stack(responses))
    print(f"rooms: {measured} measured, {simulated} simulated", flush=True)


SETS = {
    "voicebank28": lambda archives: voicebank(archives, 28),
    "voicebank56": lambda archives: voicebank(archives, 56),
    "mandarin": mandarin,
    "spanish": spanish,
    "german": german,
    "german_emotional": german_emotional,
    "freesound18": lambda archives: freesound(archives, "2018", "FSDKaggle2018.audio_train.zip"),
    "freesound19": lambda archives: freesound(archives, "2019", "FSDKaggle2019.audio_train_curated.zip"),
    "freesound_test": lambda archives: freesound(archives, "test", "FSDKaggle2018.audio_test.zip"),
    "slakh": slakh,
    "guitarset": guitarset,
    "demand": demand,
}


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("archives", type=pathlib.Path)
    parser.add_argument("store", type=pathlib.Path)
    parser.add_argument("names", nargs="*", help=f"among {', '.join(SETS)}, rooms; default: all")
    parser.add_argument("--rate", type=int, default=RATE)
    parser.add_argument("--every", type=int, default=1)
    options = parser.parse_intermixed_args()
    archives, store = options.archives, options.store
    store.mkdir(parents=True, exist_ok=True)
    with multiprocessing.Pool() as pool:
        for name in options.names or [*SETS, "rooms"]:
            if name == "rooms":
                rooms(archives, store, pool, options.rate)
            else:
                members = itertools.islice(SETS[name](archives), 0, None, options.every)
                write_store(store, name, members, pool, options.rate)


if __name__ == "__main__":
    main()
