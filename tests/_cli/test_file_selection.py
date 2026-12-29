"""
The options that select the files to check: `--exclude`, `--extend-exclude`, `--force-exclude`,
`--respect-gitignore` and `--show-files`.
"""

from pathlib import Path

import pytest

from tests._cli._files import CASES_DIR, write_config
from tests._unref import run

_EXCLUDE = CASES_DIR / "exclude"
_GITIGNORE = CASES_DIR / "gitignore"


def _files(*names: str) -> str:
    """What `--show-files` prints for the given files."""
    return "".join(f"{name}\n" for name in names)


def test_show_files() -> None:
    result = run(show_files=True, cwd=_EXCLUDE)

    # The files are printed even though some of them have findings.
    assert result.exit_code == 0
    assert result.stdout == _files("main.py", "pkg/generated/module.py")


def test_show_files_given_paths() -> None:
    result = run("single.py", "pkg", show_files=True, cwd=_EXCLUDE)

    assert result.exit_code == 0
    assert result.stdout == _files("pkg/generated/module.py", "single.py")


def test_show_files_missing_path() -> None:
    # A given path that does not exist is reported, as by a check, rather than listed.
    result = run("missing.py", "single.py", show_files=True, cwd=_EXCLUDE)

    assert result.exit_code == 1
    assert result.stdout == _files("single.py")
    assert result.stderr == "missing.py:1:1: io-error 'No such file or directory (os error 2)'\n"


def test_show_files_force_excluded_missing_path() -> None:
    # A path that is excluded is left out before it is looked up.
    result = run("missing.py", show_files=True, force_exclude=True, exclude=["missing.py"], cwd=_EXCLUDE)

    assert result.exit_code == 0
    assert result.stdout == ""
    assert result.stderr == ""


@pytest.mark.parametrize(
    "exclude",
    [
        pytest.param(["pkg,missing"], id="comma-separated"),
        pytest.param(["pkg", "missing"], id="repeated"),
    ],
)
def test_exclude_replaces_config(exclude: list[str]) -> None:
    result = run(show_files=True, exclude=exclude, cwd=_EXCLUDE)

    assert result.exit_code == 0
    assert result.stdout == _files("generated/deep/module.py", "generated/module.py", "main.py", "single.py")


def test_extend_exclude_adds_to_config() -> None:
    result = run(show_files=True, extend_exclude=["pkg"], cwd=_EXCLUDE)

    assert result.exit_code == 0
    assert result.stdout == _files("main.py")


def test_exclude_and_extend_exclude() -> None:
    result = run(show_files=True, exclude=["generated"], extend_exclude=["**/deep"], cwd=_EXCLUDE)

    assert result.exit_code == 0
    assert result.stdout == _files("main.py", "pkg/generated/module.py", "single.py")


def test_extend_exclude_negation() -> None:
    # A `!` pattern brings back what the configuration excludes.
    result = run(show_files=True, extend_exclude=["!single.py"], cwd=_EXCLUDE)

    assert result.exit_code == 0
    assert result.stdout == _files("main.py", "pkg/generated/module.py", "single.py")


def test_exclude_relative_to_current_directory() -> None:
    # The patterns of the configuration are relative to the project root, those of the command line to
    # the current directory: `generated` is the one under `pkg`.
    result = run(show_files=True, extend_exclude=["generated"], cwd=_EXCLUDE / "pkg")

    assert result.exit_code == 0
    assert result.stdout == _files("../main.py")


@pytest.mark.parametrize(
    ("pattern", "cwd", "expected"),
    [
        pytest.param(
            "{root}/pkg",
            _EXCLUDE,
            ["generated/deep/module.py", "generated/module.py", "main.py", "single.py"],
            id="from-root",
        ),
        pytest.param(
            "{root}/pkg/generated/",
            _EXCLUDE / "pkg",
            ["../generated/deep/module.py", "../generated/module.py", "../main.py", "../single.py"],
            id="from-subdirectory",
        ),
    ],
)
def test_exclude_absolute_path(pattern: str, cwd: Path, expected: list[str]) -> None:
    # An absolute path under the project root is taken as that path, wherever it is given from.
    result = run(show_files=True, exclude=[pattern.format(root=_EXCLUDE.resolve())], cwd=cwd)

    assert result.exit_code == 0
    assert result.stdout == _files(*expected)


def test_exclude_references_do_not_count() -> None:
    result = run(exclude=["single.py"], cwd=_EXCLUDE)

    # `used_by_excluded` is only used by the excluded `generated/module.py`.
    assert result.exit_code == 1
    assert result.stdout == (
        "generated/deep/module.py:1:5: unused-function 'function'\n"
        "generated/module.py:4:5: unused-function 'function'\n"
        "main.py:1:5: unused-function 'function'\n"
        "pkg/generated/module.py:2:5: unused-function 'nested'\n"
    )


@pytest.mark.parametrize(
    ("force_exclude", "content"),
    [
        pytest.param(True, "", id="option"),
        pytest.param(None, "force-exclude = true\n", id="config"),
    ],
)
def test_force_exclude(tmp_path: Path, force_exclude: bool | None, content: str) -> None:  # noqa: FBT001
    config = write_config(tmp_path, 'exclude = ["generated", "single.py"]\n' + content)

    result = run(
        "single.py",
        "generated/deep",
        "main.py",
        config=config,
        show_files=True,
        force_exclude=force_exclude,
        cwd=_EXCLUDE,
    )

    # `generated/deep` is left out through the excluded directory above it.
    assert result.exit_code == 0
    assert result.stdout == _files("main.py")


def test_no_force_exclude_over_config(tmp_path: Path) -> None:
    config = write_config(tmp_path, 'exclude = ["single.py"]\nforce-exclude = true\n')

    result = run("single.py", config=config, show_files=True, force_exclude=False, cwd=_EXCLUDE)

    assert result.exit_code == 0
    assert result.stdout == _files("single.py")


def test_force_exclude_gitignored(tmp_path: Path) -> None:
    config = write_config(tmp_path)

    result = run(
        "generated",
        "scratch_one.py",
        "scratch_kept.py",
        "nested/scratch_nested.py",
        config=config,
        show_files=True,
        force_exclude=True,
        cwd=_GITIGNORE,
    )

    assert result.exit_code == 0
    assert result.stdout == _files("nested/scratch_nested.py", "scratch_kept.py")


def test_force_exclude_default_excluded() -> None:
    result = run("main.py", "node_modules", show_files=True, force_exclude=True, cwd=CASES_DIR / "default_excluded")

    assert result.exit_code == 0
    assert result.stdout == _files("main.py")


@pytest.mark.parametrize(
    ("respect_gitignore", "content"),
    [
        pytest.param(False, "", id="option"),
        pytest.param(None, "respect-gitignore = false\n", id="config"),
    ],
)
def test_no_respect_gitignore(tmp_path: Path, respect_gitignore: bool | None, content: str) -> None:  # noqa: FBT001
    config = write_config(tmp_path, content)

    result = run(config=config, show_files=True, respect_gitignore=respect_gitignore, cwd=_GITIGNORE)

    assert result.exit_code == 0
    assert result.stdout == _files(
        "generated/use.py", "main.py", "nested/scratch_nested.py", "scratch_kept.py", "scratch_one.py"
    )


def test_respect_gitignore_over_config(tmp_path: Path) -> None:
    config = write_config(tmp_path, "respect-gitignore = false\n")

    result = run(config=config, show_files=True, respect_gitignore=True, cwd=_GITIGNORE)

    assert result.exit_code == 0
    assert result.stdout == _files("main.py", "nested/scratch_nested.py", "scratch_kept.py")


def test_force_exclude_without_respect_gitignore(tmp_path: Path) -> None:
    config = write_config(tmp_path)

    result = run(
        "scratch_one.py", config=config, show_files=True, force_exclude=True, respect_gitignore=False, cwd=_GITIGNORE
    )

    assert result.exit_code == 0
    assert result.stdout == _files("scratch_one.py")


def _repository(directory: Path, git: Path | None = None) -> Path:
    """
    Make a git repository with a file to check and a scratch file, and return its root.

    Args:
        directory: The directory to make it in.
        git: The directory that holds the files of the repository, or None for its `.git` directory.
    """
    root = directory / "repository"
    (root / "pkg").mkdir(parents=True)
    for name in ["main.py", "scratch.py", "pkg/scratch.py"]:
        (root / name).write_text("")
    if git is None:
        git = root / ".git"
    (git / "info").mkdir(parents=True)
    return root


def _global_ignore(directory: Path, content: str) -> dict[str, str | None]:
    """
    Write a global ignore file, the `core.excludesFile` of a git configuration of its own.

    Returns:
        The environment variables that make git, and unref, read it.
    """
    ignore = directory / "global_ignore"
    ignore.write_text(content)
    config = directory / "gitconfig"
    config.write_text(f'[core]\n\texcludesFile = "{ignore.as_posix()}"\n')
    return {"GIT_CONFIG_GLOBAL": str(config), "XDG_CONFIG_HOME": str(directory), "HOME": str(directory)}


@pytest.mark.parametrize(
    ("pattern", "expected"),
    [
        pytest.param("scratch.py\n", ["main.py"], id="any-depth"),
        # Its patterns are relative to the root of the repository.
        pytest.param("/scratch.py\n", ["main.py", "pkg/scratch.py"], id="anchored"),
    ],
)
def test_respect_info_exclude(tmp_path: Path, pattern: str, expected: list[str]) -> None:
    root = _repository(tmp_path)
    (root / ".git/info/exclude").write_text(pattern)

    result = run(show_files=True, env=_global_ignore(tmp_path, ""), cwd=root)

    assert result.exit_code == 0
    assert result.stdout == _files(*expected)


def test_respect_info_exclude_of_worktree(tmp_path: Path) -> None:
    # The `.git` of a worktree is a file that points to its own directory, whose `commondir` names the
    # directory of the main repository, which holds `info/exclude`.
    common = tmp_path / "main.git"
    root = _repository(tmp_path, git=common)
    own = common / "worktrees/repository"
    own.mkdir(parents=True)
    (own / "commondir").write_text("../..\n")
    (root / ".git").write_text(f"gitdir: {own}\n")
    (common / "info/exclude").write_text("scratch.py\n")

    result = run(show_files=True, env=_global_ignore(tmp_path, ""), cwd=root)

    assert result.exit_code == 0
    assert result.stdout == _files("main.py")


def test_respect_global_ignore(tmp_path: Path) -> None:
    root = _repository(tmp_path)

    result = run(show_files=True, env=_global_ignore(tmp_path, "scratch.py\n"), cwd=root)

    assert result.exit_code == 0
    assert result.stdout == _files("main.py")


def test_gitignore_overrides_info_exclude_and_global_ignore(tmp_path: Path) -> None:
    # As in git, `.gitignore` comes before `info/exclude`, which comes before the global ignore file.
    root = _repository(tmp_path)
    (root / ".git/info/exclude").write_text("!scratch.py\nmain.py\n")
    (root / "pkg/.gitignore").write_text("!scratch.py\n")

    result = run(show_files=True, env=_global_ignore(tmp_path, "*.py\n"), cwd=root)

    assert result.exit_code == 0
    assert result.stdout == _files("pkg/scratch.py", "scratch.py")


def test_force_exclude_nested_gitignore(tmp_path: Path) -> None:
    # Each file follows the ignore files above it only, not those of a sibling directory.
    root = _repository(tmp_path)
    (root / ".gitignore").write_text("scratch.py\n")
    for name in ["ignored", "kept", "kept/deep"]:
        (root / name).mkdir()
        for file in ["main.py", "scratch.py"]:
            (root / name / file).write_text("")
    (root / "ignored/.gitignore").write_text("main.py\n")
    (root / "kept/.gitignore").write_text("!scratch.py\n")
    (root / "kept/deep/.gitignore").write_text("scratch.py\n")

    result = run(
        "ignored/main.py",
        "ignored/scratch.py",
        "kept/deep/main.py",
        "kept/deep/scratch.py",
        "kept/main.py",
        "kept/scratch.py",
        "pkg/scratch.py",
        show_files=True,
        force_exclude=True,
        env=_global_ignore(tmp_path, ""),
        cwd=root,
    )

    assert result.exit_code == 0
    assert result.stdout == _files("kept/deep/main.py", "kept/main.py", "kept/scratch.py")


def test_force_exclude_nested_repository(tmp_path: Path) -> None:
    # The ignore files of the outer repository do not apply in the nested one, or outside of both.
    root = _repository(tmp_path)
    nested = _repository(root / "pkg")
    (root / ".gitignore").write_text("pkg/\n")
    (nested / ".git/info/exclude").write_text("scratch.py\n")
    (tmp_path / "scratch.py").write_text("")

    result = run(
        "../scratch.py",
        "main.py",
        "pkg/repository/main.py",
        "pkg/repository/pkg",
        "pkg/repository/scratch.py",
        "pkg/scratch.py",
        "scratch.py",
        show_files=True,
        force_exclude=True,
        env=_global_ignore(tmp_path, ""),
        cwd=root,
    )

    assert result.exit_code == 0
    assert result.stdout == _files("../scratch.py", "main.py", "pkg/repository/main.py", "scratch.py")
