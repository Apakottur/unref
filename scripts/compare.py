#!/usr/bin/env -S python -u
"""
Compare two unref binaries on open source projects: their findings, as mypy_primer does for mypy, and the
instructions, memory and time that they take, as Ruff does for ty.

Run with `uv run scripts/compare.py compare BASE HEAD`. It clones the latest commit of each project, runs both
binaries on it with its own configuration, if any, and prints a Markdown report of what HEAD changes. The CI writes
this report in the description of each PR. The script fails when HEAD goes over a limit.

- `--report FILE` also writes the report to a file.
- `--project NAME` compares on that project only, and can be given more than once.
- `--cache DIRECTORY` keeps the clones in a directory, and uses the ones that it already holds.
- `--base-counts FILE` takes the instructions of BASE from a file, on the commits of the projects that it names.

The instructions are counted by Valgrind, and are skipped when it is not installed. They are close to the same on
each run, so `uv run scripts/compare.py count BINARY FILE` counts them once for a binary, which the CI does for main.

The CI counts the instructions in one job and takes the other measures in another, with `compare --results FILE`, so
that they run at once. `uv run scripts/compare.py report RESULTS BASE_COUNTS HEAD_COUNTS` then writes the report.
"""

import contextlib
import dataclasses
import json
import math
import os
import re
import shutil
import statistics
import sys
import tempfile
import time
from collections.abc import Generator, Iterable
from concurrent.futures import ThreadPoolExecutor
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
    "full-stack-fastapi-template": (
        "https://github.com/fastapi/full-stack-fastapi-template",
        None,
    ),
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
# Instructions differ by up to 0.05% between runs of one binary, and the peak memory of a single thread by up to 2%
# on an idle machine, and by more than 5% on a small project on the runners of the CI.
# The time differs by a few percent on the runners of the CI.
_INSTRUCTIONS_LIMIT = 0.03
_MEMORY_LIMIT = 0.10
_TIME_LIMIT = 0.10

_MEMORY_RUNS = 3
_TIME_RUNS = 15
# A run that takes longer than this many seconds is stopped, and has no time.
_TIMEOUT = 30.0
# The changed findings shown for each project. A description on GitHub holds at most 65536 characters.
_MAX_CHANGES = 30
# The icons of a check: within its limit, over it, worth a look, which does not fail the comparison, and not measured.
_PASSED, _FAILED, _WARNED, _SKIPPED = "✅", "❌", "⚠️", "⚪"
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


@dataclasses.dataclass(frozen=True)
class _Run:
    """What one binary does on one project."""

    findings: set[str]
    # What unref printed when it failed, in which case the run has no findings or measures.
    error: str | None = None
    # The peak memory of a single thread, in MiB.
    memory: float | None = None
    # The instructions of a single thread, or `None` without Valgrind.
    instructions: int | None = None


@dataclasses.dataclass(frozen=True)
class _Project:
    name: str
    url: str
    sha: str
    base: _Run
    head: _Run

    @property
    def link(self) -> str:
        return f"[{self.name}]({self.url}/tree/{self.sha[:7]})"

    @property
    def added(self) -> set[str]:
        return self.head.findings - self.base.findings

    @property
    def removed(self) -> set[str]:
        return self.base.findings - self.head.findings

    @property
    def findings_changed(self) -> bool:
        return bool(self.added or self.removed) or self.head.error != self.base.error


@dataclasses.dataclass(frozen=True)
class _Time:
    """The median time of each binary on the timed project, in seconds."""

    name: str
    base: float
    head: float


def _clone(name: str, directory: Path, commit: str | None = None) -> str | None:
    """
    Clone a project unless the directory holds it, and return its SHA, or `None` if it cannot be cloned.

    The clone is of a commit, or else of the tag of the project or its latest commit.
    """
    url, tag = _PROJECTS[name]
    destination = directory / name
    try:
        if not destination.exists():
            try:
                shpyx.run(["git", "init", "--quiet", destination])
                fetch = [
                    "git",
                    "fetch",
                    "--quiet",
                    "--depth",
                    "1",
                    url,
                    commit or tag or "HEAD",
                ]
                shpyx.run(fetch, exec_dir=destination)
                shpyx.run(["git", "checkout", "--quiet", "FETCH_HEAD"], exec_dir=destination)
            except shpyx.ShpyxError:
                shutil.rmtree(destination, ignore_errors=True)
                raise
        return shpyx.run(["git", "rev-parse", "HEAD"], exec_dir=destination).stdout.strip()
    except shpyx.ShpyxError as error:
        print(f"Cannot clone {name}: {error}")
        return None


def _check(binary: Path, project: Path) -> tuple[shpyx.ShellCmdResult, float]:
    """Run a binary on a project with a single thread, and return the result and its peak memory in MiB."""
    read, write = os.pipe()
    try:
        command = [
            sys.executable,
            "-I",
            "-S",
            "-c",
            _MEMORY_HELPER,
            str(write),
            str(binary),
            "--jobs",
            "1",
        ]
        result = shpyx.run(command, exec_dir=project, pass_fds=[write], verify_return_code=False)
        os.close(write)
        return result, int(os.read(read, 32)) / 1024
    finally:
        os.close(read)


def _instructions(binary: Path, project: Path) -> int | None:
    """Count the instructions of a binary on a project with a single thread, which is about 50 times slower."""
    command = [
        "valgrind",
        "--tool=cachegrind",
        "--cache-sim=no",
        "--cachegrind-out-file=/dev/null",
    ]
    start = time.perf_counter()
    result = shpyx.run([*command, binary, "--jobs", "1"], exec_dir=project, verify_return_code=False)
    print(f"Counted the instructions of a binary on {project.name} in {time.perf_counter() - start:.0f}s")
    match = re.search(r"I\s+refs:\s+([\d,]+)", result.stderr)
    return int(match.group(1).replace(",", "")) if match else None


def _measure(binary: Path, project: Path, *, count_instructions: bool, counted: int | None = None) -> _Run:
    """Run a binary on a project, and count its instructions unless they are already counted."""
    checks = [_check(binary, project) for _ in range(_MEMORY_RUNS)]
    result = checks[0][0]
    if result.return_code == _ERROR:
        return _Run(set(), error=result.stderr.strip())
    if counted is None and count_instructions:
        counted = _instructions(binary, project)
    return _Run(
        set(result.stdout.splitlines()),
        memory=statistics.median(memory for _, memory in checks),
        instructions=counted,
    )


def _timed(command: list[str], cwd: Path) -> float:
    """Run a command once and return how long it took, or infinity if it went over the timeout."""
    start = time.perf_counter()
    try:
        shpyx.run(command, exec_dir=cwd, timeout=_TIMEOUT, verify_return_code=False)
    except shpyx.ShpyxTimeoutError:
        return math.inf
    return time.perf_counter() - start


def _time(name: str, commands: list[list[str]], cwd: Path) -> _Time:
    """
    Run the two commands in turns and take the median time of each.

    The first turn only warms up the file system cache. Running in turns makes a slow period of the machine slow
    both commands, and the order swaps each turn, as the later run of a turn is otherwise a few percent slower.
    """
    times: list[list[float]] = [[], []]
    for turn in range(_TIME_RUNS + 1):
        for index in (0, 1) if turn % 2 == 0 else (1, 0):
            times[index].append(_timed(commands[index], cwd))
    base, head = (statistics.median(command_times[1:]) for command_times in times)
    return _Time(name, base, head)


def _percent(change: float, limit: float | None, digits: int) -> str:
    """A change as a percentage, with the icon of a rise over the limit or of a drop larger than it."""
    cell = f"{change:+.{digits}%}"
    if not cell.strip("+-0.%"):
        # A change that rounds to zero has no sign.
        cell = cell[1:]
    if limit is None or abs(change) <= limit:
        return cell
    return f"{_FAILED if change > 0 else _WARNED} {cell}"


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
    lines = [
        f"<details><summary>{project.name}: +{len(project.added)} -{len(project.removed)}</summary>",
        "",
    ]
    if project.head.error != project.base.error:
        for label, error in (
            ("Base", project.base.error),
            ("Head", project.head.error),
        ):
            if error is not None:
                lines += [f"{label} failed:", "", "```", error, "```", ""]
    changes = sorted(
        [("-", finding) for finding in project.removed] + [("+", finding) for finding in project.added],
        key=lambda change: _position(change[1]),
    )
    if changes:
        lines += [
            "```diff",
            *(f"{sign} {finding}" for sign, finding in changes[:_MAX_CHANGES]),
        ]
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


def _spread(changes: dict[str, float]) -> str:
    """The smallest and the largest change of a measure, each with its project."""
    low, high = (
        min(changes, key=changes.__getitem__),
        max(changes, key=changes.__getitem__),
    )
    return f"{_percent(changes[low], None, 2)} on {low} to {_percent(changes[high], None, 2)} on {high}"


def _icon(changes: Iterable[float], limit: float) -> str:
    """The icon of a check with a limit: over it, a drop larger than it, or within it."""
    changes = list(changes)
    if any(change > limit for change in changes):
        return _FAILED
    return _WARNED if any(change < -limit for change in changes) else _PASSED


def _checks(
    projects: list[_Project], times: list[_Time], *, count_instructions: bool
) -> list[tuple[str, str, str, str]]:
    """The checks of the comparison: the icon, the name, what was measured and the limit of each."""
    changed = sum(project.findings_changed for project in projects)
    findings = f"changed on {changed} of" if changed else "none changed on"
    checks = [
        (
            _WARNED if changed else _PASSED,
            "Findings",
            f"{findings} {len(projects)} projects",
            "none",
        )
    ]

    limit = f"+{_INSTRUCTIONS_LIMIT:.0%} for each project"
    instructions = _changes(projects, "instructions")
    if not count_instructions:
        checks.append(
            (
                _SKIPPED,
                "Instructions",
                "not counted, as Valgrind is not installed",
                limit,
            )
        )
    elif instructions:
        counts = [(project.base.instructions, project.head.instructions) for project in projects]
        base_total = sum(base for base, head in counts if base is not None and head is not None)
        head_total = sum(head for base, head in counts if base is not None and head is not None)
        total = _percent(head_total / base_total - 1, None, 2)
        measured = f"{total} in total, {_spread(instructions)}"
        checks.append(
            (
                _icon(instructions.values(), _INSTRUCTIONS_LIMIT),
                "Instructions",
                measured,
                limit,
            )
        )

    if memory := _changes(projects, "memory"):
        limit = f"+{_MEMORY_LIMIT:.0%} for each project"
        checks.append(
            (
                _icon(memory.values(), _MEMORY_LIMIT),
                "Peak memory",
                _spread(memory),
                limit,
            )
        )

    for timed in times:
        name = f"Time on {_TIMED_PROJECT}, {timed.name}"
        limit = f"+{_TIME_LIMIT:.0%}"
        if math.isinf(timed.base) or math.isinf(timed.head):
            checks.append((_FAILED, name, f"a run took more than {_TIMEOUT:.0f}s", limit))
            continue
        change = timed.head / timed.base - 1
        checks.append(
            (
                _icon([change], _TIME_LIMIT),
                name,
                f"{timed.base:.2f}s → {timed.head:.2f}s, {_percent(change, None, 1)}",
                limit,
            )
        )
    return checks


def _report(
    projects: list[_Project],
    times: list[_Time],
    failed_clones: list[str],
    *,
    count_instructions: bool,
) -> tuple[str, bool]:
    """The report, and whether a check failed."""
    checks = _checks(projects, times, count_instructions=count_instructions)
    failed = [name for icon, name, _, _ in checks if icon == _FAILED]
    verdict = f"{_FAILED} **Failed:** {', '.join(failed)}." if failed else f"{_PASSED} **Passed**"
    parts = [
        "## Comparison with main",
        verdict,
        "\n".join(
            [
                "| | Check | Measured | Limit |",
                "| --- | --- | --- | --- |",
                *("| " + " | ".join(check) + " |" for check in checks),
            ]
        ),
    ]
    if failed_clones:
        parts.append(f"Not cloned: {', '.join(failed_clones)}.")
    if projects:
        parts.append(
            _table(
                projects,
                opened=any(icon in (_FAILED, _WARNED) for icon, _, _, _ in checks),
            )
        )
    if changed := [project for project in projects if project.findings_changed]:
        parts += [
            f"<details open><summary>Changed findings ({len(changed)})</summary>",
            *(_changed_findings(project) for project in changed),
            "</details>",
        ]
    return "\n\n".join(parts) + "\n", bool(failed)


def _names(project: list[str] | None) -> list[str]:
    """The names of the projects to run on."""
    names = project or list(_PROJECTS)
    if unknown := sorted(set(names) - set(_PROJECTS)):
        print(f"Unknown projects: {', '.join(unknown)}")
        raise typer.Exit(2)
    return names


@contextlib.contextmanager
def _clones(cache: Path | None) -> Generator[Path]:
    """The directory of the clones, which is removed afterwards unless it is a cache."""
    with tempfile.TemporaryDirectory() as temporary:
        directory = cache.resolve() if cache is not None else Path(temporary)
        directory.mkdir(parents=True, exist_ok=True)
        yield directory


def _valgrind() -> str | None:
    """The version of Valgrind, or `None` if it is not installed."""
    if shutil.which("valgrind") is None:
        return None
    return shpyx.run(["valgrind", "--version"]).stdout.strip()


def _read_counts(file: Path | None) -> tuple[str | None, dict[str, tuple[str, int]]]:
    """The version of Valgrind of a file of `count`, if it exists, and the commit and the instructions of each project."""
    if file is None or not file.exists():
        return None, {}
    counts = json.loads(file.read_text())
    projects = {name: (counted["commit"], counted["instructions"]) for name, counted in counts["projects"].items()}
    return counts["valgrind"], projects


def _finish(text: str, report: Path | None, *, failed: bool) -> None:
    """Print the report, write it to its file, if any, and fail if a check did."""
    if report is not None:
        report.write_text(text)
    print(text)
    if failed:
        raise typer.Exit(1)


_Projects = Annotated[list[str] | None, typer.Option(help="A project to run on. Defaults to all.")]
_Cache = Annotated[Path | None, typer.Option(help="The directory that keeps the clones.")]
_Report = Annotated[Path | None, typer.Option(help="The file to write the report to.")]


@app.command()
def count(
    binary: Annotated[Path, typer.Argument(exists=True, dir_okay=False, help="The binary to count.")],
    output: Annotated[Path, typer.Argument(help="The file to write the counts to.")],
    commits: Annotated[Path | None, typer.Option(help="A file of `count`, to count on its commits.")] = None,
    project: _Projects = None,
    cache: _Cache = None,
) -> None:
    """Count the instructions of a binary on open source projects, for `compare --base-counts` and `report`."""
    valgrind = _valgrind()
    if valgrind is None:
        print("Valgrind is not installed")
        raise typer.Exit(2)
    binary = binary.resolve()
    names = _names(project)
    _, counts = _read_counts(commits)

    with _clones(cache) as directory:

        def count_project(name: str) -> dict[str, str | int] | None:
            commit = _clone(name, directory, counts.get(name, (None, None))[0])
            instructions = None if commit is None else _instructions(binary, directory / name)
            return None if commit is None or instructions is None else {"commit": commit, "instructions": instructions}

        start = time.perf_counter()
        with ThreadPoolExecutor(max_workers=os.cpu_count()) as executor:
            counted = dict(zip(names, executor.map(count_project, names), strict=True))
        print(f"Counted the projects in {time.perf_counter() - start:.0f}s")

    projects = {name: project_count for name, project_count in counted.items() if project_count is not None}
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps({"valgrind": valgrind, "projects": projects}, indent=2) + "\n")


@app.command()
def compare(
    base: Annotated[
        Path,
        typer.Argument(exists=True, dir_okay=False, help="The binary to compare with."),
    ],
    head: Annotated[Path, typer.Argument(exists=True, dir_okay=False, help="The binary to compare.")],
    report: _Report = None,
    base_counts: Annotated[Path | None, typer.Option(help="A file of `count` for BASE, if it exists.")] = None,
    results: Annotated[
        Path | None,
        typer.Option(help="The file to write the results to, for `report`."),
    ] = None,
    project: _Projects = None,
    cache: _Cache = None,
) -> None:
    """Compare two unref binaries on open source projects, and fail if HEAD goes over a limit."""
    base, head = base.resolve(), head.resolve()
    names = _names(project)
    valgrind = _valgrind()
    count_instructions = valgrind is not None and results is None
    counted_by, counts = _read_counts(base_counts)
    if count_instructions and counts and counted_by != valgrind:
        print(f"Counting the instructions of BASE, as {counted_by} counted {base_counts}")

    with _clones(cache) as directory:

        def compare_project(name: str) -> _Project | None:
            commit, counted = counts.get(name, (None, None))
            sha = _clone(name, directory, commit)
            if sha is None:
                return None
            start = time.perf_counter()
            path = directory / name
            # The counts of the base are of its commit of the project, which a cache can hold another one of.
            counted = counted if counted_by == valgrind and sha == commit else None
            runs = [
                _measure(base, path, count_instructions=count_instructions, counted=counted),
                _measure(head, path, count_instructions=count_instructions),
            ]
            print(f"Checked {name} in {time.perf_counter() - start:.0f}s")
            return _Project(name, _PROJECTS[name][0], sha, *runs)

        # The projects are checked at once, as the load of the machine changes neither the instructions nor the
        # memory of a run.
        start = time.perf_counter()
        with ThreadPoolExecutor(max_workers=os.cpu_count()) as executor:
            compared = dict(zip(names, executor.map(compare_project, names), strict=True))
        print(f"Checked the projects in {time.perf_counter() - start:.0f}s")
        projects = [compared_project for compared_project in compared.values() if compared_project is not None]
        failed_clones = [name for name, compared_project in compared.items() if compared_project is None]

        times = []
        if compared.get(_TIMED_PROJECT) is not None:
            for name, options in (("single core", ["--jobs", "1"]), ("multi core", [])):
                start = time.perf_counter()
                commands = [[str(binary), *options] for binary in (base, head)]
                times.append(_time(name, commands, directory / _TIMED_PROJECT))
                print(f"Timed {name} in {time.perf_counter() - start:.0f}s")

    if results is not None:
        compared_results = {
            "projects": [dataclasses.asdict(compared_project) for compared_project in projects],
            "times": [dataclasses.asdict(timed) for timed in times],
            "failed_clones": failed_clones,
        }
        # The findings are a set.
        results.write_text(json.dumps(compared_results, default=sorted))
        return
    text, failed = _report(projects, times, failed_clones, count_instructions=count_instructions)
    _finish(text, report, failed=failed)


@app.command(name="report")
def report_results(
    results: Annotated[
        Path,
        typer.Argument(exists=True, dir_okay=False, help="A file of `compare --results`."),
    ],
    base_counts: Annotated[
        Path,
        typer.Argument(exists=True, dir_okay=False, help="A file of `count` for BASE."),
    ],
    head_counts: Annotated[
        Path,
        typer.Argument(exists=True, dir_okay=False, help="A file of `count` for HEAD."),
    ],
    report: _Report = None,
) -> None:
    """Report a comparison whose instructions were counted apart from the rest, and fail if HEAD goes over a limit."""
    compared = json.loads(results.read_text())
    (base_valgrind, base), (head_valgrind, head) = (
        _read_counts(base_counts),
        _read_counts(head_counts),
    )
    if base_valgrind != head_valgrind:
        print(f"Leaving out the instructions, as {base_valgrind} counted BASE and {head_valgrind} counted HEAD")
        base, head = {}, {}

    projects = []
    for project in compared["projects"]:
        runs = []
        for run, counts in ((project["base"], base), (project["head"], head)):
            commit, counted = counts.get(project["name"], (None, None))
            # The counts are of a commit of the project, and the results can be of a later one.
            instructions = counted if commit == project["sha"] and run["error"] is None else None
            runs.append(_Run(set(run["findings"]), run["error"], run["memory"], instructions))
        projects.append(_Project(project["name"], project["url"], project["sha"], *runs))
    times = [_Time(**timed) for timed in compared["times"]]

    text, failed = _report(projects, times, compared["failed_clones"], count_instructions=True)
    _finish(text, report, failed=failed)


if __name__ == "__main__":
    app()
