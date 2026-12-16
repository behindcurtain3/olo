"""Exercise release selection and publication without publishing anything."""
import os
from pathlib import Path
import tarfile
import subprocess
import tempfile
import unittest

TOOLS = Path(__file__).resolve().parents[1]
UPGRADE = TOOLS / "dev/release-upgrade"


class UpgradeTest(unittest.TestCase):
    def test_the_tenth_older_tag_includes_same_day_updates_in_numeric_order(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = root / "origin"
            clone = root / "publisher"
            env = dict(HOME=tmp, PATH=os.environ["PATH"], GIT_CONFIG_NOSYSTEM="1")

            def git(*args):
                return subprocess.check_output(["git", "-C", repo, *args], env=env, text=True).strip()

            def prepare(tag):
                return subprocess.run(["/usr/bin/python3", "-I", UPGRADE, "prepare", tag, root / "old.tar"],
                                      cwd=clone, env=env, capture_output=True, text=True)

            repo.mkdir()
            git("init", "-q")
            git("config", "user.name", "Publisher")
            git("config", "user.email", "publisher@example.invalid")
            for n in range(1, 13):
                (repo / "version").write_text(str(n))
                git("add", "version")
                git("commit", "-qm", str(n))
                git("tag", "v2026.12.01" + (f".{n}" if n > 1 else ""))
            git("tag", "v2026.12.01.5-rc1")
            git("tag", "v2026.12.02")
            git("clone", "-q", "--no-tags", repo, clone)
            self.assertNotEqual(prepare("v2026.12.01.10").returncode, 0)
            self.assertFalse((root / "old.tar").exists())
            result = prepare("v2026.12.02")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.split(), ["v2026.12.01.3", git("rev-parse", "v2026.12.01.3")])
            with tarfile.open(root / "old.tar") as files:
                self.assertEqual(files.extractfile("version").read(), b"3")

    def test_publication_needs_a_completed_upgrade_of_this_archive(self):
        # Run the real release step in both modes. Stand in for the older
        # compilation, the desktop and the guest, without any live services.
        script = (TOOLS / "publish-release.sh").read_text()
        step = script[script.index('step "4b.'):script.index('step "5.')]
        harness = """
set -euo pipefail
step() { :; }
lap() { :; }
say() { echo "$*"; }
fail() { echo "$*"; exit 7; }
in_image() { test "$CASE" != build-fails; }
guest() { "$@"; }
WORK=$PWD
REPO=$PWD
LOG=$WORK/log
TAG=v2026.12.16.2
PUBLISH_REPO=local
ARCHIVE="$WORK/this archive"
VERSION=candidate
""" + step
        with tempfile.TemporaryDirectory() as tmp:
            tool = Path(tmp) / "tools/dev/release-upgrade"
            tool.parent.mkdir(parents=True)
            tool.write_text("""
import os, sys
case = os.environ["CASE"]
if sys.argv[1] == "prepare":
    print("v2026.12.10.3", "1" * 40)
    sys.exit(int(case == "missing-tag"))
assert sys.argv[1] == "run" and sys.argv[3] == os.path.join(os.getcwd(), "this archive")
assert sys.argv[4:] == ["candidate", "v2026.12.10.3"]
if case != "missing":
    print("PASS direct upgrade v2026.12.10.3 ->", "another" if case == "wrong" else "candidate")
sys.exit(int(case == "failed-after-output"))
""")
            for case in ("ok", "missing-tag", "build-fails", "wrong", "missing", "failed-after-output"):
                for machine in ("", "guest"):
                    with self.subTest(case=case, machine=machine):
                        result = subprocess.run(["bash", "-c", harness], cwd=tmp, capture_output=True, text=True,
                                                env=dict(os.environ, CASE=case, MACHINE=machine))
                        self.assertEqual(result.returncode, 0 if case == "ok" else 7, result.stderr)
                        self.assertEqual(list(Path(tmp).glob("upgrade.*")), [])


if __name__ == "__main__":
    unittest.main()
