"""
Check that a run with the cache finds what a run without it does, on every case project under `tests/cases`.

Each case is copied to a temporary directory, run cold and then warm, and then edited one edit at a time.
After each edit, a warm run must print what a run with `--no-cache` prints, and a second warm run must
print it again without redoing anything.

The cache trusts the stamp of a file only if the file was modified well before the cache was written, so
every file of the copy is dated well in the past, and each edited file gets a time of its own, still in the
past. Without that, every file would look fresh, every run would parse every file again, and the reuse of
the cache would never be tested.
"""

import os
import re
import shutil
import tomllib
from collections.abc import Callable
from pathlib import Path

import pytest

from tests._cli._files import CASES_DIR, write_config
from tests._unref import Result, run

# The time that the files of a copy are dated, in seconds since the epoch, long before any cache is written.
_BASE_TIME = 1_000_000_000
_CACHE_DIR = ".unref_cache"
_IMPORT = re.compile(r"(import [\w.]+(?: as \w+)?|from [\w.]+ import [\w, ]+)\s*(#.*)?")
_DEF = re.compile(r"(?P<indent>[ \t]*)(?:async )?def \w+\(.*\).*:\s*(#.*)?")
_IGNORE = re.compile(r"\s*#\s*unref:\s*ignore.*")
_REVEAL = re.compile(r"\s*#\s*unref:\s*reveal.*")


class _Project:
    """A copy of a case, with what a run of the command on it takes."""

    def __init__(self, case: Path, directory: Path) -> None:
        self.root = directory / "project"
        shutil.copytree(case, self.root)
        self.given_config: Path | None = None
        if (case / "pyproject.toml").is_file():
            self.config: Path = self.root / "pyproject.toml"
        else:
            # As in `tests/test_cases.py`, an empty configuration, so that none above the copy is found.
            self.config = write_config(directory, "")
            self.given_config = self.config
        self.time = _BASE_TIME
        for path in [self.root, *self.root.rglob("*"), self.config]:
            os.utime(path, (_BASE_TIME, _BASE_TIME))

    def run(
        self,
        *,
        show_files: bool = False,
        no_cache: bool = False,
        timings: bool = False,
        env: dict[str, str | None] | None = None,
    ) -> Result:
        # An environment that is active in the shell that runs the tests is not the one of the case.
        return run(
            jobs=1,
            show_transitive=True,
            config=self.given_config,
            show_files=show_files,
            no_cache=no_cache,
            timings=timings,
            cwd=self.root,
            env={"VIRTUAL_ENV": None, **(env or {})},
        )

    def touch(self, *paths: Path) -> None:
        """Date the edited paths with a time of their own, still well before the cache is written."""
        self.time += 10
        for path in paths:
            os.utime(path, (self.time, self.time))

    def python_files(self) -> list[Path]:
        """The Python files that the check reads, in sorted order."""
        listed = self.run(show_files=True).stdout.splitlines()
        return sorted(self.root / line for line in listed if line.endswith(".py"))


def _taken(result: Result) -> str:
    """The way that a run with `--timings` went with its cache."""
    return next(line.removeprefix("cache: ") for line in result.stderr.splitlines() if line.startswith("cache: "))


def _edit_file(project: _Project, edit: Callable[[list[str]], list[str] | None]) -> bool:
    """
    Edit the first Python file, in sorted order, that the edit applies to. The edit takes the lines of a
    file and gives its new lines, or None if it does not apply to the file.
    """
    for path in project.python_files():
        try:
            lines = path.read_text().splitlines(keepends=True)
        except UnicodeDecodeError:
            continue
        edited = edit(lines)
        if edited is not None:
            path.write_text("".join(edited))
            project.touch(path)
            return True
    return False


def _append_comment(project: _Project) -> bool:
    """
    Append a comment to the first file without comments of unref, whose findings a run that only moves
    positions gives again; a file with them is parsed again.
    """

    def edit(lines: list[str]) -> list[str] | None:
        if any("unref:" in line for line in lines):
            return None
        if lines and not lines[-1].endswith("\n"):
            lines[-1] += "\n"
        return [*lines, "# A comment that changes nothing.\n"]

    return _edit_file(project, edit)


def _change_call(project: _Project) -> bool:
    """Add a call at the start of the body of the first function."""

    def edit(lines: list[str]) -> list[str] | None:
        for number, line in enumerate(lines):
            match = _DEF.fullmatch(line.rstrip("\n"))
            if not match or number + 1 >= len(lines):
                continue
            body = lines[number + 1]
            indent = body[: len(body) - len(body.lstrip())]
            if len(indent) <= len(match["indent"]) or body.lstrip().startswith(('"', "'")):
                continue
            return [*lines[: number + 1], f"{indent}print()\n", *lines[number + 1 :]]
        return None

    return _edit_file(project, edit)


def _add_function(project: _Project) -> bool:
    def edit(lines: list[str]) -> list[str]:
        if lines and not lines[-1].endswith("\n"):
            lines[-1] += "\n"
        return [*lines, "\n\ndef added_by_the_test():\n    pass\n"]

    return _edit_file(project, edit)


def _remove_import(project: _Project) -> bool:
    """Replace the first import at the top level with a blank line."""

    def edit(lines: list[str]) -> list[str] | None:
        for number, line in enumerate(lines):
            if _IMPORT.fullmatch(line.rstrip("\n")):
                return [*lines[:number], "\n", *lines[number + 1 :]]
        return None

    return _edit_file(project, edit)


def _remove_unref_comment(project: _Project, comment: re.Pattern[str]) -> bool:
    """Remove the first comment of unref that matches, and nothing else, from the end of its line."""

    def edit(lines: list[str]) -> list[str] | None:
        for number, line in enumerate(lines):
            match = comment.search(line.rstrip("\n"))
            if match:
                ending = "\n" if line.endswith("\n") else ""
                return [*lines[:number], line[: match.start()] + ending, *lines[number + 1 :]]
        return None

    return _edit_file(project, edit)


def _remove_ignore_comment(project: _Project) -> bool:
    return _remove_unref_comment(project, _IGNORE)


def _remove_reveal_comment(project: _Project) -> bool:
    return _remove_unref_comment(project, _REVEAL)


def _add_file(project: _Project) -> bool:
    path = project.root / "added_by_the_test.py"
    path.write_text("import os\n\n\ndef added_function():\n    return os.sep\n")
    project.touch(path, project.root)
    return True


def _remove_file(project: _Project) -> bool:
    files = project.python_files()
    if not files:
        return False
    files[0].unlink()
    project.touch(files[0].parent)
    return True


def _rename_package(project: _Project) -> bool:
    packages = sorted(
        path.parent
        for path in project.root.rglob("__init__.py")
        if _CACHE_DIR not in path.parts and path.parent != project.root
    )
    if not packages:
        return False
    package = packages[0]
    renamed = package.with_name(f"{package.name}_renamed")
    package.rename(renamed)
    project.touch(renamed, renamed.parent)
    return True


def _change_config(project: _Project) -> bool:
    """Add an option that the configuration does not have yet."""
    text = project.config.read_text()
    in_pyproject = project.config.name == "pyproject.toml"
    data = tomllib.loads(text)
    options = data.get("tool", {}).get("unref", {}) if in_pyproject else data
    added = {"used-names": '["main", "run"]', "used-decorators": '["edited.decorator"]'}
    key = next((key for key in added if key not in options), None)
    if key is None:
        return False
    option = f"{key} = {added[key]}\n"
    if not in_pyproject:
        text = option + text
    elif "[tool.unref]\n" in text:
        text = text.replace("[tool.unref]\n", f"[tool.unref]\n{option}", 1)
    else:
        text += f"\n[tool.unref]\n{option}"
    project.config.write_text(text)
    project.touch(project.config)
    return True


# Each edit, with the way that the warm run after it goes when that can be told for every case. A reveal
# comment of unref anywhere in the project makes every changed file be parsed again, as the findings it
# prints tell where a definition is used.
_EDITS: list[tuple[Callable[[_Project], bool], str | None]] = [
    (_append_comment, "positions only"),
    (_change_call, "partial"),
    (_remove_ignore_comment, None),
    (_remove_reveal_comment, None),
    (_add_function, None),
    (_remove_import, None),
    (_add_file, None),
    (_remove_file, None),
    (_rename_package, None),
    (_change_config, None),
]


@pytest.mark.parametrize(
    "case",
    sorted(path for path in CASES_DIR.iterdir() if path.is_dir()),
    ids=lambda case: case.name,
)
def test_warm_run(case: Path, tmp_path: Path) -> None:
    project = _Project(case, tmp_path)

    expected = project.run(no_cache=True)
    assert project.run() == expected
    warm = project.run(timings=True)
    assert (warm.exit_code, warm.stdout) == (expected.exit_code, expected.stdout)
    assert _taken(warm) == "unchanged"
    reveals = any("unref: reveal" in path.read_text(errors="replace") for path in project.python_files())

    for edit, path_taken in _EDITS:
        taken = "partial" if path_taken == "positions only" and reveals else path_taken
        name = getattr(edit, "__name__", "an edit")
        if not edit(project):
            continue
        expected = project.run(no_cache=True)
        warm = project.run(timings=True)
        assert (warm.exit_code, warm.stdout) == (expected.exit_code, expected.stdout), name
        if taken is not None:
            assert _taken(warm) == taken, name
        # The next run reuses what this one wrote.
        again = project.run(timings=True)
        assert (again.exit_code, again.stdout) == (
            expected.exit_code,
            expected.stdout,
        ), name
        assert _taken(again) == "unchanged", name


def test_check_cache(tmp_path: Path) -> None:
    # The debugging aid checks a warm run against a run without the cache, and changes nothing if they agree.
    project = _Project(CASES_DIR / "function", tmp_path)
    expected = project.run(no_cache=True)
    project.run()

    result = project.run(env={"UNREF_CHECK_CACHE": "1"})

    assert result == expected
