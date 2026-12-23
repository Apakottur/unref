"""
Run the `unref` command as a user runs it, in a process of its own.
"""

import os
import sysconfig
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path

import shpyx

# The command that the tests run: the one installed in the environment of the tests, or another one,
# such as a debug build, that `UNREF_BINARY` names.
UNREF = Path(
    os.environ.get("UNREF_BINARY")
    or Path(sysconfig.get_path("scripts")) / ("unref.exe" if os.name == "nt" else "unref")
)


@dataclass(frozen=True)
class Result:
    """
    What a run of the command gives.

    Attributes:
        exit_code: The exit status.
        stdout: What it prints to its standard output.
        stderr: What it prints to its standard error.
    """

    exit_code: int
    stdout: str
    stderr: str

    @property
    def output(self) -> str:
        """Everything that it prints."""
        return self.stdout + self.stderr


def run(
    *paths: str | Path,
    config: str | Path | None = None,
    python: Path | None = None,
    jobs: int | None = None,
    exclude: Sequence[str] | None = None,
    extend_exclude: Sequence[str] | None = None,
    force_exclude: bool | None = None,
    respect_gitignore: bool | None = None,
    show_transitive: bool | None = None,
    output_format: str | None = None,
    show_files: bool = False,
    exit_zero: bool = False,
    cache: bool = False,
    timings: bool = False,
    version: bool = False,
    args: Sequence[str] = (),
    subcommand: str | None = "check",
    env: Mapping[str, str | None] | None = None,
    cwd: Path | None = None,
    binary: Path = UNREF,
) -> Result:
    """
    Run the command without caching unless the test opts in.

    Args:
        paths: The files and directories to check.
        config: The `--config` option.
        python: The `--python` option.
        jobs: The `--jobs` option.
        exclude: The patterns of the `--exclude` option, which is passed once for each.
        extend_exclude: The patterns of the `--extend-exclude` option, which is passed once for each.
        force_exclude: `--force-exclude` if True, `--no-force-exclude` if False.
        respect_gitignore: `--respect-gitignore` if True, `--no-respect-gitignore` if False.
        show_transitive: `--show-transitive` if True, `--no-show-transitive` if False.
        output_format: The `--output-format` option.
        show_files: The `--show-files` option.
        exit_zero: The `--exit-zero` option.
        cache: Omit `--no-cache` to exercise caching.
        timings: The `--timings` option.
        version: The `--version` option.
        args: Other arguments, as they are written on the command line, such as a short option.
        subcommand: The subcommand, or None to give the arguments to the command itself.
        env: Environment variables to set for the run, or to remove with None.
        cwd: The directory to run it in, or None for the current directory.
        binary: The executable of the command, which is the one that the tests run by default.

    Returns:
        What the run gives.
    """
    if version:
        # The version is an option of the command itself, not of its subcommands.
        result = shpyx.run([binary, "--version"], env=env, exec_dir=cwd, verify_return_code=False)
        return Result(exit_code=result.return_code, stdout=result.stdout, stderr=result.stderr)
    command: list[str | Path] = [binary]
    if subcommand is not None:
        command.append(subcommand)
        if not cache:
            command.append("--no-cache")
    values: dict[str, str | Path | int | None] = {
        "--config": config,
        "--python": python,
        "--jobs": jobs,
        "--output-format": output_format,
    }
    for option, value in values.items():
        if value is not None:
            command += [option, value if isinstance(value, Path) else str(value)]
    for option, patterns in (("--exclude", exclude), ("--extend-exclude", extend_exclude)):
        for pattern in patterns or ():
            command += [option, pattern]
    switches = {
        "force-exclude": force_exclude,
        "respect-gitignore": respect_gitignore,
        "show-transitive": show_transitive,
    }
    for name, switch in switches.items():
        if switch is not None:
            command.append(f"--{name}" if switch else f"--no-{name}")
    flags = {"--show-files": show_files, "--exit-zero": exit_zero, "--timings": timings}
    command += [flag for flag, given in flags.items() if given]
    command += [*args, *paths]

    result = shpyx.run(command, env=env, exec_dir=cwd, verify_return_code=False)
    return Result(exit_code=result.return_code, stdout=result.stdout, stderr=result.stderr)
