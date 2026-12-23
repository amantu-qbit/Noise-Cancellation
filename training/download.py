"""Fetch the recordings that training needs: about 27 GB.

    python download.py ARCHIVES [name ...]

Files that are there already are kept, and one that was cut off goes on where
it stopped. The name "echo_test" stands for what only the test of the echo
canceller needs. README.md lists where the recordings come from and their
terms.
"""

import io
import os
import pathlib
import sys
import tarfile
import time
import urllib.error
import urllib.request
import zipfile

SPEECH = "https://datashare.ed.ac.uk/bitstreams/{}/download"
ZENODO = "https://zenodo.org/api/records/{}/files/{}/content"
FILES = {
    "clean_testset_wav.zip": SPEECH.format("dec213d3-bf57-4777-9663-c24bdce92d5e"),
    "noisy_testset_wav.zip": SPEECH.format("13c1bfbf-14a6-41db-9b41-8f7310f01ad5"),
    "clean_trainset_28spk_wav.zip": SPEECH.format("245452b6-6235-44b6-a6f9-e7eb19797769"),
    "clean_trainset_56spk_wav.zip": SPEECH.format("386ac199-5d34-402f-8112-2a123577dd57"),
    "latam_spanish.rar": ZENODO.format(7370805, "Latin_America_Spanish_anti_spoofing_dataset.rar"),
    "mandarin_matrix.rar": ZENODO.format(7063030, "wavfiles.rar"),
    "thorsten2022.zip": ZENODO.format(7265581, "ThorstenVoice-Dataset_2022.10.zip"),
    "thorsten_emotional.tgz": ZENODO.format(5525023, "thorsten-emotional_v02.tgz"),
    "FSDKaggle2018.meta.zip": ZENODO.format(2552860, "FSDKaggle2018.meta.zip"),
    "FSDKaggle2018.audio_train.zip": ZENODO.format(2552860, "FSDKaggle2018.audio_train.zip"),
    "FSDKaggle2018.audio_test.zip": ZENODO.format(2552860, "FSDKaggle2018.audio_test.zip"),
    "FSDKaggle2019.meta.zip": ZENODO.format(3612637, "FSDKaggle2019.meta.zip"),
    "FSDKaggle2019.audio_train_curated.zip": ZENODO.format(3612637, "FSDKaggle2019.audio_train_curated.zip"),
    "babyslakh_16k.tar.gz": ZENODO.format(4603870, "babyslakh_16k.tar.gz"),
    "guitarset_mic.zip": ZENODO.format(3371780, "audio_mono-mic.zip"),
    "ok5_measurements.zip": ZENODO.format(18622201, "measurements.zip"),
}
# For the test of the echo canceller: which noise is in which recording, and the
# network that judges what is left of an echo.
FOR_ECHO_TEST = {
    "logfiles.zip": SPEECH.format("11185dc8-9cf1-405b-b858-35bd6a04aedd"),
    "aecmos.onnx": "https://raw.githubusercontent.com/microsoft/AEC-Challenge/main/AECMOS/AECMOS_local/Run_1663915512_Stage_0.onnx",
}
# Rooms that training never hears: these of Ilmenau, and those of the ACE corpus.
ROOMS = ["offices/H3520_0_1_0", "offices/H3520_0_1_1", "offices/H3525_0_1_0", "offices/H3525_0_1_1",
         "lecture halls/H1527_0_2_0", "lecture halls/H1527_30_2_0", "lecture halls/K-HS1_0_2_0",
         "lecture halls/K-HS1_30_2_0", "lecture halls/K-HS2_0_2_0", "lecture halls/K-HS2_30_2_0"]
# The places of DEMAND but for the five that the test set was made with.
PLACES = ["DKITCHEN", "DWASHING", "NFIELD", "NPARK", "NRIVER", "OHALLWAY", "OMEETING", "PCAFETER",
          "PRESTO", "PSTATION", "STRAFFIC", "TCAR", "TMETRO"]


def fetch(url, start, end=None):
    """Open a URL at a position."""
    last = "" if end is None else end - 1
    request = urllib.request.Request(url, headers={"Range": f"bytes={start}-{last}"})
    return urllib.request.urlopen(request, timeout=90)


def download(url, path):
    part = path.with_name(path.name + ".part")
    for attempt in range(30):
        have = part.stat().st_size if part.exists() else 0
        try:
            with fetch(url, have) as reply, open(part, "ab") as file:
                if reply.status != 206:  # the server starts over
                    file.truncate(0)
                while data := reply.read(1 << 20):
                    file.write(data)
                if reply.status == 206:
                    total = int(reply.headers["Content-Range"].split("/")[1])
                else:
                    total = int(reply.headers["Content-Length"] or 0)
        except urllib.error.HTTPError as error:
            if error.code != 416:  # 416: nothing is left to fetch
                raise
            total = 0
        except OSError as error:
            print(f"{path.name}: {error}, trying again", flush=True)
            time.sleep(min(60, 3 * (attempt + 1)))
            continue
        if part.stat().st_size >= total:
            os.replace(part, path)
            return
    sys.exit(f"{path.name}: gave up")


class Remote(io.RawIOBase):
    """A file on a server, read piece by piece."""

    def __init__(self, url):
        with fetch(url, 0, 1) as reply:
            self.url, self.size = url, int(reply.headers["Content-Range"].split("/")[1])
        self.position = 0

    def readable(self):
        return True

    def seekable(self):
        return True

    def tell(self):
        return self.position

    def seek(self, offset, whence=0):
        self.position = offset + (0, self.position, self.size)[whence]
        return self.position

    def readinto(self, buffer):
        count = min(len(buffer), self.size - self.position)
        if count <= 0:
            return 0
        for attempt in range(10):
            try:
                with fetch(self.url, self.position, self.position + count) as reply:
                    data = reply.read()
                break
            except OSError as error:
                print(f"{self.url}: {error}, trying again", flush=True)
                time.sleep(3 * (attempt + 1))
        else:
            sys.exit(f"{self.url}: gave up")
        buffer[:len(data)] = data
        self.position += len(data)
        return len(data)


def demand(place, folder):
    """Two of the sixteen channels, taken out of the archive on the server."""
    wanted = [folder / f"{place}_{channel}.wav" for channel in ("ch01", "ch09")]
    if all(path.exists() for path in wanted):
        return
    url = ZENODO.format(1227121, f"{place}_48k.zip")
    with zipfile.ZipFile(io.BufferedReader(Remote(url), 1 << 22)) as archive:
        for path in wanted:
            name = next(n for n in archive.namelist() if n.endswith(path.name.split("_")[1]))
            part = path.with_name(path.name + ".part")
            part.write_bytes(archive.read(name))
            os.replace(part, path)


def rooms(folder):
    """What becomes of a sound in rooms that training never hears."""
    if (folder / "there").exists():
        return
    folder.mkdir(exist_ok=True)
    url = ZENODO.format(6541444, "srir_dataset_tu_ilmenau_v1.0.zip")
    with zipfile.ZipFile(io.BufferedReader(Remote(url), 1 << 22)) as archive:
        for name in ROOMS:
            (folder / f"{name.split('/')[1]}.mat").write_bytes(archive.read(f"measurements/{name}.mat"))
    # The archive of a gigabyte is mostly noise, and has to be read from front to back.
    url = ZENODO.format(6257551, "ACE_Corpus_RIRN_Chromebook.tbz2")
    with tarfile.open(fileobj=io.BufferedReader(Remote(url), 1 << 24), mode="r|bz2") as archive:
        for member in archive:
            if member.name.endswith("_RIR.wav"):
                room, place = pathlib.PurePath(member.name).parts[-3:-1]
                (folder / f"{room}_{place}.wav").write_bytes(archive.extractfile(member).read())
    (folder / "there").touch()


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    folder = pathlib.Path(sys.argv[1])
    (folder / "demand").mkdir(parents=True, exist_ok=True)
    for name in sys.argv[2:] or [*FILES, *PLACES]:
        if name in PLACES:
            demand(name, folder / "demand")
        elif name == "echo_test":
            for file, url in FOR_ECHO_TEST.items():
                if not (folder / file).exists():
                    download(url, folder / file)
            rooms(folder / "rooms")
        elif not (folder / name).exists():
            download(FILES[name], folder / name)
        print(f"{name}: there", flush=True)


if __name__ == "__main__":
    main()
