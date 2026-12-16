#!/usr/bin/env python3
"""Unit tests for tools/readme-changelog.py, tools/release-notes-check, and publish-release.sh hooks."""

from __future__ import annotations

import os
import re
import shutil
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

from PIL import Image

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
TOOL = REPO_ROOT / "tools/readme-changelog.py"
NOTES_CHECK = REPO_ROOT / "tools/release-notes-check"
PUBLISH = REPO_ROOT / "tools/publish-release.sh"
PYTHON = "/usr/bin/python3"


def make_png(path: Path, color: tuple[int, int, int] = (24, 118, 210), size: tuple[int, int] = (320, 200)) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    Image.new("RGB", size, color).save(path, format="PNG")


def make_webp(path: Path, color: tuple[int, int, int] = (245, 192, 0), size: tuple[int, int] = (320, 200)) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    Image.new("RGB", size, color).save(path, format="WEBP", quality=90)


def run_tool(*args: str, cwd: Path | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [PYTHON, "-I", str(TOOL), *args],
        cwd=str(cwd) if cwd else None,
        capture_output=True,
        text=True,
    )


def seed_readme_repo(root: Path, tags: list[str]) -> tuple[str, str]:
    """Create a synthetic repo with `tags` (oldest to newest) and return (before, after)."""
    make_webp(root / "docs/readme/hero.webp", color=(10, 40, 90))
    prefix = (
        "# Sample Project\n\n"
        "Olo runs native Wayland apps on one shared Rust kit.\n\n"
        "![Hero](docs/readme/hero.webp)\n\n"
        "## Visual Changelog\n\n"
        "<!-- visual-changelog:start -->"
    )
    suffix = (
        "<!-- visual-changelog:end -->\n\n"
        "## Install\n\n"
        "Run `./olo-installer-x86_64 --console` in a regular user account.\n"
    )
    (root / "README.md").write_text(prefix + "\n" + suffix, encoding="utf-8")

    for idx, tag in enumerate(tags, start=1):
        src_png = root / "staging" / f"{tag}.png"
        make_png(src_png, color=(30 * idx % 255, 120, 200))
        res = run_tool(
            "add",
            "--readme", str(root / "README.md"),
            "--repo-root", str(root),
            "--tag", tag,
            "--date", f"2026-12-{9 + idx:02d}",
            "--title", f"Highlight for {tag}",
            "--summary", f"This release adds feature {idx} in {tag}.",
            "--item", f"{src_png}::Feature {idx}::Concrete detail for {tag}.",
            "--prune-images",
        )
        assert res.returncode == 0, f"seed add failed for {tag}: {res.stderr}"
    return prefix, suffix


class ReadmeChangelogTests(unittest.TestCase):
    def test_real_repo_readme_passes_check(self) -> None:
        # Publishing rotates the five entries. Compare the tool's parsed
        # releases with the closing markers and check their numeric order.
        readme = (REPO_ROOT / "README.md").read_text(encoding="utf-8")
        tags = re.findall(r"^<!-- release:end (v[0-9.]+) -->$", readme, re.MULTILINE)
        self.assertEqual(len(tags), 5)
        ordered = sorted(set(tags), key=lambda tag: tuple(map(int, tag[1:].split("."))), reverse=True)
        self.assertEqual(tags, ordered)
        res = run_tool(
            "check",
            "--readme", str(REPO_ROOT / "README.md"),
            "--repo-root", str(REPO_ROOT),
            "--require-tag", tags[0],
        )
        self.assertEqual(res.returncode, 0, f"check failed:\n{res.stderr}\n{res.stdout}")
        self.assertIn("5/5 releases", res.stdout)
        self.assertIn(", ".join(tags), res.stdout)

    def test_prepend_drops_sixth_oldest_demotes_third_prunes_images_and_preserves_surrounding(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            prefix, suffix = seed_readme_repo(
                root,
                ["v2026.12.10", "v2026.12.11", "v2026.12.12", "v2026.12.13", "v2026.12.14"],
            )
            oldest_dir = root / "docs/readme/changelog/v2026.12.10"
            self.assertTrue(oldest_dir.is_dir())

            new_png = root / "staging/v2026.12.15.png"
            make_png(new_png, color=(20, 180, 90))
            res = run_tool(
                "add",
                "--readme", str(root / "README.md"),
                "--repo-root", str(root),
                "--tag", "v2026.12.15",
                "--date", "2026-12-15",
                "--title", "Window tabs and Camera updates",
                "--summary", "This release adds a new Camera timer and cleaner tab controls.",
                "--item", f"{new_png}::Camera timer::Counts down before taking a photo.",
                "--prune-images",
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertIn("dropped v2026.12.10", res.stdout)
            self.assertIn("pruned docs/readme/changelog/v2026.12.10", res.stdout)
            self.assertFalse(oldest_dir.exists())

            text = (root / "README.md").read_text(encoding="utf-8")
            # Surrounding README content outside markers is preserved byte-for-byte.
            self.assertTrue(text.startswith(prefix))
            self.assertTrue(text.endswith(suffix))

            # Newest 2 expanded, releases 3..5 collapsed in <details>, 6th gone.
            self.assertIn("### `v2026.12.15` (2026-12-15)", text)
            self.assertIn("### `v2026.12.14` (2026-12-14)", text)
            self.assertNotIn("### `v2026.12.13`", text)
            self.assertIn("<summary><strong><code>v2026.12.13</code></strong>", text)
            self.assertIn("<summary><strong><code>v2026.12.12</code></strong>", text)
            self.assertIn("<summary><strong><code>v2026.12.11</code></strong>", text)
            self.assertNotIn("v2026.12.10", text)

            chk = run_tool(
                "check",
                "--readme", str(root / "README.md"),
                "--repo-root", str(root),
                "--require-tag", "v2026.12.15",
                "--skip-git-lfs",
            )
            self.assertEqual(chk.returncode, 0, chk.stderr)

    def test_idempotent_repeat_for_same_tag_replaces_in_place_without_dropping(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            prefix, suffix = seed_readme_repo(
                root,
                ["v2026.12.10", "v2026.12.11", "v2026.12.12", "v2026.12.13", "v2026.12.14"],
            )
            old_webp = root / "docs/readme/changelog/v2026.12.14/feature-5.webp"
            self.assertTrue(old_webp.is_file())

            new_png = root / "staging/v2026.12.14-updated.png"
            make_png(new_png, color=(90, 40, 200))
            res = run_tool(
                "add",
                "--readme", str(root / "README.md"),
                "--repo-root", str(root),
                "--tag", "v2026.12.14",
                "--date", "2026-12-14",
                "--title", "Updated highlight for v2026.12.14",
                "--summary", "This release updates the overview preview layout.",
                "--item", f"{new_png}::Overview preview::Revised caption after review.",
                "--prune-images",
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertIn("replaced v2026.12.14", res.stdout)
            self.assertIn("pruned docs/readme/changelog/v2026.12.14/feature-5.webp", res.stdout)
            self.assertFalse(old_webp.exists())
            self.assertTrue((root / "docs/readme/changelog/v2026.12.14/overview-preview.webp").is_file())

            text = (root / "README.md").read_text(encoding="utf-8")
            self.assertTrue(text.startswith(prefix))
            self.assertTrue(text.endswith(suffix))
            self.assertEqual(text.count("<!-- release:end v2026.12.14 -->"), 1)
            # Oldest 5th entry was NOT dropped on idempotent repeat.
            self.assertIn("<!-- release:end v2026.12.10 -->", text)
            self.assertIn("Revised caption after review.", text)

            chk = run_tool(
                "check",
                "--readme", str(root / "README.md"),
                "--repo-root", str(root),
                "--require-tag", "v2026.12.14",
                "--skip-git-lfs",
            )
            self.assertEqual(chk.returncode, 0, chk.stderr)

            # An unreferenced file left inside an active tag folder must be rejected by check.
            leftover = root / "docs/readme/changelog/v2026.12.14/leftover.webp"
            make_webp(leftover)
            chk_orphan = run_tool(
                "check",
                "--readme", str(root / "README.md"),
                "--repo-root", str(root),
                "--skip-git-lfs",
            )
            self.assertNotEqual(chk_orphan.returncode, 0)
            self.assertIn("unreferenced changelog image", chk_orphan.stderr)
            self.assertIn("docs/readme/changelog/v2026.12.14/leftover.webp", chk_orphan.stderr)

    def test_backend_only_hotfix_and_dry_run_leave_repo_untouched(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            seed_readme_repo(
                root,
                ["v2026.12.10", "v2026.12.11", "v2026.12.12", "v2026.12.13", "v2026.12.14"],
            )
            before_bytes = (root / "README.md").read_bytes()
            notes = root / "NOTES.md"
            notes.write_text(
                "This hotfix repairs Token Pool account eligibility for child agents.\n\n"
                "## Since v2026.12.14\n\n"
                "- Fixed child eligibility.\n",
                encoding="utf-8",
            )
            dry_readme = root / "dry/README.md"
            dry_assets = root / "dry/assets"
            res = run_tool(
                "add",
                "--readme", str(root / "README.md"),
                "--repo-root", str(root),
                "--tag", "v2026.12.14.2",
                "--date", "2026-12-14",
                "--from-notes", str(notes),
                "--dry-run-out", str(dry_readme),
                "--dry-run-assets", str(dry_assets),
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertIn("0 image(s)", res.stdout)
            # Original README and oldest dir untouched in dry run.
            self.assertEqual((root / "README.md").read_bytes(), before_bytes)
            self.assertTrue((root / "docs/readme/changelog/v2026.12.10").is_dir())

            dry_text = dry_readme.read_text(encoding="utf-8")
            block = dry_text.split("<!-- release:end v2026.12.14.2 -->")[0]
            self.assertNotIn("<table>", block.split("<!-- visual-changelog:start -->")[1])

            chk = run_tool(
                "check",
                "--readme", str(dry_readme),
                "--repo-root", str(root),
                "--extra-root", str(dry_assets),
                "--require-tag", "v2026.12.14.2",
                "--skip-git-lfs",
            )
            self.assertEqual(chk.returncode, 0, chk.stderr)

    def test_check_rejects_missing_lfs_pointer_git_lfs_attr_and_stale_dir(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            subprocess.run(["git", "init", "-q", str(root)], check=True)
            subprocess.run(["git", "-C", str(root), "config", "user.email", "dana@example.test"], check=True)
            subprocess.run(["git", "-C", str(root), "config", "user.name", "Dana"], check=True)
            (root / ".gitattributes").write_text("docs/img/*.png filter=lfs diff=lfs merge=lfs -text\n", encoding="utf-8")

            seed_readme_repo(root, ["v2026.12.14"])

            # 1. Missing image fails.
            readme = root / "README.md"
            orig = readme.read_text(encoding="utf-8")
            readme.write_text(orig + "\n![Missing](docs/readme/does-not-exist.webp)\n", encoding="utf-8")
            r_missing = run_tool("check", "--readme", str(readme), "--repo-root", str(root))
            self.assertNotEqual(r_missing.returncode, 0)
            self.assertIn("does not exist", r_missing.stderr)

            # 2. LFS pointer text stored under a .webp path fails.
            ptr = root / "docs/readme/pointer.webp"
            ptr.write_text(
                "version https://git-lfs.github.com/spec/v1\n"
                "oid sha256:0000000000000000000000000000000000000000000000000000000000000000\n"
                "size 12345\n",
                encoding="utf-8",
            )
            readme.write_text(orig + "\n![Pointer](docs/readme/pointer.webp)\n", encoding="utf-8")
            r_ptr = run_tool("check", "--readme", str(readme), "--repo-root", str(root))
            self.assertNotEqual(r_ptr.returncode, 0)
            self.assertIn("Git LFS pointer", r_ptr.stderr)
            ptr.unlink()

            # 3. Valid PNG under Git-LFS-attributed path fails check.
            lfs_png = root / "docs/img/screen.png"
            make_png(lfs_png)
            readme.write_text(orig + "\n![LFS](docs/img/screen.png)\n", encoding="utf-8")
            r_lfs = run_tool("check", "--readme", str(readme), "--repo-root", str(root))
            self.assertNotEqual(r_lfs.returncode, 0)
            self.assertIn("tracked by Git LFS", r_lfs.stderr)

            # 4. Restore valid README, commit, verify --rev HEAD passes, then add stale dir and verify failure.
            readme.write_text(orig, encoding="utf-8")
            subprocess.run(["git", "-C", str(root), "add", ".gitattributes", "README.md", "docs/readme"], check=True)
            subprocess.run(["git", "-C", str(root), "commit", "-q", "-m", "Valid README"], check=True)
            r_rev_ok = run_tool("check", "--repo-root", str(root), "--rev", "HEAD")
            self.assertEqual(r_rev_ok.returncode, 0, r_rev_ok.stderr)

            make_webp(root / "docs/readme/changelog/v2026.12.01/old.webp")
            make_webp(root / "docs/readme/changelog/v2026.12.14/extra.webp")
            subprocess.run(
                [
                    "git", "-C", str(root), "add",
                    "docs/readme/changelog/v2026.12.01/old.webp",
                    "docs/readme/changelog/v2026.12.14/extra.webp",
                ],
                check=True,
            )
            subprocess.run(["git", "-C", str(root), "commit", "-q", "-m", "Add stale dir and orphan file"], check=True)
            r_stale = run_tool("check", "--repo-root", str(root), "--rev", "HEAD")
            self.assertNotEqual(r_stale.returncode, 0)
            self.assertIn("stale changelog image directory", r_stale.stderr)
            self.assertIn("unreferenced changelog image", r_stale.stderr)
            self.assertIn("docs/readme/changelog/v2026.12.14/extra.webp", r_stale.stderr)

    def test_check_enforces_humanizer_rules_and_exempts_code_and_urls(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            seed_readme_repo(root, ["v2026.12.14"])
            readme = root / "README.md"
            orig = readme.read_text(encoding="utf-8")

            # Code blocks, inline flags, and URLs with -- must pass.
            with_code = (
                orig
                + "\nRun `olo-installer --console` or see https://example.test/a--b.\n\n"
                + "```sh\n# code comment — allowed inside fence -- yes\n```\n"
            )
            readme.write_text(with_code, encoding="utf-8")
            ok = run_tool("check", "--readme", str(readme), "--repo-root", str(root), "--skip-git-lfs")
            self.assertEqual(ok.returncode, 0, ok.stderr)

            bad_cases = [
                ("em dash", orig + "\nOlo runs fast \u2014 everywhere.\n", "em dash"),
                ("en dash", orig + "\nPages 1 \u2013 5 cover windowing.\n", "en dash"),
                ("spaced double hyphen", orig + "\nOlo runs fast -- everywhere.\n", "spaced double hyphen"),
                ("hidden char", orig + "\nHidden\u200bspace here.\n", "hidden or control character"),
                ("banned word", orig + "\nThis seamless design works well.\n", "banned stock word"),
                ("banned unified", orig + "\nMail shows a unified inbox.\n", "banned stock word"),
                ("banned phrase", orig + "\nThis is not just a desktop.\n", "banned phrase"),
                (
                    "em dash in metadata title",
                    orig.replace('"Highlight for v2026.12.14"', '"Fast \u2014 clean"'),
                    "em dash",
                ),
            ]
            for name, content, expected in bad_cases:
                with self.subTest(case=name):
                    readme.write_text(content, encoding="utf-8")
                    res = run_tool("check", "--readme", str(readme), "--repo-root", str(root), "--skip-git-lfs")
                    self.assertNotEqual(res.returncode, 0, f"{name} unexpectedly passed")
                    self.assertIn(expected, res.stderr)

    def test_release_notes_check_preserves_existing_contract_and_rejects_dashes(self) -> None:
        # All 11 cases from crates/release/src/lib.rs must keep their exact accept/reject outcomes.
        existing_cases = [
            (
                "valid_two_sentences",
                "This release adds a new clock widget to Deskbar and fixes scrolling in Tracker. "
                "Update Armada hosts from the app after installing.\n\n## Since v2026.12.01\n\n- Fixed scrolling.\n",
                True,
            ),
            (
                "valid_abbrevs",
                "This release supports e.g. Fedora 44 and i.e. Wayland sessions.\n\n## Details\n",
                True,
            ),
            ("missing_heading_first", "## Since v2026.12.01\n\nThis release fixes a bug.\n", False),
            ("missing_list_first", "- Fixed a bug.\n\n## Since v2026.12.01\n", False),
            ("missing_thematic_break", "---\n\nThis release fixes a bug.\n", False),
            ("missing_setext", "Title\n=====\n\nThis release fixes a bug.\n", False),
            ("missing_fence", "```sh\necho hi\n```\n", False),
            ("too_many_sentences", "One. Two. Three. Four.\n\n## Since v2026.12.01\n", False),
            ("hidden_zwsp", "This release\u200b fixes a bug.\n\n## Since v2026.12.01\n", False),
            ("hidden_bidi", "This release\u202e fixes a bug.\n\n## Since v2026.12.01\n", False),
            ("hidden_ctrl", "This release\x07 fixes a bug.\n\n## Since v2026.12.01\n", False),
            # New humanizer dash checks:
            ("valid_inline_flag_dash", "Run `oa pin source TREE NAME --every 60 -- cmd`.\n\n## Details\n", True),
            ("reject_em_dash", "This release fixes scrolling \u2014 everywhere.\n\n## Details\n", False),
            ("reject_en_dash", "This release updates pages 1 \u2013 3.\n\n## Details\n", False),
            ("reject_spaced_double_hyphen", "This release fixes scrolling -- everywhere.\n\n## Details\n", False),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            for name, body, expect_ok in existing_cases:
                with self.subTest(case=name):
                    p = Path(tmp) / f"{name}.md"
                    p.write_text(body, encoding="utf-8")
                    res = subprocess.run([PYTHON, "-I", str(NOTES_CHECK), str(p)], capture_output=True, text=True)
                    if expect_ok:
                        self.assertEqual(res.returncode, 0, f"{name} failed: {res.stderr}")
                    else:
                        self.assertNotEqual(res.returncode, 0, f"{name} unexpectedly passed")

    def test_publish_release_preflight_blocks_broken_readme_and_choose_only_works(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tools_dir = root / "tools"
            tools_dir.mkdir()
            for src in (PUBLISH, NOTES_CHECK, TOOL):
                dst = tools_dir / src.name
                shutil.copy2(src, dst)
                dst.chmod(dst.stat().st_mode | stat.S_IXUSR)

            # Minimal Dockerfile so --choose-only can read FROM.
            (tools_dir / "release-image").mkdir()
            (tools_dir / "release-image/Dockerfile").write_text("FROM example/test:1\n", encoding="utf-8")

            # Deliberately broken README (em dash + missing changelog markers).
            (root / "README.md").write_text("# Broken \u2014 README\n", encoding="utf-8")
            notes = root / "NOTES.md"
            notes.write_text("This release fixes a bug.\n\n## Details\n", encoding="utf-8")

            # 1. Normal invocation must fail immediately at preflight on broken README.
            res = subprocess.run(
                ["bash", str(tools_dir / "publish-release.sh"), str(notes)],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("readme-changelog:", res.stderr)

            # 2. --choose-only must still bypass notes/README preflight cleanly.
            res_choose = subprocess.run(
                ["bash", str(tools_dir / "publish-release.sh"), "--choose-only"],
                env={**os.environ, "OLO_RELEASE_MACHINE": "1"},
                capture_output=True,
                text=True,
            )
            self.assertEqual(res_choose.returncode, 0, res_choose.stderr)
            self.assertIn("publish-release: chosen:", res_choose.stdout)

    def test_from_journal_skips_before_shots_and_converts_real_entries(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            subprocess.run(["git", "init", "-q", str(root)], check=True)
            subprocess.run(["git", "-C", str(root), "config", "user.email", "dana@example.test"], check=True)
            subprocess.run(["git", "-C", str(root), "config", "user.name", "Dana"], check=True)

            seed_readme_repo(root, ["v2026.12.14"])
            subprocess.run(["git", "-C", str(root), "add", "README.md", "docs/readme"], check=True)
            subprocess.run(["git", "-C", str(root), "commit", "-q", "-m", "Base release"], check=True)
            subprocess.run(["git", "-C", str(root), "tag", "v2026.12.14"], check=True)

            # Commit two journal entries: one "before" shot and one real after shot.
            make_png(root / "docs/journal/2026-12-15/100000-before-the-fix.png", color=(180, 40, 40))
            make_png(root / "docs/journal/2026-12-15/100001-cleaner-tab-strip.png", color=(40, 160, 80))
            entries_json = (
                '[\n'
                '  {"time": "2026-12-15T10:00:00+00:00", "title": "Tab strip before the fix", '
                '"caption": "Old spacing before fix.", "image": "2026-12-15/100000-before-the-fix.png"},\n'
                '  {"time": "2026-12-15T10:00:01+00:00", "title": "Cleaner tab strip", '
                '"caption": "Window tabs share space evenly.", "image": "2026-12-15/100001-cleaner-tab-strip.png"}\n'
                ']\n'
            )
            (root / "docs/journal/entries.json").write_text(entries_json, encoding="utf-8")
            subprocess.run(["git", "-C", str(root), "add", "docs/journal"], check=True)
            subprocess.run(["git", "-C", str(root), "commit", "-q", "-m", "Add journal shots"], check=True)

            res = run_tool(
                "add",
                "--readme", str(root / "README.md"),
                "--repo-root", str(root),
                "--tag", "v2026.12.15",
                "--date", "2026-12-15",
                "--summary", "This release improves window tab spacing across scales.",
                "--from-journal", "v2026.12.14..HEAD",
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertIn("1 image(s)", res.stdout)
            text = (root / "README.md").read_text(encoding="utf-8")
            self.assertIn("cleaner-tab-strip.webp", text)
            self.assertNotIn("before-the-fix", text)

            chk = run_tool(
                "check",
                "--readme", str(root / "README.md"),
                "--repo-root", str(root),
                "--require-tag", "v2026.12.15",
            )
            self.assertEqual(chk.returncode, 0, chk.stderr)

    def test_unsmudged_lfs_pointer_input_reports_git_lfs_pull(self) -> None:
        lfs_pointer = (
            "version https://git-lfs.github.com/spec/v1\n"
            "oid sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n"
            "size 54321\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            subprocess.run(["git", "init", "-q", str(root)], check=True)
            subprocess.run(["git", "-C", str(root), "config", "user.email", "dana@example.test"], check=True)
            subprocess.run(["git", "-C", str(root), "config", "user.name", "Dana"], check=True)

            seed_readme_repo(root, ["v2026.12.14"])
            subprocess.run(["git", "-C", str(root), "add", "README.md", "docs/readme"], check=True)
            subprocess.run(["git", "-C", str(root), "commit", "-q", "-m", "Base release"], check=True)
            subprocess.run(["git", "-C", str(root), "tag", "v2026.12.14"], check=True)

            # 1. Explicit --item with unsmudged LFS pointer fails with git lfs pull guidance.
            ptr_png = root / "staging/unsmudged.png"
            ptr_png.parent.mkdir(parents=True, exist_ok=True)
            ptr_png.write_text(lfs_pointer, encoding="utf-8")
            res_item = run_tool(
                "add",
                "--readme", str(root / "README.md"),
                "--repo-root", str(root),
                "--tag", "v2026.12.15",
                "--date", "2026-12-15",
                "--summary", "This release updates window tabs.",
                "--item", f"{ptr_png}::Tabs::Tab layout update.",
            )
            self.assertNotEqual(res_item.returncode, 0)
            self.assertIn("git lfs pull", res_item.stderr)
            self.assertNotIn("cannot identify image file", res_item.stderr)

            # 2. --from-journal with unsmudged LFS pointer fails cleanly with git lfs pull guidance.
            j_png = root / "docs/journal/2026-12-15/100002-tabs.png"
            j_png.parent.mkdir(parents=True, exist_ok=True)
            j_png.write_text(lfs_pointer, encoding="utf-8")
            (root / "docs/journal/entries.json").write_text(
                '[{"time": "2026-12-15T10:00:02+00:00", "title": "Tabs", '
                '"caption": "Updated tab spacing.", "image": "2026-12-15/100002-tabs.png"}]\n',
                encoding="utf-8",
            )
            subprocess.run(["git", "-C", str(root), "add", "docs/journal"], check=True)
            subprocess.run(["git", "-C", str(root), "commit", "-q", "-m", "Add unsmudged pointer"], check=True)

            res_journal = run_tool(
                "add",
                "--readme", str(root / "README.md"),
                "--repo-root", str(root),
                "--tag", "v2026.12.15",
                "--date", "2026-12-15",
                "--summary", "This release updates window tabs.",
                "--from-journal", "v2026.12.14..HEAD",
            )
            self.assertNotEqual(res_journal.returncode, 0)
            self.assertIn("git lfs pull", res_journal.stderr)
            self.assertNotIn("cannot identify image file", res_journal.stderr)


if __name__ == "__main__":
    unittest.main()
