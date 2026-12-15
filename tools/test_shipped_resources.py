"""Tests for tools/shipped_resources.py shallow-clone safety and history merging."""

import hashlib
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "shipped_resources.py"


def lf_sha256(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8").replace(b"\r\n", b"\n")).hexdigest()


def run_git(cwd: Path, *args: str) -> str:
    proc = subprocess.run(
        ["git", *args],
        cwd=cwd,
        check=True,
        capture_output=True,
        text=True,
    )
    return proc.stdout.strip()


def init_origin_repo(origin: Path) -> tuple[str, str]:
    origin.mkdir(parents=True, exist_ok=True)
    run_git(origin, "init")
    run_git(origin, "config", "user.name", "Test User")
    run_git(origin, "config", "user.email", "test@example.invalid")

    res = origin / "apps" / "sixm-server" / "resources" / "chat"
    res.mkdir(parents=True, exist_ok=True)
    v1 = "-- chat v1\n"
    (res / "server.luau").write_text(v1, encoding="utf-8", newline="\n")
    run_git(origin, "add", ".")
    run_git(origin, "commit", "-m", "v1")

    v2 = "-- chat v2\n"
    (res / "server.luau").write_text(v2, encoding="utf-8", newline="\n")
    run_git(origin, "add", ".")
    run_git(origin, "commit", "-m", "v2")

    return lf_sha256(v1), lf_sha256(v2)


def install_script(repo: Path) -> Path:
    dst = repo / "tools" / "shipped_resources.py"
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(SCRIPT, dst)
    return dst


class ShippedResourcesTests(unittest.TestCase):
    def test_refuses_shallow_clone_by_default_and_leaves_file_untouched(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            origin = root / "origin"
            shallow = root / "shallow"
            h_v1, _ = init_origin_repo(origin)

            run_git(root, "clone", "--depth", "1", origin.as_uri(), str(shallow))
            self.assertEqual(run_git(shallow, "rev-parse", "--is-shallow-repository"), "true")

            out = shallow / "apps" / "sixm-server" / "shipped-resources.txt"
            original = f"chat/server.luau {h_v1}\nlegacy/server.luau {lf_sha256('legacy')}\n"
            out.write_text(original, encoding="utf-8", newline="\n")

            script = install_script(shallow)
            proc = subprocess.run(
                [sys.executable, str(script)],
                cwd=shallow,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(proc.returncode, 0, f"expected refusal on shallow clone; stdout={proc.stdout!r}")
            self.assertIn("shallow", (proc.stderr + proc.stdout).lower())
            self.assertEqual(out.read_text(encoding="utf-8"), original)

    def test_allow_shallow_merges_existing_history_and_adds_working_tree(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            origin = root / "origin"
            shallow = root / "shallow"
            h_v1, h_v2 = init_origin_repo(origin)

            run_git(root, "clone", "--depth", "1", origin.as_uri(), str(shallow))
            h_legacy = lf_sha256("legacy\n")
            out = shallow / "apps" / "sixm-server" / "shipped-resources.txt"
            out.write_text(
                f"chat/server.luau {h_v1}\nlegacy/server.luau {h_legacy}\n",
                encoding="utf-8",
                newline="\n",
            )

            v3 = "-- chat v3\r\n"
            h_v3 = lf_sha256(v3)
            (shallow / "apps" / "sixm-server" / "resources" / "chat" / "server.luau").write_bytes(
                v3.encode("utf-8")
            )

            script = install_script(shallow)
            proc = subprocess.run(
                [sys.executable, str(script), "--allow-shallow"],
                cwd=shallow,
                capture_output=True,
                text=True,
            )
            self.assertEqual(proc.returncode, 0, f"stderr={proc.stderr!r} stdout={proc.stdout!r}")
            entries = set(out.read_text(encoding="utf-8").splitlines())
            self.assertIn(f"chat/server.luau {h_v1}", entries)
            self.assertIn(f"chat/server.luau {h_v2}", entries)
            self.assertIn(f"chat/server.luau {h_v3}", entries)
            self.assertIn(f"legacy/server.luau {h_legacy}", entries)

    def test_full_clone_walks_history_and_merges_existing_entries(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            origin = root / "origin"
            h_v1, h_v2 = init_origin_repo(origin)

            h_old = lf_sha256("removed-resource\n")
            out = origin / "apps" / "sixm-server" / "shipped-resources.txt"
            out.write_text(f"removed/server.luau {h_old}\n", encoding="utf-8", newline="\n")

            script = install_script(origin)
            proc = subprocess.run(
                [sys.executable, str(script)],
                cwd=origin,
                capture_output=True,
                text=True,
            )
            self.assertEqual(proc.returncode, 0, f"stderr={proc.stderr!r} stdout={proc.stdout!r}")
            entries = set(out.read_text(encoding="utf-8").splitlines())
            self.assertIn(f"chat/server.luau {h_v1}", entries)
            self.assertIn(f"chat/server.luau {h_v2}", entries)
            self.assertIn(f"removed/server.luau {h_old}", entries)


if __name__ == "__main__":
    unittest.main()
