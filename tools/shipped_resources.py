"""Lists every version of every bundled server resource file that git history
has, and the files as they are now: `apps/sixm-server/shipped-resources.txt`, one `<path> <sha256>` a line.

A server updating its bundled resources replaces a file only if it is a
version some build shipped (or the one it recorded writing): this list lets a
server set up before that record existed be updated too. Hashes are of the
text with CRLF line ends made LF, as the server hashes them.

    py tools/shipped_resources.py [<revision>] [--allow-shallow] [--no-merge]
"""

import argparse
import hashlib
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FOLDER = "apps/sixm-server/resources/"
OUT = ROOT / "apps/sixm-server/shipped-resources.txt"
HEX64 = re.compile(r"^[0-9a-f]{64}$")


def git(*args, binary=False):
    out = subprocess.run(["git", *args], cwd=ROOT, check=True, capture_output=True).stdout
    return out if binary else out.decode()


def is_shallow() -> bool:
    return git("rev-parse", "--is-shallow-repository").strip().lower() == "true"


def load_existing(path: Path) -> set[tuple[str, str]]:
    entries: set[tuple[str, str]] = set()
    if not path.is_file():
        return entries
    for lineno, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
        line = raw.strip()
        if not line:
            continue
        parts = line.split(" ", 1)
        if len(parts) != 2 or not parts[0] or not HEX64.match(parts[1]):
            raise ValueError(f"{path}:{lineno}: malformed entry {raw!r}")
        entries.add((parts[0], parts[1]))
    return entries


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Update apps/sixm-server/shipped-resources.txt.")
    parser.add_argument("revision", nargs="?", default="HEAD", help="Git revision to walk (default: HEAD)")
    parser.add_argument(
        "--allow-shallow",
        action="store_true",
        help="Allow running in a shallow clone (still merges existing entries unless --no-merge is given)",
    )
    parser.add_argument(
        "--no-merge",
        action="store_true",
        help="Rebuild from git history + working tree without merging existing entries in shipped-resources.txt",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    opts = parse_args(sys.argv[1:] if argv is None else argv)
    if is_shallow() and not opts.allow_shallow:
        print(
            "error: refusing to run on a shallow clone (incomplete git history would miss older versions). "
            "Run `git fetch --unshallow`, or pass `--allow-shallow` to merge with existing shipped-resources.txt.",
            file=sys.stderr,
        )
        return 2
    if is_shallow() and opts.no_merge:
        print(
            "error: refusing `--no-merge` on a shallow clone because it would drop historical hashes.",
            file=sys.stderr,
        )
        return 2

    seen: set[tuple[str, str]] = set() if opts.no_merge else load_existing(OUT)
    blobs: dict[str, set[str]] = {}
    for commit in git("rev-list", opts.revision, "--", FOLDER).split():
        for line in git("ls-tree", "-r", commit, "--", FOLDER).splitlines():
            meta, path = line.split("\t", 1)
            _, kind, blob = meta.split()
            if kind == "blob":
                blobs.setdefault(blob, set()).add(path[len(FOLDER):])
    for blob, paths in blobs.items():
        text = git("cat-file", "blob", blob, binary=True).replace(b"\r\n", b"\n")
        digest = hashlib.sha256(text).hexdigest()
        seen.update((path, digest) for path in paths)
    # And the files as they are now, before they are committed.
    folder = ROOT / FOLDER
    for file in folder.rglob("*"):
        if file.is_file():
            text = file.read_bytes().replace(b"\r\n", b"\n")
            seen.add((file.relative_to(folder).as_posix(), hashlib.sha256(text).hexdigest()))
    lines = [f"{path} {digest}" for path, digest in sorted(seen)]
    OUT.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    print(f"{len(lines)} versions of {len({p for p, _ in seen})} files in {OUT.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
