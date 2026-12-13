"""Verify the installed layout and both Windows binaries against the pinned archive."""

import hashlib
from pathlib import Path
import sys
import tomllib
import zipfile

TARGET = "x86_64-pc-windows-msvc"


def digest(stream):
    return hashlib.file_digest(stream, "sha256").hexdigest()


def check(root, bundle):
    with (root / "xtask/sidecars.toml").open("rb") as file:
        platform, = (p for p in tomllib.load(file)["platform"] if p["target"] == TARGET)

    with (root / "target/sidecars" / (TARGET + ".zip")).open("rb") as archive:
        if digest(archive) != platform["sha256"]:
            raise ValueError("the sidecar archive differs from the reviewed pin")
        with zipfile.ZipFile(archive) as source:
            for name in ("ffmpeg.exe", "ffprobe.exe"):
                candidates = [p for p in bundle.rglob("*") if p.name.lower() == name]
                path = bundle / "binaries" / name
                if candidates != [path] or path.is_symlink() or path.parent.is_symlink():
                    raise ValueError(f"expected exactly one bundled binaries/{name}, found {candidates}")
                matches = [f for f in source.infolist() if f.filename.endswith("/bin/" + name)]
                if len(matches) != 1:
                    raise ValueError(f"expected exactly one bin/{name} in the pinned archive")
                with source.open(matches[0]) as expected, path.open("rb") as actual:
                    if digest(expected) != digest(actual):
                        raise ValueError(f"bundled {name} differs from the pinned archive")


if __name__ == "__main__":
    check(Path.cwd(), Path(sys.argv[1]))
    print("Both installed media tools match the reviewed Windows archive.")
