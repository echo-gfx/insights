"""Offline checks for the contributor workflow, run by scripts/verify.py infra."""

import json
import os
import re
import subprocess
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
from unittest.mock import patch
from urllib.parse import unquote, urlsplit

if __package__:
    from . import verify
else:
    import verify


class GitChanges(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        # A calling Git hook may export its own index, worktree and repository.
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
        isolated = patch.dict(os.environ, env, clear=True)
        isolated.start()
        self.addCleanup(isolated.stop)
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "Local test")
        self.git("config", "user.email", "test@example.invalid")
        self.write(".gitignore", "/target/\n")
        self.write("README.md")
        self.write("crates/insights-gui/button.rs")
        self.commit()

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.root, check=True, stdout=subprocess.PIPE)

    def write(self, path, text="fixture\n"):
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text, encoding="utf-8")

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-qm", "test fixture")

    def test_branch_index_worktree_and_untracked_paths(self):
        self.git("switch", "-qc", "feature")
        self.write("crates/insights-query/flow.rs")
        self.commit()
        self.git("switch", "-q", "main")
        self.write("unrelated.rs")
        self.commit()
        self.git("switch", "-q", "feature")
        self.git("mv", "crates/insights-gui/button.rs", "ui.md")
        (self.root / "README.md").unlink()
        self.write("fixtures/tutorial/帧 12.json")
        self.write("target/ignored")
        _, paths = verify.changed_paths(self.root, None)
        self.assertEqual(
            paths,
            {
                "crates/insights-query/flow.rs",
                "crates/insights-gui/button.rs",
                "ui.md",
                "README.md",
                "fixtures/tutorial/帧 12.json",
            },
        )
        _, local = verify.changed_paths(self.root, "HEAD")
        self.assertEqual(local, paths - {"crates/insights-query/flow.rs"})

    def test_clean_tree_and_base_resolution(self):
        with patch.object(verify, "ROOT", self.root), patch.object(verify, "verify") as run:
            with redirect_stdout(StringIO()):
                self.assertEqual(verify.main([]), 0)
            run.assert_not_called()
        self.git("branch", "-m", "topic")
        with self.assertRaisesRegex(ValueError, "--base"):
            verify.changed_paths(self.root, None)
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")
        base, paths = verify.changed_paths(self.root, None)
        self.assertIn("origin/main", base)
        self.assertEqual(paths, set())
        with self.assertRaisesRegex(ValueError, "--base"):
            verify.changed_paths(self.root, "missing")

    def test_local_reversal_does_not_hide_committed_rename(self):
        self.git("switch", "-qc", "feature")
        self.git("mv", "crates/insights-gui/button.rs", "button.md")
        self.commit()
        self.git("mv", "button.md", "crates/insights-gui/button.rs")
        with (
            patch.object(verify, "ROOT", self.root),
            patch.object(verify, "verify") as run,
            redirect_stdout(StringIO()),
        ):
            self.assertEqual(verify.main(["--dry-run"]), 0)
            run.assert_called_once_with({"gui", "infra"}, True)

    def test_unrelated_histories(self):
        self.git("switch", "-q", "--orphan", "unrelated")
        self.write("app.rs")
        self.commit()
        with self.assertRaisesRegex(ValueError, "merge base"):
            verify.changed_paths(self.root, "main")


class Routing(unittest.TestCase):
    def test_scopes(self):
        cases = {
            "docs/plans/example.md": {"infra"},
            ".agents/skills/insights-plan/SKILL.md": {"infra"},
            "scripts/verify.py": {"infra"},
            "docs/images/pass.en.png": {"infra"},
            "crates/insights-cli/assets/report.js": {"cli"},
            "crates/insights-gui/src/session.rs": {"gui"},
            "themes/echo.json": {"gui"},
            "crates/insights-i18n/locales/en.json": {"cli", "gui"},
            "crates/insights-query/src/flows.rs": {"data"},
            "crates/insights-tracy/ffi/tracy_bridge.cpp": {"data"},
            "crates/insights-rgp/build.rs": {"data"},
            "fixtures/tutorial/base.json": {"data"},
            "crates/insights-ingest/src/rdc.rs": {"data", "replay"},
            "crates/insights-rdc/src/worker.py": {"replay"},
            "crates/insights-tools/assets/locate.py": {"replay"},
            "scripts/check-replay.py": {"replay"},
        }
        for path, expected in cases.items():
            with self.subTest(path=path):
                self.assertEqual(verify.suites_for(path), expected)
        for path in (
            "Cargo.lock",
            "crates/insights-gui/Cargo.toml",
            ".github/workflows/ci.yml",
            "crates/insights-model/src/lib.rs",
            "crates/insights-tools/src/cache.rs",
            "new-code.rs",
        ):
            with self.subTest(path=path), redirect_stdout(StringIO()):
                self.assertEqual(verify.select_suites({"README.md", path}), {"full"})

    def test_combined_checks_keep_headless_separate(self):
        paths = {"README.md", "crates/insights-i18n/src/lib.rs", "fixtures/frames.csv"}
        with patch.object(subprocess, "run") as run, redirect_stdout(StringIO()):
            verify.verify(verify.select_suites(paths), dry_run=False)
        commands = [call.args[0] for call in run.call_args_list]
        self.assertEqual(len(commands), 4)
        infra, fmt, packages, headless = commands
        self.assertIn("scripts.test_verify", infra)
        self.assertIn("--check", fmt)
        self.assertIn("insights-query", packages)
        self.assertIn("insights-gui", packages)
        self.assertEqual(packages.count("insights-i18n"), 1)
        self.assertIn("--all-features", packages)
        self.assertEqual(
            headless, ("cargo", "test", "--locked", "-p", "insights-cli", "--no-default-features")
        )

    def test_replay_uses_cargo_artifact(self):
        binary = "custom target/debug/insights.exe"
        messages = [
            {"reason": "build-script-executed"},
            {"reason": "compiler-artifact", "target": {"name": "insights"}, "executable": binary},
        ]
        with patch.object(subprocess, "run") as run, redirect_stdout(StringIO()):
            run.return_value.stdout = b"\n".join(json.dumps(m).encode() for m in messages)
            verify.verify({"replay"}, dry_run=False)
        self.assertEqual(run.call_args.args[0][1:], ("scripts/check-replay.py", binary))
        with self.assertRaisesRegex(ValueError, "executable"):
            verify.executable_from_build(b'{"reason":"build-finished"}\n')

    def test_dry_run_and_explicit_suites_do_not_need_history(self):
        with patch.object(subprocess, "run") as run:
            for suite in verify.SUITES:
                with self.subTest(suite=suite), redirect_stdout(StringIO()) as output:
                    self.assertEqual(verify.main([suite, "--dry-run"]), 0)
                    self.assertEqual("+ cargo " in output.getvalue(), suite != "infra")
                    self.assertNotIn("check-captures", output.getvalue())
            run.assert_not_called()

    def test_full_includes_lint_workspace_headless_and_replay(self):
        with redirect_stdout(StringIO()) as output:
            self.assertEqual(verify.main(["full", "--dry-run"]), 0)
        preview = output.getvalue()
        self.assertIn("scripts.test_verify", preview)
        self.assertIn("cargo clippy --locked --workspace --all-targets --all-features", preview)
        self.assertIn("cargo test --locked --workspace --all-features", preview)
        self.assertIn("cargo test --locked -p insights-cli --no-default-features", preview)
        self.assertIn("scripts/check-replay.py", preview)

    def test_first_failure_stops_and_returns_nonzero(self):
        with (
            patch.object(subprocess, "run") as run,
            redirect_stdout(StringIO()),
            redirect_stderr(StringIO()),
        ):
            run.side_effect = subprocess.CalledProcessError(1, ["cargo", "fmt"])
            self.assertNotEqual(verify.main(["cli"]), 0)
            run.assert_called_once()


class RepositoryGuidance(unittest.TestCase):
    def test_skill_metadata(self):
        directory = verify.ROOT / ".agents/skills"
        skills = {path.parent.name: path for path in directory.glob("*/SKILL.md")}
        self.assertLessEqual({"insights-plan", "insights-verify", "insights-review"}, skills.keys())
        for name, path in skills.items():
            with self.subTest(skill=name):
                text = path.read_text(encoding="utf-8")
                self.assertTrue(text.startswith("---\n"), "missing opening YAML delimiter")
                header, delimiter, body = text[4:].partition("\n---\n")
                self.assertTrue(delimiter, "missing closing YAML delimiter")
                self.assertRegex(name, r"^[a-z0-9]+(?:-[a-z0-9]+)*$")
                self.assertLessEqual(len(name), 64)
                self.assertIn(f"name: {name}", header.splitlines())
                descriptions = re.findall(r"(?m)^description: (.*)$", header)
                self.assertEqual(len(descriptions), 1)
                self.assertTrue(descriptions[0].strip(" '\""), "empty skill description")
                self.assertLessEqual(len(descriptions[0]), 1024)
                self.assertTrue(body.strip())

    def test_local_markdown_links(self):
        root = verify.ROOT
        files = list(root.glob("*.md"))
        for directory in ("docs", ".agents", ".github"):
            files.extend((root / directory).rglob("*.md"))
        for source in files:
            text = source.read_text(encoding="utf-8")
            for link in re.findall(r"\]\(([^)\s]+)\)", text):
                url = urlsplit(link)
                if url.scheme or url.netloc:
                    continue
                with self.subTest(source=source.relative_to(root), link=link):
                    target = (source.parent / unquote(url.path)).resolve() if url.path else source
                    self.assertTrue(target.is_relative_to(root) and target.exists(), target)
                    if url.fragment and target.suffix == ".md":
                        headings = re.findall(
                            r"(?m)^#{1,6} (.+)$", target.read_text(encoding="utf-8")
                        )
                        anchors = {
                            re.sub(r"[^\w -]", "", h.lower()).replace(" ", "-") for h in headings
                        }
                        self.assertIn(unquote(url.fragment), anchors)


if __name__ == "__main__":
    unittest.main()
