"""Validate a runtime directory or each osminibrowser tree in a release archive."""
import argparse
import re
import tarfile
import zipfile
from pathlib import Path


def entries(path):
    if path.is_dir():
        for item in path.rglob("*"):
            if item.is_file():
                with item.open("rb") as stream:
                    yield "osminibrowser/" + item.relative_to(path).as_posix(), stream
    elif zipfile.is_zipfile(path):
        with zipfile.ZipFile(path) as archive:
            for item in archive.infolist():
                with archive.open(item) as stream:
                    yield item.filename, None if item.is_dir() else stream
    else:
        with tarfile.open(path, "r|gz") as archive:
            for item in archive:
                yield item.name, archive.extractfile(item) if item.isfile() else None


def check(path, windows, required):
    shell = "headless_shell.exe" if windows else "headless_shell"
    alternative = "chrome-headless-shell" + (".exe" if windows else "")
    expected = b"MZ" if windows else b"\x7fELF"
    forbidden = b"\x7fELF" if windows else b"MZ"
    roots = set()
    valid = set()
    for name, stream in entries(path):
        parts = Path(name.replace("\\", "/")).parts
        if "osminibrowser" not in [p.lower() for p in parts]:
            continue
        index = next(i for i, p in enumerate(parts) if p.lower() == "osminibrowser")
        root = parts[:index + 1]
        roots.add(root)
        leaf = parts[-1].lower()
        if re.search(r"\.so($|\.)" if windows else r"\.(exe|dll)$", leaf):
            raise SystemExit(f"{path}: incompatible browser file {name}")
        if stream is None:
            continue
        magic = stream.read(4)
        if magic.startswith(forbidden):
            raise SystemExit(f"{path}: wrong binary platform in {name}")
        if len(parts) == len(root) + 1 and parts[-1] in (shell, alternative):
            if not magic.startswith(expected):
                raise SystemExit(f"{path}: invalid executable header in {name}")
            valid.add(root)
    if roots != valid or (not roots and (required or path.is_dir())):
        raise SystemExit(f"{path}: missing osminibrowser/{shell}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=["windows", "linux"])
    parser.add_argument("path", type=Path)
    parser.add_argument("--required", action="store_true")
    args = parser.parse_args()
    check(args.path, args.platform == "windows", args.required)
