import os
import shutil
import warnings
from pathlib import Path

import pytest

from tests._cli._files import CASES_DIR, write_config
from tests._unref import run


def test_findings() -> None:
    case = CASES_DIR / "method"

    result = run(case)

    assert result.exit_code == 1
    # The methods of the unused class are transitive, and not shown by default.
    assert result.stdout == f"{case}/main.py:1:7: unused-class 'Class'\n"


@pytest.mark.parametrize("option", ["--exit-zero", "-e"])
def test_exit_zero(option: str) -> None:
    case = CASES_DIR / "function"

    result = run(case, args=[option])

    # The findings are still printed.
    assert result.exit_code == 0
    assert result.stdout == f"{case}/main.py:1:5: unused-function 'function'\n"


def test_exit_zero_error() -> None:
    # An error still exits with its own status.
    result = run(CASES_DIR / "function", exit_zero=True, jobs=0)

    assert result.exit_code == 2


def test_file_path() -> None:
    # Only the given file is checked, not the other files next to it.
    case = CASES_DIR / "package" / "pkg"

    result = run(case / "module.py")

    assert result.exit_code == 1
    assert result.stdout == f"{case}/module.py:1:5: unused-function 'function'\n"


@pytest.mark.skipif(os.name != "posix", reason="requires POSIX directory permissions")
@pytest.mark.parametrize(
    ("paths", "show_files", "exit_zero", "exit_code"),
    [
        (["."], False, False, 1),
        (["private"], False, False, 1),
        ([".", "private"], False, False, 1),
        (["."], False, True, 0),
        (["."], True, False, 1),
        (["."], True, True, 0),
    ],
)
def test_unreadable_directory(
    tmp_path: Path,
    paths: list[str],
    show_files: bool,  # noqa: FBT001
    exit_zero: bool,  # noqa: FBT001
    exit_code: int,
) -> None:
    private = tmp_path / "private"
    private.mkdir()
    (private / "hidden.py").write_text("def hidden(): pass\n")
    (tmp_path / "visible.py").write_text("def visible(): pass\n")
    private.chmod(0)
    try:
        try:
            next(private.iterdir(), None)
        except PermissionError as error:
            diagnostic = f"private:1:1: io-error '{error.strerror} (os error {error.errno})'\n"
        else:
            pytest.skip("the current process can enumerate the directory")

        result = run(*paths, show_files=show_files, exit_zero=exit_zero, cwd=tmp_path)
    finally:
        private.chmod(0o700)

    assert result.exit_code == exit_code
    if show_files:
        assert result.stdout == "visible.py\n"
        assert result.stderr == diagnostic
    else:
        visible_finding = "visible.py:1:5: unused-function 'visible'\n" if "." in paths else ""
        assert result.stdout == diagnostic + visible_finding
        assert result.stderr == ""


def test_gitignored_given_directory() -> None:
    # A directory that git ignores is still checked when it is given directly, as with ruff and ty.
    result = run("main.py", "generated", cwd=CASES_DIR / "gitignore")

    # `used_by_ignored` is used by the ignored file.
    assert result.exit_code == 1
    assert (
        result.stdout == "main.py:5:5: unused-function 'used_by_kept'\nmain.py:9:5: unused-function 'used_by_nested'\n"
    )


def test_gitignored_given_directory_parent(tmp_path: Path) -> None:
    # A directory under one that git ignores is checked when it is given directly.
    (tmp_path / ".git").mkdir()
    (tmp_path / ".gitignore").write_text("/ignored\n")
    shutil.copytree(CASES_DIR / "function", tmp_path / "ignored" / "function")

    result = run(tmp_path / "ignored" / "function")

    assert result.exit_code == 1
    assert result.stdout == f"{tmp_path}/ignored/function/main.py:1:5: unused-function 'function'\n"


def test_default_excluded_given_directory() -> None:
    # A directory that is excluded by default is still checked when it is given directly.
    result = run("main.py", "node_modules", cwd=CASES_DIR / "default_excluded")

    assert result.exit_code == 0
    assert result.stdout == ""


def test_syntax_error() -> None:
    # A file that does not parse is reported, and the rest of the project is still checked.
    case = CASES_DIR / "syntax_error"

    result = run(case)

    assert result.exit_code == 1
    assert result.stdout == (
        f"{case}/bad.py:7:7: invalid-syntax 'Simple statements must be separated by newlines or semicolons'\n"
        f"{case}/good.py:1:5: unused-function 'unused'\n"
    )


@pytest.mark.parametrize(
    ("name", "error"),
    [
        ("undecodable.txt", "(unicode error) 'euc-jp' codec can't decode the source"),
        ("unknown_encoding.txt", "unknown encoding: unknown-codec"),
    ],
)
def test_undecodable(name: str, error: str) -> None:
    # A file that does not decode with the encoding it declares, or that declares an encoding that does
    # not exist, is a syntax error, as in Python. The files are not named `.py`, so that the cases, which
    # read every `.py` file, do not read them, and a file that is given directly is checked whatever its
    # name.
    path = CASES_DIR / "syntax_error" / name

    result = run(path)

    assert result.exit_code == 1
    assert result.stdout == f"{path}:1:1: invalid-syntax '{error}'\n"


def test_linked_module(tmp_path: Path) -> None:
    # A link to a file is imported by its own name. What is used through it is used in the file that it
    # links to as well, since they are one source.
    (tmp_path / "impl.py").write_text("def run():\n    return 7\n\n\ndef unused():\n    return 0\n")
    try:
        (tmp_path / "api.py").symlink_to("impl.py")
    except OSError:
        pytest.skip("the file system does not support links")
    (tmp_path / "main.py").write_text("from api import run\n\nrun()\n")

    result = run(".", cwd=tmp_path)

    assert result.exit_code == 1
    assert result.stdout == "api.py:5:5: unused-function 'unused'\nimpl.py:5:5: unused-function 'unused'\n"


@pytest.mark.parametrize("name", ["missing.py", "missing", "missing/module.py", "missing/../main.py"])
def test_missing_path(name: str) -> None:
    # A given path that does not exist, whether a file or a directory, is reported as a file that
    # cannot be read, as with ruff, and the rest of the project is still checked. A path through a
    # directory that does not exist does not exist either, even when a `..` leads back out of it.
    case = CASES_DIR / "method"
    missing = case / name

    result = run(missing, case)

    assert result.exit_code == 1
    assert result.stdout == (
        f"{case}/main.py:1:7: unused-class 'Class'\n{missing}:1:1: io-error 'No such file or directory (os error 2)'\n"
    )


def test_syntax_warning() -> None:
    # The warnings of parsing, such as for an invalid escape sequence, are not shown. Pytest records the
    # warnings itself, so they are recorded here to see them.
    case = CASES_DIR / "syntax_warning"

    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        result = run(case)

    assert result.exit_code == 1
    assert result.stdout == f"{case}/main.py:1:1: unused-variable 'PATTERN'\n"
    assert result.stderr == ""
    assert caught == []


def test_jobs_short_option() -> None:
    # Every run of a case passes `--jobs`, so only the short option is left to check.
    case = CASES_DIR / "function"

    result = run(case, args=["-j", "1"])

    assert result.exit_code == 1
    assert result.stdout == f"{case}/main.py:1:5: unused-function 'function'\n"


def test_invalid_jobs() -> None:
    result = run(CASES_DIR / "function", jobs=0)

    assert result.exit_code == 2
    assert result.stdout == ""
    # The message is colored in some terminals, so only a part of it that has no color is checked.
    assert "the number of jobs must be at least 1" in result.stderr


def test_several_threads(tmp_path: Path) -> None:
    # The files are analyzed by several threads at once, which finds the same as one thread.
    project = tmp_path / "project"
    for index in range(4):
        shutil.copytree(CASES_DIR, project / f"copy_{index}", ignore=shutil.ignore_patterns(".unref_cache"))

    # Both runs must do the analysis, even when the files are old enough to reuse.
    one = run(project, jobs=1, show_transitive=True, cache_dir=tmp_path / "one")
    several = run(project, jobs=4, show_transitive=True, cache_dir=tmp_path / "several")

    assert one.exit_code == 1
    assert one.stdout
    assert several.stdout == one.stdout


@pytest.mark.parametrize(
    ("ignore_file", "config"),
    [(".gitignore", "unref.toml"), ("unused.gitignore", "pyproject.toml")],
)
def test_pattern_through_given_directory(tmp_path: Path, ignore_file: str, config: str) -> None:
    # A pattern that matches what is under a directory given directly, only through the directory, does
    # not count, whether git ignores it or it is excluded.
    (tmp_path / ".git").mkdir()
    (tmp_path / ignore_file).write_text("generated/**\n")
    write_config(tmp_path, '[tool.unref]\nexclude = ["generated/**"]\n', config)
    (tmp_path / "generated").mkdir()
    (tmp_path / "generated" / "module.py").write_text("def function():\n    pass\n")

    given = run("generated", cwd=tmp_path)
    whole = run(cwd=tmp_path)

    assert given.stdout == "generated/module.py:1:5: unused-function 'function'\n"
    assert whole.stdout == ""


def test_timings() -> None:
    # The hidden option prints the wall time of each phase to the standard error, and changes nothing else.
    case = CASES_DIR / "method"

    result = run(case, timings=True, no_cache=True)

    assert result.exit_code == 1
    assert result.stdout == f"{case}/main.py:1:7: unused-class 'Class'\n"
    phases = [line.rsplit(maxsplit=2)[0] for line in result.stderr.splitlines()]
    assert phases == [
        "discovery",
        "parse and walk",
        "module names and sibling imports",
        "symbols and class hierarchy",
        "TypedDict and enum attributes, classes",
        "framework rules",
        "uses",
        "roots",
        "graph reachability",
        "transitive findings",
        "findings",
        "total",
    ]
    assert all(line.endswith(" ms") for line in result.stderr.splitlines())


def _project(directory: Path) -> Path:
    shutil.copytree(CASES_DIR / "function", directory)
    return directory


def test_cache_default(tmp_path: Path) -> None:
    project = _project(tmp_path / "project")

    result = run(cwd=project)

    assert result.exit_code == 1
    assert (project / ".unref_cache" / ".gitignore").read_text() == "*\n"


def test_cache_default_at_root(tmp_path: Path) -> None:
    # The cache is at the root of the project even when run from a directory under it.
    project = _project(tmp_path / "project")
    write_config(project, "[tool.unref]\n", "pyproject.toml")
    (project / "sub").mkdir()

    result = run(cwd=project / "sub")

    assert result.exit_code == 1
    assert (project / ".unref_cache" / ".gitignore").is_file()
    assert not (project / "sub" / ".unref_cache").exists()


def test_cache_same_findings(tmp_path: Path) -> None:
    project = _project(tmp_path / "project")

    cold = run(cwd=project)
    warm = run(cwd=project)
    uncached = run(no_cache=True, cwd=project)

    assert cold == warm == uncached


def test_no_cache(tmp_path: Path) -> None:
    project = _project(tmp_path / "project")

    result = run(no_cache=True, cwd=project)

    assert result.exit_code == 1
    assert not (project / ".unref_cache").exists()


def test_cache_dir(tmp_path: Path) -> None:
    project = _project(tmp_path / "project")

    result = run(cache_dir="other", cwd=project)

    assert result.exit_code == 1
    assert (project / "other" / ".gitignore").is_file()
    assert not (project / ".unref_cache").exists()


def test_no_cache_wins_over_cache_dir(tmp_path: Path) -> None:
    project = _project(tmp_path / "project")
    write_config(project, '[tool.unref]\ncache-dir = "configured"\n', "pyproject.toml")

    result = run(no_cache=True, cache_dir="other", cwd=project)

    assert result.exit_code == 1
    assert sorted(path.name for path in project.iterdir()) == ["main.py", "pyproject.toml"]


def test_cache_dir_from_subdirectory(tmp_path: Path) -> None:
    # A relative `--cache-dir` is taken from the current directory, not from the project root.
    project = _project(tmp_path / "project")
    write_config(project, "[tool.unref]\n", "pyproject.toml")
    (project / "sub").mkdir()

    result = run(cache_dir="other", cwd=project / "sub")

    assert result.exit_code == 1
    assert (project / "sub" / "other" / ".gitignore").is_file()
    assert not (project / "other").exists()
    assert not (project / ".unref_cache").exists()


def test_cache_dir_is_not_checked(tmp_path: Path) -> None:
    project = _project(tmp_path / "project")
    run(cwd=project)

    result = run(show_files=True, cwd=project)

    assert result.stdout == "main.py\n"


def test_cache_unusable(tmp_path: Path) -> None:
    # A cache that cannot be written never fails the check.
    project = _project(tmp_path / "project")
    (project / "blocked").write_text("")

    result = run(cache_dir="blocked/cache", cwd=project)

    assert result.exit_code == 1
    assert result.stdout == "main.py:1:5: unused-function 'function'\n"


def test_timings_path(tmp_path: Path) -> None:
    project = _project(tmp_path / "project")

    cold = run(timings=True, cwd=project)
    unchanged = run(timings=True, cwd=project)
    uncached = run(timings=True, no_cache=True, cwd=project)

    assert "cache: cold\n" in cold.stderr
    assert "cache: unchanged\n" in unchanged.stderr
    assert "cache:" not in uncached.stderr
