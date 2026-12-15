#!/usr/bin/env -S python -u
"""
Replay the commits of a project, to check that a run of unref with its cache finds what a run without it does.

Run with `uv run scripts/replay.py REPOSITORY REF COUNT --work-dir DIRECTORY`. It clones the repository, a URL or a
path, into the directory, and checks out the last COUNT commits that lead to REF on its first parent history, from
the oldest to the newest, as a pull would bring them. After each checkout it runs unref with its cache, which is
kept out of the clone, and with `--no-cache`, and compares their findings and exit codes. The commit before the
first one fills the cache. At a commit without a `pyproject.toml` at the root of the clone, unref is given an empty
configuration in the directory, so that its project root is the clone and not a directory above it.

It prints, for each way that the cache was taken, the number of runs and their median and 90th percentile time,
and the median time without the cache. The two outputs of each commit where the runs differ are saved under
`mismatches` in the directory, and the script then fails.

- `--binary FILE` runs another binary than `target/release/unref`.
- `--python DIRECTORY` runs unref with the packages of a virtual environment, rather than with none.
- `--wait` waits after each run with the cache for long enough that it trusts the files that the next checkout
  leaves alone, which it does not for files changed within 2 seconds of when it was written.
"""

import math
import os
import shutil
import statistics
import sys
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Annotated

import shpyx
import typer

_ROOT = Path(__file__).resolve().parent.parent
# The cache trusts no stamp of a file from the last 2 seconds before it was written.
_RACY_SECONDS = 2.1

app = typer.Typer(add_completion=False)


@dataclass(frozen=True)
class _Step:
    sha: str
    path: str
    warm: float
    cold: float
    matched: bool


def _git(arguments: list[str], clone: Path) -> str:
    return shpyx.run(["git", *arguments], exec_dir=clone).stdout.strip()


def _clone(repository: str, clone: Path) -> None:
    """Clone a repository with its history and no blobs, which a checkout fetches, unless it is already cloned."""
    if clone.exists():
        return
    source = str(Path(repository).resolve()) if Path(repository).exists() else repository
    shpyx.run(["git", "clone", "--quiet", "--no-checkout", "--filter=blob:none", source, clone])


def _run(binary: Path, clone: Path, options: list[str]) -> tuple[shpyx.ShellCmdResult, float]:
    start = time.perf_counter()
    result = shpyx.run([binary, *options], exec_dir=clone, verify_return_code=False)
    return result, time.perf_counter() - start


def _cache_path(stderr: str) -> str:
    """The way that a run took its cache, which `--timings` prints."""
    for line in stderr.splitlines():
        if line.startswith("cache: "):
            return line.removeprefix("cache: ")
    return "none"


def _save(mismatches: Path, sha: str, warm: shpyx.ShellCmdResult, cold: shpyx.ShellCmdResult) -> None:
    directory = mismatches / sha
    directory.mkdir(parents=True, exist_ok=True)
    for name, result in (("warm", warm), ("cold", cold)):
        (directory / f"{name}.stdout").write_text(result.stdout)
        (directory / f"{name}.stderr").write_text(result.stderr)
        (directory / f"{name}.code").write_text(f"{result.return_code}\n")


def _percentile(values: list[float], fraction: float) -> float:
    ordered = sorted(values)
    return ordered[max(0, math.ceil(fraction * len(ordered)) - 1)]


def _summary(steps: list[_Step]) -> str:
    lines = [
        "| Path | Runs | Median warm | p90 warm |",
        "| --- | ---: | ---: | ---: |",
    ]
    for path in ("unchanged", "positions only", "partial", "cold", "none"):
        times = [step.warm for step in steps if step.path == path]
        if times:
            median, p90 = statistics.median(times), _percentile(times, 0.9)
            lines.append(f"| {path} | {len(times)} | {median:.3f}s | {p90:.3f}s |")
    mismatched = sum(not step.matched for step in steps)
    lines += [
        "",
        f"Median time without the cache: {statistics.median(step.cold for step in steps):.3f}s.",
        f"Mismatches: {mismatched} of {len(steps)} commits.",
    ]
    return "\n".join(lines)


@app.command()
def replay(
    repository: Annotated[str, typer.Argument(help="The URL or path of the repository.")],
    ref: Annotated[str, typer.Argument(help="The newest commit to replay.")],
    count: Annotated[int, typer.Argument(min=1, help="The number of commits to replay.")],
    *,
    work_dir: Annotated[Path, typer.Option(help="The directory of the clone, the cache and the mismatches.")],
    binary: Annotated[Path, typer.Option(exists=True, dir_okay=False)] = _ROOT / "target" / "release" / "unref",
    python: Annotated[Path | None, typer.Option(help="A virtual environment whose packages unref reads.")] = None,
    wait: Annotated[bool, typer.Option(help="Wait after each run until the cache trusts the files.")] = False,
) -> None:
    """Replay the commits of a project, comparing runs of unref with and without its cache."""
    binary = binary.resolve()
    work_dir = work_dir.resolve()
    work_dir.mkdir(parents=True, exist_ok=True)
    if python is not None:
        os.environ["VIRTUAL_ENV"] = str(python.resolve())
    clone = work_dir / "clone"
    _clone(repository, clone)
    cache = work_dir / "cache"
    shutil.rmtree(cache, ignore_errors=True)
    mismatches = work_dir / "mismatches"
    shutil.rmtree(mismatches, ignore_errors=True)

    _git(["fetch", "--quiet", "origin", ref], clone)
    target = _git(["rev-parse", "--verify", "FETCH_HEAD^{commit}"], clone)
    commits = _git(["rev-list", "--first-parent", f"--max-count={count + 1}", target], clone).split()[::-1]
    # unref takes the directory of the closest `pyproject.toml` as the project root, which could be above the clone.
    empty_config = work_dir / "unref.toml"
    empty_config.write_text("")

    steps = []
    for index, sha in enumerate(commits):
        _git(["checkout", "--quiet", "--force", sha], clone)
        config = [] if (clone / "pyproject.toml").is_file() else ["--config", str(empty_config)]
        warm, warm_time = _run(binary, clone, [*config, "--cache-dir", str(cache), "--timings"])
        if wait:
            time.sleep(_RACY_SECONDS)
        if index == 0:
            print(f"Filled the cache at {sha[:10]} in {warm_time:.3f}s")
            continue
        cold, cold_time = _run(binary, clone, [*config, "--no-cache"])
        matched = (warm.stdout, warm.return_code) == (cold.stdout, cold.return_code)
        step = _Step(sha, _cache_path(warm.stderr), warm_time, cold_time, matched)
        steps.append(step)
        status = "ok" if matched else "MISMATCH"
        print(f"[{index}/{len(commits) - 1}] {sha[:10]} {step.path}: {warm_time:.3f}s, cold {cold_time:.3f}s, {status}")
        if not matched:
            _save(mismatches, sha, warm, cold)

    print()
    print(_summary(steps))
    if not all(step.matched for step in steps):
        print(f"The outputs of the mismatches are in {mismatches}")
        raise typer.Exit(1)


if __name__ == "__main__":
    # unref reads the packages of the active environment, or else of the Python on the `PATH`, which are
    # the ones of this script.
    os.environ.pop("VIRTUAL_ENV", None)
    os.environ.pop("CONDA_PREFIX", None)
    own = Path(sys.executable).parent
    os.environ["PATH"] = os.pathsep.join(
        directory for directory in os.environ.get("PATH", "").split(os.pathsep) if Path(directory) != own
    )
    app()
