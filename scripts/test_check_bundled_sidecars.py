"""Exercise the bundle gate without downloading a release archive."""

import hashlib
import importlib.util
from pathlib import Path
import tempfile
import unittest
import zipfile

spec = importlib.util.spec_from_file_location("sidecars", Path(__file__).with_name("check-bundled-sidecars.py"))
sidecars = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sidecars)


class BundledSidecars(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.bundle = self.root / "installed"
        self.tools = self.bundle / "binaries"
        self.tools.mkdir(parents=True)
        self.archive = self.root / "target/sidecars" / (sidecars.TARGET + ".zip")
        self.archive.parent.mkdir(parents=True)
        with zipfile.ZipFile(self.archive, "w") as archive:
            for name in ("ffmpeg.exe", "ffprobe.exe"):
                archive.writestr("build/bin/" + name, name.encode())
                (self.tools / name).write_bytes(name.encode())
        (self.root / "xtask").mkdir()
        sha = hashlib.sha256(self.archive.read_bytes()).hexdigest()
        (self.root / "xtask/sidecars.toml").write_text(
            f'[[platform]]\ntarget = "{sidecars.TARGET}"\nsha256 = "{sha}"\n'
        )

    def test_installed_pair_matches(self):
        sidecars.check(self.root, self.bundle)

    def test_changed_archive_is_refused_before_reading_members(self):
        self.archive.write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "pin"):
            sidecars.check(self.root, self.bundle)

    def test_mismatch_in_either_file_is_refused(self):
        for name in ("ffmpeg.exe", "ffprobe.exe"):
            path = self.tools / name
            path.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, name):
                sidecars.check(self.root, self.bundle)
            path.write_bytes(name.encode())

    def test_duplicate_or_misplaced_copy_is_refused(self):
        (self.bundle / "ffprobe.exe").write_bytes(b"ffprobe.exe")
        with self.assertRaisesRegex(ValueError, "exactly one"):
            sidecars.check(self.root, self.bundle)
        (self.tools / "ffprobe.exe").rename(self.tools / "other.exe")
        with self.assertRaisesRegex(ValueError, "exactly one"):
            sidecars.check(self.root, self.bundle)
