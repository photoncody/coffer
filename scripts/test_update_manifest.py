"""Tests for update_manifest.py: python scripts/test_update_manifest.py"""

import base64
import pathlib
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import update_manifest  # noqa: E402


def b64(data: bytes) -> str:
    return base64.b64encode(data).decode()


def public_key(key: bytes) -> str:
    return b64(f"untrusted comment: minisign public key\n{b64(b'Ed' + key + bytes(32))}\n".encode())


def signature(key: bytes, version: str) -> str:
    return b64(
        f"untrusted comment: signature\n{b64(b'ED' + key + bytes(64))}\n"
        f"trusted comment: timestamp:1\tfile:x\tversion:{version}\n{b64(bytes(64))}\n".encode()
    )


KEY, OTHER = b"8 bytes!", b"another!"


class ManifestTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = pathlib.Path(tmp.name)
        self.names = [p.format(version="0.2.0") for p in update_manifest.FILES.values()]
        for name in self.names:
            (self.folder / name).write_bytes(b"program")
            (self.folder / f"{name}.sig").write_text(signature(KEY, "0.2.0"))

    def manifest(self, key=public_key(KEY)):
        return update_manifest.manifest("0.2.0", self.folder, key, "photoncody/coffer")

    def test_lists_every_file(self):
        result = self.manifest()
        self.assertEqual(result["version"], "0.2.0")
        self.assertEqual(set(result["platforms"]), set(update_manifest.FILES))
        setup = result["platforms"]["windows-x86_64-nsis"]
        self.assertEqual(
            setup["url"],
            "https://github.com/photoncody/coffer/releases/download/v0.2.0/Coffer_0.2.0_x64-user-setup.exe",
        )
        self.assertEqual(setup["signature"], signature(KEY, "0.2.0"))

    def test_refuses_what_clients_would_reject(self):
        sig = self.folder / f"{self.names[1]}.sig"
        for bad in [signature(OTHER, "0.2.0"), signature(KEY, "0.1.0")]:
            sig.write_text(bad)
            with self.assertRaises(ValueError):
                self.manifest()
        sig.unlink()
        with self.assertRaisesRegex(ValueError, "not signed"):
            self.manifest()

    def test_refuses_without_a_key_or_a_file(self):
        with self.assertRaisesRegex(ValueError, "pubkey"):
            self.manifest(key="")
        (self.folder / self.names[0]).unlink()
        with self.assertRaisesRegex(ValueError, "missing"):
            self.manifest()


if __name__ == "__main__":
    unittest.main()
