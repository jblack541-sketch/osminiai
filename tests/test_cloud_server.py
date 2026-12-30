#!/usr/bin/env python3
"""Tests for free-ai-stack/cpu-box/cloud-server.py full-bundle release install."""
import hashlib
import http.server
import importlib.util
import io
import os
import socketserver
import stat
import subprocess
import tarfile
import tempfile
import threading
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
CLOUD_SERVER_PATH = REPO_ROOT / "free-ai-stack" / "cpu-box" / "cloud-server.py"
SETUP_SH_PATH = REPO_ROOT / "free-ai-stack" / "cpu-box" / "setup-ubuntu-arm.sh"


def load_cloud_server():
    spec = importlib.util.spec_from_file_location("cloud_server", CLOUD_SERVER_PATH)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def make_release_tarball(dest: Path, top_name: str, extra_members=None):
    files = {
        f"{top_name}/osminiai": (b"#!/bin/sh\necho 'osminiai 1.9.17'\n", 0o755),
        f"{top_name}/osminiai-tailnet": (b"#!/bin/sh\necho tailnet\n", 0o755),
        f"{top_name}/osminibrowser/headless_shell": (b"#!/bin/sh\necho chromium\n", 0o755),
        f"{top_name}/osminibrowser/lib.so": (b"ELF", 0o644),
        f"{top_name}/vrooom/libvulkan_vrooom.so": (b"ELF-VROOOM", 0o644),
        f"{top_name}/vrooom/vrooom_icd.json": (b'{"ICD":{"library_path":"./libvulkan_vrooom.so"}}', 0o644),
        f"{top_name}/skills/page-snapshot.json": (b'{"name":"page-snapshot"}', 0o644),
        f"{top_name}/adapters.json": (b'{}', 0o644),
        f"{top_name}/free-ai-stack/README.md": (b"should not land in bin/", 0o644),
    }
    if extra_members:
        files.update(extra_members)
    with tarfile.open(dest, "w:gz") as tar:
        for arcname, (data, mode) in files.items():
            ti = tarfile.TarInfo(arcname)
            ti.size = len(data)
            ti.mode = mode
            tar.addfile(ti, io.BytesIO(data))
    return hashlib.sha256(dest.read_bytes()).hexdigest()


class CloudServerBundleTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.cs = load_cloud_server()

    def _serve_dir(self, directory: Path):
        class QuietHandler(http.server.SimpleHTTPRequestHandler):
            def __init__(self, *args, **kwargs):
                super().__init__(*args, directory=str(directory), **kwargs)

            def log_message(self, fmt, *args):
                pass

        httpd = socketserver.TCPServer(("127.0.0.1", 0), QuietHandler)
        port = httpd.server_address[1]
        t = threading.Thread(target=httpd.serve_forever, daemon=True)
        t.start()
        return httpd, f"http://127.0.0.1:{port}"

    def test_download_full_release_archive_x86_64_and_arm64(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            ver_dir = root / "v1.9.17"
            ver_dir.mkdir()
            sums = []
            for asset_arch in ("linux-x86_64", "linux-arm64"):
                top = f"osminiai-v1.9.17-{asset_arch}"
                tar_path = ver_dir / f"{top}.tar.gz"
                digest = make_release_tarball(tar_path, top)
                sums.append(f"{digest}  {top}.tar.gz")
            (ver_dir / "SHA256SUMS.txt").write_text("\n".join(sums) + "\n", encoding="utf-8")

            httpd, base_url = self._serve_dir(root)
            old_ver = os.environ.get("OSMINIAI_VERSION")
            old_base = os.environ.get("OSMINIAI_RELEASE_BASE")
            try:
                os.environ["OSMINIAI_VERSION"] = "1.9.17"
                os.environ["OSMINIAI_RELEASE_BASE"] = base_url
                for arch, expected_arch in (("x86_64", "linux-x86_64"), ("aarch64", "linux-arm64")):
                    logs = []
                    archive, sha = self.cs.download_release_archive(arch, logs.append)
                    self.assertIsNotNone(archive, f"failed for {arch}: {logs}")
                    self.assertEqual(len(sha), 64)
                    self.assertIn(expected_arch, archive.name)
                    with tarfile.open(archive, "r:gz") as tar:
                        names = set(tar.getnames())
                    top = f"osminiai-v1.9.17-{expected_arch}"
                    for required in (
                        f"{top}/osminiai",
                        f"{top}/osminiai-tailnet",
                        f"{top}/osminibrowser/headless_shell",
                        f"{top}/vrooom/libvulkan_vrooom.so",
                        f"{top}/skills/page-snapshot.json",
                    ):
                        self.assertIn(required, names)
                    archive.unlink(missing_ok=True)
            finally:
                httpd.shutdown()
                httpd.server_close()
                if old_ver is None:
                    os.environ.pop("OSMINIAI_VERSION", None)
                else:
                    os.environ["OSMINIAI_VERSION"] = old_ver
                if old_base is None:
                    os.environ.pop("OSMINIAI_RELEASE_BASE", None)
                else:
                    os.environ["OSMINIAI_RELEASE_BASE"] = old_base

    def test_download_rejects_bad_checksum(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            ver_dir = root / "v1.9.17"
            ver_dir.mkdir()
            top = "osminiai-v1.9.17-linux-arm64"
            make_release_tarball(ver_dir / f"{top}.tar.gz", top)
            (ver_dir / "SHA256SUMS.txt").write_text(f"{'0' * 64}  {top}.tar.gz\n", encoding="utf-8")

            httpd, base_url = self._serve_dir(root)
            old_ver = os.environ.get("OSMINIAI_VERSION")
            old_base = os.environ.get("OSMINIAI_RELEASE_BASE")
            try:
                os.environ["OSMINIAI_VERSION"] = "1.9.17"
                os.environ["OSMINIAI_RELEASE_BASE"] = base_url
                logs = []
                archive, sha = self.cs.download_release_archive("aarch64", logs.append)
                self.assertIsNone(archive)
                self.assertIsNone(sha)
                self.assertTrue(any("checksum" in m.lower() for m in logs))
            finally:
                httpd.shutdown()
                httpd.server_close()
                if old_ver is None:
                    os.environ.pop("OSMINIAI_VERSION", None)
                else:
                    os.environ["OSMINIAI_VERSION"] = old_ver
                if old_base is None:
                    os.environ.pop("OSMINIAI_RELEASE_BASE", None)
                else:
                    os.environ["OSMINIAI_RELEASE_BASE"] = old_base

    def test_validate_rejects_path_traversal(self):
        with tempfile.TemporaryDirectory() as td:
            tar_path = Path(td) / "evil.tar.gz"
            make_release_tarball(
                tar_path,
                "osminiai-v1.9.17-linux-arm64",
                extra_members={"../escape.txt": (b"nope", 0o644)},
            )
            with self.assertRaises(tarfile.TarError):
                self.cs._validate_release_archive(tar_path, expected_top="osminiai-v1.9.17-linux-arm64")

    def test_pack_release_dir_for_binary_includes_bundle_siblings(self):
        with tempfile.TemporaryDirectory() as td:
            rel = Path(td) / "release"
            (rel / "osminibrowser").mkdir(parents=True)
            (rel / "vrooom").mkdir(parents=True)
            (rel / "skills").mkdir(parents=True)
            (rel / "osminiai").write_text("#!/bin/sh\n", encoding="utf-8")
            (rel / "osminiai-tailnet").write_text("#!/bin/sh\n", encoding="utf-8")
            (rel / "osminibrowser" / "headless_shell").write_text("#!/bin/sh\n", encoding="utf-8")
            (rel / "vrooom" / "libvulkan_vrooom.so").write_bytes(b"ELF")
            (rel / "skills" / "page-snapshot.json").write_text("{}", encoding="utf-8")
            packed = self.cs.pack_release_dir_for_binary(rel / "osminiai")
            self.assertIsNotNone(packed)
            try:
                with tarfile.open(packed, "r:gz") as tar:
                    names = set(tar.getnames())
                for req in (
                    "osminiai-bundle/osminiai",
                    "osminiai-bundle/osminiai-tailnet",
                    "osminiai-bundle/osminibrowser/headless_shell",
                    "osminiai-bundle/vrooom/libvulkan_vrooom.so",
                    "osminiai-bundle/skills/page-snapshot.json",
                ):
                    self.assertIn(req, names)
            finally:
                packed.unlink(missing_ok=True)

    def test_setup_script_installs_full_release_bundle_into_bin(self):
        with tempfile.TemporaryDirectory() as td:
            server_root = Path(td) / "osminiai-cloud"
            incoming = server_root / "incoming"
            bin_dir = server_root / "bin"
            incoming.mkdir(parents=True)
            bin_dir.mkdir(parents=True)

            top = "osminiai-v1.9.17-linux-arm64"
            tar_path = incoming / "osminiai-release.tar.gz"
            digest = make_release_tarball(tar_path, top)
            (incoming / "osminiai-release.tar.gz.sha256").write_text(
                f"{digest}  osminiai-release.tar.gz\n", encoding="utf-8"
            )

            # Extract just the release-install block from setup-ubuntu-arm.sh and run it
            script_text = SETUP_SH_PATH.read_text(encoding="utf-8")
            start = script_text.index('if [[ -f "$SERVER_ROOT/incoming/osminiai-release.tar.gz" ]]; then')
            end = script_text.index('if [[ ! -x "$SERVER_ROOT/bin/osminiai" ]]; then', start)
            snippet = f'set -euo pipefail\nSERVER_ROOT="{server_root}"\n' + script_text[start:end]
            p = subprocess.run(["bash", "-c", snippet], capture_output=True, text=True)
            self.assertEqual(p.returncode, 0, msg=f"stdout={p.stdout}\nstderr={p.stderr}")

            for rel_path, must_exec in (
                ("osminiai", True),
                ("osminiai-tailnet", True),
                ("osminibrowser/headless_shell", True),
                ("vrooom/libvulkan_vrooom.so", False),
                ("vrooom/vrooom_icd.json", False),
                ("skills/page-snapshot.json", False),
                ("adapters.json", False),
            ):
                target = bin_dir / rel_path
                self.assertTrue(target.is_file(), f"missing {rel_path}")
                if must_exec:
                    self.assertTrue(bool(target.stat().st_mode & stat.S_IXUSR), f"not executable: {rel_path}")

            self.assertFalse((bin_dir / "free-ai-stack").exists(), "free-ai-stack must not be copied into bin/")
            self.assertFalse(tar_path.exists(), "incoming archive should be cleaned up")
            self.assertIn("osminibrowser", p.stdout)
            self.assertIn("vrooom", p.stdout)
            self.assertIn("osminiai-tailnet", p.stdout)
            self.assertIn("skills", p.stdout)


if __name__ == "__main__":
    unittest.main()
