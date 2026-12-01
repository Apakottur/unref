#!/usr/bin/env python
"""
Compare two unref binaries on open source projects: their findings, as mypy_primer does for mypy, and the
instructions, memory and time that they take, as Ruff does for ty.

Run with `uv run scripts/compare.py BASE HEAD`. It clones the latest commit of each project, runs both binaries on it
with its own configuration, if any, and prints a Markdown report of what HEAD changes. The CI writes this report in
the description of each PR. The script fails when HEAD goes over a limit.

- `--report FILE` also writes the report to a file.
- `--project NAME` compares on that project only, and can be given more than once.
- `--cache DIRECTORY` keeps the clones in a directory, and uses the ones that it already holds.

The instructions are counted by Valgrind, and are skipped when it is not installed.
"""

import math
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path
from typing import Annotated

import shpyx
import typer

# The projects that unref runs on, each with the tag to clone, or `None` for the latest commit.
_PROJECTS: dict[str, tuple[str, str | None]] = {
    "black": ("https://github.com/psf/black", None),
    "cpython": ("https://github.com/python/cpython", "v3.15.0"),
    "django": ("https://github.com/django/django", None),
    "fastapi": ("https://github.com/fastapi/fastapi", None),
    "flask": ("https://github.com/pallets/flask", None),
    "freqtrade": ("https://github.com/freqtrade/freqtrade", None),
    "full-stack-fastapi-template": ("https://github.com/fastapi/full-stack-fastapi-template", None),
    "mealie": ("https://github.com/mealie-recipes/mealie", None),
    "openlibrary": ("https://github.com/internetarchive/openlibrary", None),
    "prefect": ("https://github.com/PrefectHQ/prefect", None),
    "pydantic": ("https://github.com/pydantic/pydantic", None),
    "pytest": ("https://github.com/pytest-dev/pytest", None),
    "rich": ("https://github.com/Textualize/rich", None),
    "saleor": ("https://github.com/saleor/saleor", None),
    "sphinx": ("https://github.com/sphinx-doc/sphinx", None),
    "sqlalchemy": ("https://github.com/sqlalchemy/sqlalchemy", None),
    "starlette": ("https://github.com/Kludex/starlette", None),
    "strawberry": ("https://github.com/strawberry-graphql/strawberry", None),
    "werkzeug": ("https://github.com/pallets/werkzeug", None),
    "zulip": ("https://github.com/zulip/zulip", None),
}
# The project that the binaries are timed on.
_TIMED_PROJECT = "cpython"

# The most that HEAD may add to a measure of BASE, as a fraction. A change above its limit is shown with a warning,
# also when it is a drop, as a big drop can mean that unref stopped doing some of its work.
#
# Instructions differ by up to 0.05% between runs of one binary, and the peak memory of a single thread by up to 1%.
# The time of a single core differs by a few percent on the runners of the CI, and the time of many cores by too much
# to judge, so it has no limit.
_INSTRUCTIONS_LIMIT = 0.03
_MEMORY_LIMIT = 0.05
_TIME_LIMIT = 0.10

_MEMORY_RUNS = 3
# The runs that time a single core, which can fail the comparison, and many cores, whose times are only shown.
_SINGLE_CORE_RUNS = 15
_MULTI_CORE_RUNS = 5
# A run that takes longer than this many seconds is stopped, and has no time.
_TIMEOUT = 30.0
# The changed findings shown for each project. A description on GitHub holds at most 65536 characters.
_MAX_CHANGES = 30
# The exit code of unref when it fails, rather than finding unused code or not.
_ERROR = 2

# Runs a command and writes its peak memory, in KiB, to a file descriptor. The memory that the system reports for a
# process is never less than the peak memory of the process that started it, so this script, which holds the output
# of many runs, cannot measure a run itself. Python without its site packages holds about 5 MiB.
_MEMORY_HELPER = """
import os, sys
pid = os.fork()
if pid == 0:
    os.execv(sys.argv[2], sys.argv[2:])
_, status, usage = os.wait4(pid, 0)
os.write(int(sys.argv[1]), str(usage.ru_maxrss).encode())
sys.exit(os.waitstatus_to_exitcode(status))
"""

app = typer.Typer(add_completion=False)


@dataclass(frozen=True)
class _Run:
    """What one binary does on one project."""

    findings: set[str]
    # What unref printed when it failed, in which case the run has no findings or measures.
    error: str | None = None
    # The peak memory of a single thread, in MiB.
    memory: float | None = None
    # The instructions of a single thread, or `None` without Valgrind.
    instructions: int | None = None


@dataclass(frozen=True)
class _Project:
    name: str
    url: str
    sha: str
    base: _Run
    head: _Run

    @property
    def link(self) -> str:
        return f"[{self.name}]({self.url}/tree/{self.sha})"

    @property
    def added(self) -> set[str]:
        return self.head.findings - self.base.findings

    @property
    def removed(self) -> set[str]:
        return self.base.findings - self.head.findings

    @property
    def findings_changed(self) -> bool:
        return bool(self.added or self.removed) or self.head.error != self.base.error


@dataclass(frozen=True)
class _Time:
    """The median time of each binary on the timed project, in seconds."""

    name: str
    base: float
    head: float
    limit: float | None


def _clone(name: str, directory: Path) -> str | None:
    """Clone a project unless the directory holds it, and return its short SHA, or `None` if it cannot be cloned."""
    url, tag = _PROJECTS[name]
    destination = directory / name
    try:
        if not destination.exists():
            branch = ["--branch", tag] if tag is not None else []
            shpyx.run(["git", "clone", "--quiet", "--depth", "1", *branch, url, destination])
        return shpyx.run(["git", "rev-parse", "--short", "HEAD"], exec_dir=destination).stdout.strip()
    except shpyx.ShpyxError as error:
        print(f"Cannot clone {name}: {error}")
        return None


def _check(binary: Path, project: Path) -> tuple[subprocess.CompletedProcess[str], float]:
    """Run a binary on a project with a single thread, and return the result and its peak memory in MiB."""
    read, write = os.pipe()
    try:
        result = subprocess.run(  # noqa: S603
            [sys.executable, "-I", "-S", "-c", _MEMORY_HELPER, str(write), binary, "--jobs", "1"],
            cwd=project,
            pass_fds=[write],
            capture_output=True,
            text=True,
            check=False,
        )
        os.close(write)
        return result, int(os.read(read, 32)) / 1024
    finally:
        os.close(read)


def _instructions(binary: Path, project: Path) -> int | None:
    """Count the instructions of a binary on a project with a single thread, which is about 50 times slower."""
    command = ["valgrind", "--tool=cachegrind", "--cache-sim=no", "--cachegrind-out-file=/dev/null"]
    result = subprocess.run(  # noqa: S603
        [*command, binary, "--jobs", "1"], cwd=project, capture_output=True, text=True, check=False
    )
    match = re.search(r"I\s+refs:\s+([\d,]+)", result.stderr)
    return int(match.group(1).replace(",", "")) if match else None


def _measure(binary: Path, project: Path, *, count_instructions: bool) -> _Run:
    checks = [_check(binary, project) for _ in range(_MEMORY_RUNS)]
    result = checks[0][0]
    if result.returncode == _ERROR:
        return _Run(set(), error=result.stderr.strip())
    return _Run(
        set(result.stdout.splitlines()),
        memory=statistics.median(memory for _, memory in checks),
        instructions=_instructions(binary, project) if count_instructions else None,
    )


def _timed(command: list[str], cwd: Path) -> float:
    """Run a command once and return how long it took, or infinity if it went over the timeout."""
    start = time.perf_counter()
    try:
        shpyx.run(command, exec_dir=cwd, timeout=_TIMEOUT, verify_return_code=False)
    except shpyx.ShpyxTimeoutError:
        return math.inf
    return time.perf_counter() - start


def _time(name: str, commands: list[list[str]], cwd: Path, runs: int, limit: float | None) -> _Time:
    """
    Run the two commands in turns and take the median time of each.

    The first turn only warms up the file system cache. Running in turns makes a slow period of the machine slow
    both commands, and the order swaps each turn, as the later run of a turn is otherwise a few percent slower.
    """
    times: list[list[float]] = [[], []]
    for turn in range(runs + 1):
        for index in (0, 1) if turn % 2 == 0 else (1, 0):
            times[index].append(_timed(commands[index], cwd))
    base, head = (statistics.median(command_times[1:]) for command_times in times)
    return _Time(name, base, head, limit)


def _percent(change: float, limit: float | None, digits: int) -> str:
    """A change as a percentage, with a warning if it is over the limit, red if it is a rise and else green."""
    cell = f"{change:+.{digits}%}"
    if not cell.strip("+-0.%"):
        # A change that rounds to zero has no sign.
        cell = cell[1:]
    if limit is None or abs(change) <= limit:
        return cell
    # GitHub colors text in Markdown only through its math, in which `%` starts a comment. The Markdown turns `\\%`
    # into the `\%` that the math needs.
    escaped = cell.replace("%", r"\\%")
    return rf"⚠️ $\color{{{'red' if change > 0 else 'green'}}}{{{escaped}}}$"


def _measure_cells(base: float | None, head: float | None, unit: str, limit: float, digits: int) -> tuple[str, str]:
    """The cells of a measure of a project: its value for HEAD, and the change from BASE."""
    if base is None or head is None:
        return "", ""
    return f"{head:,.{digits}f} {unit}", _percent(head / base - 1, limit, 2)


def _findings_cell(project: _Project) -> str:
    counts = ["failed" if run.error is not None else f"{len(run.findings):,}" for run in (project.base, project.head)]
    if not project.findings_changed:
        return counts[1]
    return f"{counts[0]} → {counts[1]} (+{len(project.added)} -{len(project.removed)})"


def _table(projects: list[_Project], *, opened: bool) -> str:
    lines = [
        f"<details{' open' if opened else ''}><summary>Projects ({len(projects)})</summary>",
        "",
        "| Project | Findings | Instructions | Change | Peak memory | Change |",
        "| --- | ---: | ---: | ---: | ---: | ---: |",
    ]
    for project in projects:
        base, head = project.base, project.head
        base_millions, head_millions = (
            None if run.instructions is None else run.instructions / 1e6 for run in (base, head)
        )
        cells = (
            project.link,
            _findings_cell(project),
            *_measure_cells(base_millions, head_millions, "M", _INSTRUCTIONS_LIMIT, 0),
            *_measure_cells(base.memory, head.memory, "MiB", _MEMORY_LIMIT, 1),
        )
        lines.append("| " + " | ".join(cells) + " |")
    lines += ["", "</details>"]
    return "\n".join(lines)


def _position(finding: str) -> tuple[str, int, int]:
    """The path, line and column of a finding, which unref prints as `path:line:column: code 'name'`."""
    path, line, column, _ = finding.split(":", 3)
    return path, int(line), int(column)


def _changed_findings(project: _Project) -> str:
    """The findings that HEAD adds to and removes from a project, folded under its name."""
    lines = [f"<details><summary>{project.name}: +{len(project.added)} -{len(project.removed)}</summary>", ""]
    if project.head.error != project.base.error:
        for label, error in (("Base", project.base.error), ("Head", project.head.error)):
            if error is not None:
                lines += [f"{label} failed:", "", "```", error, "```", ""]
    changes = sorted(
        [("-", finding) for finding in project.removed] + [("+", finding) for finding in project.added],
        key=lambda change: _position(change[1]),
    )
    if changes:
        lines += ["```diff", *(f"{sign} {finding}" for sign, finding in changes[:_MAX_CHANGES])]
        if len(changes) > _MAX_CHANGES:
            lines.append(f"... and {len(changes) - _MAX_CHANGES} more")
        lines += ["```", ""]
    lines.append("</details>")
    return "\n".join(lines)


def _changes(projects: list[_Project], measure: str) -> dict[str, float]:
    """The change of a measure from BASE to HEAD, as a fraction, of each project that has it."""
    changes = {}
    for project in projects:
        base, head = getattr(project.base, measure), getattr(project.head, measure)
        if base is not None and head is not None:
            changes[project.name] = head / base - 1
    return changes


def _range(changes: dict[str, float], limit: float) -> str:
    """The smallest and the largest change of a measure, each with its project."""
    low, high = min(changes, key=changes.__getitem__), max(changes, key=changes.__getitem__)
    return (
        f"from {_percent(changes[low], limit, 2)} on {low} to {_percent(changes[high], limit, 2)} on {high}. "
        f"The limit of a project is +{limit:.0%}."
    )


def _over(measure: str, changes: dict[str, float], limit: float) -> list[str]:
    """The projects whose change of a measure is over its limit, as one phrase, if any."""
    over = {name: change for name, change in changes.items() if change > limit}
    if not over:
        return []
    highest = max(over, key=over.__getitem__)
    if len(over) == 1:
        return [f"{measure} on {highest} ({over[highest]:+.2%})"]
    return [f"{measure} on {len(over)} projects (up to {over[highest]:+.2%} on {highest})"]


def _report(projects: list[_Project], times: list[_Time], notes: list[str]) -> tuple[str, list[str]]:
    """The report, and what in it is over a limit."""
    over = []
    summary = []

    changed = [project for project in projects if project.findings_changed]
    summary.append(
        f"**Findings:** {f'changed on {len(changed)} of' if changed else 'none changed on'} {len(projects)} projects."
    )

    instructions = _changes(projects, "instructions")
    if instructions:
        counts = [(project.base.instructions, project.head.instructions) for project in projects]
        base_total = sum(base for base, head in counts if base is not None and head is not None)
        head_total = sum(head for base, head in counts if base is not None and head is not None)
        total = _percent(head_total / base_total - 1, None, 2)
        summary.append(f"**Instructions:** {total} in total, {_range(instructions, _INSTRUCTIONS_LIMIT)}")
        over += _over("instructions", instructions, _INSTRUCTIONS_LIMIT)

    memory = _changes(projects, "memory")
    if memory:
        summary.append(f"**Peak memory:** {_range(memory, _MEMORY_LIMIT)}")
        over += _over("peak memory", memory, _MEMORY_LIMIT)

    for timed in times:
        if math.isinf(timed.base) or math.isinf(timed.head):
            summary.append(f"**Time on {_TIMED_PROJECT}, {timed.name}:** a run took more than {_TIMEOUT:.0f}s.")
            over.append(f"time on {_TIMED_PROJECT}, {timed.name}")
            continue
        change = timed.head / timed.base - 1
        limit = "" if timed.limit is None else f" The limit is +{timed.limit:.0%}."
        summary.append(
            f"**Time on {_TIMED_PROJECT}, {timed.name}:** {timed.base:.2f}s → {timed.head:.2f}s, "
            f"{_percent(change, timed.limit, 1)}.{limit}"
        )
        if timed.limit is not None and change > timed.limit:
            over.append(f"time on {_TIMED_PROJECT}, {timed.name} ({change:+.1%})")

    if over:
        verdict = "> [!CAUTION]\n> Over the limit: " + ", ".join(over) + "."
    else:
        verdict = "✅ Within all limits."
    warned = any("⚠️" in line for line in summary)
    parts = ["## Comparison with main", verdict, "\n".join(f"- {line}" for line in summary + notes)]
    if projects:
        parts.append(_table(projects, opened=warned))
    if changed:
        parts += [
            f"<details open><summary>Changed findings ({len(changed)})</summary>",
            *(_changed_findings(project) for project in changed),
            "</details>",
        ]
    return "\n\n".join(parts) + "\n", over


@app.command()
def main(
    base: Annotated[Path, typer.Argument(exists=True, dir_okay=False, help="The binary to compare with.")],
    head: Annotated[Path, typer.Argument(exists=True, dir_okay=False, help="The binary to compare.")],
    report: Annotated[Path | None, typer.Option(help="The file to write the report to.")] = None,
    project: Annotated[list[str] | None, typer.Option(help="A project to compare on. Defaults to all.")] = None,
    cache: Annotated[Path | None, typer.Option(help="The directory that keeps the clones.")] = None,
) -> None:
    """Compare two unref binaries on open source projects, and fail if HEAD goes over a limit."""
    base, head = base.resolve(), head.resolve()
    names = project or list(_PROJECTS)
    if unknown := sorted(set(names) - set(_PROJECTS)):
        print(f"Unknown projects: {', '.join(unknown)}")
        raise typer.Exit(2)

    notes = []
    count_instructions = shutil.which("valgrind") is not None
    if not count_instructions:
        notes.append("**Instructions:** not counted, as Valgrind is not installed.")

    with tempfile.TemporaryDirectory() as temporary:
        directory = cache.resolve() if cache is not None else Path(temporary)
        directory.mkdir(parents=True, exist_ok=True)

        def compare(name: str) -> _Project | None:
            sha = _clone(name, directory)
            if sha is None:
                return None
            print(f"Checking {name}...")
            runs = [
                _measure(binary, directory / name, count_instructions=count_instructions) for binary in (base, head)
            ]
            return _Project(name, _PROJECTS[name][0], sha, *runs)

        # The projects are checked at once, as the load of the machine changes neither the instructions nor the
        # memory of a run.
        with ThreadPoolExecutor(max_workers=os.cpu_count()) as executor:
            compared = dict(zip(names, executor.map(compare, names), strict=True))
        projects = [compared_project for compared_project in compared.values() if compared_project is not None]
        if failed := [name for name, compared_project in compared.items() if compared_project is None]:
            notes.append(f"**Not cloned:** {', '.join(failed)}.")

        times = []
        if compared.get(_TIMED_PROJECT) is not None:
            for name, options, runs, limit in (
                ("single core", ["--jobs", "1"], _SINGLE_CORE_RUNS, _TIME_LIMIT),
                ("multi core", [], _MULTI_CORE_RUNS, None),
            ):
                print(f"Timing {name}...")
                commands = [[str(binary), *options] for binary in (base, head)]
                times.append(_time(name, commands, directory / _TIMED_PROJECT, runs, limit))

    text, over = _report(projects, times, notes)
    if report is not None:
        report.write_text(text)
    print(text)
    if over:
        raise typer.Exit(1)


if __name__ == "__main__":
    app()
