"""Select and run local Echo Insights checks. Requires Python 3.10+."""

import argparse
import json
import os
import shlex
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SUITES = ("infra", "cli", "gui", "data", "replay", "full")


def changed_paths(root: Path, base: str | None) -> tuple[str, set[str]]:
    """Compare commits separately so local reversions cannot hide branch changes."""

    def git(*args):
        return subprocess.check_output(["git", "--no-optional-locks", *args], cwd=root)

    refs = (base,) if base is not None else ("refs/heads/main", "refs/remotes/origin/main")
    for ref in refs:
        try:
            commit = git(
                "rev-parse", "--verify", "--quiet", "--end-of-options", f"{ref}^{{commit}}"
            )
            break
        except subprocess.CalledProcessError:
            continue
    else:
        raise ValueError(
            f"Cannot resolve {base or 'main or origin/main'}. "
            "Pass --base REF or select a suite such as full."
        )

    try:
        common = git("merge-base", "HEAD", commit.strip().decode()).strip().decode()
    except subprocess.CalledProcessError as error:
        raise ValueError(
            f"No merge base with {ref}. Check the history, pass --base HEAD "
            "for local edits only, or select full."
        ) from error

    # A rename can affect two suites. Read both paths as a deletion and an addition.
    branch = git("diff", "--name-only", "--no-renames", "-z", common, "HEAD", "--")
    local = git("status", "--porcelain=v1", "--no-renames", "--untracked-files=all", "-z")
    paths = {os.fsdecode(p) for p in branch.split(b"\0") if p}
    paths.update(os.fsdecode(p[3:]) for p in local.split(b"\0") if p)
    return f"{ref} (merge base {common[:12]})", paths


def suites_for(path: str) -> set[str]:
    if path.endswith(".md") or path in {"scripts/verify.py", "scripts/test_verify.py"}:
        return {"infra"}
    if path.startswith("docs/") and path.endswith((".png", ".jpg", ".svg", ".webp")):
        return {"infra"}
    if path.rsplit("/", 1)[-1] in {"Cargo.toml", "Cargo.lock"}:
        return {"full"}
    if path in {"scripts/check-replay.py", "crates/insights-tools/assets/locate.py"}:
        return {"replay"}
    if path == "crates/insights-ingest/src/rdc.rs":
        return {"data", "replay"}
    if path.startswith("crates/insights-i18n/"):
        return {"cli", "gui"}
    if path.startswith("crates/insights-cli/"):
        return {"cli"}
    if path.startswith(("crates/insights-gui/", "themes/")):
        return {"gui"}
    if path.startswith("crates/insights-rdc/"):
        return {"replay"}
    if path.startswith(
        (
            "fixtures/",
            "crates/insights-ingest/",
            "crates/insights-query/",
            "crates/insights-tracy/",
            "crates/insights-rgp/",
        )
    ):
        return {"data"}
    # Shared model, tools, dependencies, CI and unfamiliar paths need broad coverage.
    return {"full"}


def select_suites(paths: set[str]) -> set[str]:
    selected = set()
    for path in sorted(paths):
        suites = suites_for(path)
        print(f"  {path!r} -> {', '.join(sorted(suites))}")
        selected.update(suites)
    return {"full"} if "full" in selected else selected


def executable_from_build(output: bytes) -> str:
    # Cargo reports the actual binary even with a custom target directory or triple.
    for line in output.splitlines():
        message = json.loads(line)
        if (
            message["reason"] == "compiler-artifact"
            and message["target"]["name"] == "insights"
            and message["executable"]
        ):
            return message["executable"]
    raise ValueError("Cargo did not report the insights executable for the replay check.")


def verify(suites: set[str], dry_run: bool) -> None:
    def run(*command, capture=False):
        display = subprocess.list2cmdline(command) if os.name == "nt" else shlex.join(command)
        print(f"+ {display}", flush=True)
        if not dry_run:
            return subprocess.run(
                command, cwd=ROOT, check=True, stdout=subprocess.PIPE if capture else None
            ).stdout

    full = "full" in suites
    if full or "infra" in suites:
        run(sys.executable, "-m", "unittest", "scripts.test_verify")
    if suites == {"infra"}:
        return

    run("cargo", "fmt", "--all", "--", "--check")
    if full:
        run(
            "cargo",
            "clippy",
            "--locked",
            "--workspace",
            "--all-targets",
            "--all-features",
            "--",
            "-D",
            "warnings",
        )
        run("cargo", "test", "--locked", "--workspace", "--all-features")
    else:
        packages = set()
        if suites & {"cli", "gui"}:
            packages.add("i18n")
        if "gui" in suites:
            packages.add("gui")
        if "data" in suites:
            packages.update(("ingest", "query", "tracy", "rgp"))
        if "replay" in suites:
            packages.update(("rdc", "tools"))
        flags = [arg for name in sorted(packages) for arg in ("-p", f"insights-{name}")]
        run("cargo", "test", "--locked", "--all-features", *flags)

    # Keep this invocation separate from any build enabling the optional GUI.
    headless = ("--locked", "-p", "insights-cli", "--no-default-features")
    if full or suites & {"cli", "data"}:
        run("cargo", "test", *headless)
    if full or "replay" in suites:
        output = run(
            "cargo", "build", *headless, "--message-format=json-render-diagnostics", capture=True
        )
        binary = "<insights-binary>" if dry_run else executable_from_build(output)
        run(sys.executable, "scripts/check-replay.py", binary)


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog="Use --base HEAD for local edits only. See docs/validation.md for suite coverage.",
    )
    parser.add_argument(
        "suite",
        nargs="?",
        choices=("auto", *SUITES),
        default="auto",
        help="default: auto, using branch and working tree changes",
    )
    parser.add_argument(
        "--base", metavar="REF", help="base for auto (default: main, then origin/main)"
    )
    parser.add_argument("--dry-run", action="store_true", help="print selection and commands only")
    args = parser.parse_args(argv)
    if args.suite != "auto" and args.base is not None:
        parser.error("--base applies only to auto")
    try:
        if args.suite == "auto":
            base, paths = changed_paths(ROOT, args.base)
            print(f"Changes since {base} and local edits")
            suites = select_suites(paths)
            if not suites:
                print("No changes detected. No checks ran. Select a suite to verify explicitly.")
                return 0
        else:
            suites = {args.suite}
        print("Selected suites: " + ", ".join(sorted(suites)))
        verify(suites, args.dry_run)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"Verification failed: {error}", file=sys.stderr)
        if isinstance(error, FileNotFoundError) or (
            isinstance(error, subprocess.CalledProcessError) and error.cmd[0] == "cargo"
        ):
            print("See CONTRIBUTING.md for build prerequisites and setup.", file=sys.stderr)
            if sys.platform.startswith("linux"):
                print("On Linux, try nix develop --no-write-lock-file.", file=sys.stderr)
        return 1
    print("Dry run only. No checks ran." if args.dry_run else "Selected checks passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
