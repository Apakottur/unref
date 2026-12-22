import importlib.metadata
import json
import shutil
from pathlib import Path

import pytest

from tests._cli._files import CASES_DIR, write_config
from tests._unref import run


def test_version() -> None:
    # The version is printed without checking anything.
    result = run(CASES_DIR / "function", version=True)

    assert result.exit_code == 0
    assert result.stdout == f"unref {importlib.metadata.version('unref')}\n"


def test_no_command() -> None:
    # Without a command, the help is printed, and the command fails.
    result = run(subcommand=None)

    assert result.exit_code == 2
    assert result.stdout == ""
    assert "Usage: unref <COMMAND>" in result.stderr
    assert "check  Check the given files and directories for dead code" in result.stderr


def test_path_without_command() -> None:
    # A path given without `check`, as before `check` was a command, points to `check`.
    result = run(args=["src"], subcommand=None)

    assert result.exit_code == 2
    assert result.stdout == ""
    assert "unrecognized subcommand 'src'" in result.stderr
    assert "tip: to check 'src', use 'unref check src'" in result.stderr


def test_misspelled_command() -> None:
    # A command close to `check` is suggested in its place, rather than checked as a path.
    result = run(args=["checks"], subcommand=None)

    assert result.exit_code == 2
    assert "tip: a similar subcommand exists: 'check'" in result.stderr
    assert "unref check checks" not in result.stderr


def test_output_format_github() -> None:
    case = CASES_DIR / "syntax_error"

    result = run(case, output_format="github")

    assert result.exit_code == 1
    assert result.stdout == (
        f"::error title=unref (invalid-syntax),file={case}/bad.py,line=7,col=7,endLine=7,endColumn=17::{case}/bad.py:7:7: "
        "invalid-syntax 'Simple statements must be separated by newlines or semicolons'\n"
        f"::error title=unref (unused-function),file={case}/good.py,line=1,col=5,endLine=1,endColumn=11::{case}/good.py:1:5: "
        "unused-function 'unused'\n"
    )


def test_output_format_github_escaped(tmp_path: Path) -> None:
    # A `%` is escaped everywhere, and a `,` or `:` only in the properties, where they separate the
    # properties from each other and from the message.
    case = tmp_path / "a,b:c%"
    shutil.copytree(CASES_DIR / "function", case)
    escaped = str(case).replace("%", "%25").replace(":", "%3A").replace(",", "%2C")

    result = run(case, output_format="github")

    assert result.exit_code == 1
    assert result.stdout == (
        f"::error title=unref (unused-function),file={escaped}/main.py,line=1,col=5,endLine=1,endColumn=13::"
        f"{str(case).replace('%', '%25')}/main.py:1:5: unused-function 'function'\n"
    )


def test_output_format_github_end(tmp_path: Path) -> None:
    # A finding ends just after the name that it is at, counted in characters, or else after the code or
    # the ignore comment that it is about.
    (tmp_path / "main.py").write_text(
        "def caf\u00e9():\n"
        "    pass\n"
        "\n"
        "\n"
        "def function():  # unref: ignore[unused-class, unknown]\n"
        "    pass\n"
        "\n"
        "\n"
        "variable = 1  # unref: ignore[unused-function]\n",
        encoding="utf-8",
    )

    result = run(tmp_path, output_format="github")

    assert result.exit_code == 1
    assert [line.split("::")[1] for line in result.stdout.splitlines()] == [
        f"error title=unref (unused-function),file={tmp_path}/main.py,line=1,col=5,endLine=1,endColumn=9",
        f"error title=unref (unused-function),file={tmp_path}/main.py,line=5,col=5,endLine=5,endColumn=13",
        f"error title=unref (unused-ignore-comment),file={tmp_path}/main.py,line=5,col=34,endLine=5,endColumn=46",
        f"error title=unref (ignore-comment-unknown-rule),file={tmp_path}/main.py,line=5,col=48,endLine=5,endColumn=55",
        f"error title=unref (unused-variable),file={tmp_path}/main.py,line=9,col=1,endLine=9,endColumn=9",
        f"error title=unref (unused-ignore-comment),file={tmp_path}/main.py,line=9,col=15,endLine=9,endColumn=47",
    ]


def test_output_format_json() -> None:
    # The file is absolute, and `noqa_row` is the line where an ignore comment ignores the finding.
    case = CASES_DIR / "syntax_error"

    result = run(case, output_format="json")

    assert result.exit_code == 1
    assert result.stdout.endswith("]\n")
    assert json.loads(result.stdout) == [
        {
            "cell": None,
            "code": "invalid-syntax",
            "end_location": {"column": 17, "row": 7},
            "filename": str((case / "bad.py").absolute()),
            "fix": None,
            "location": {"column": 7, "row": 7},
            "message": "Simple statements must be separated by newlines or semicolons",
            "noqa_row": None,
            "severity": "error",
            "url": "https://unref.readthedocs.io/en/latest/rules/#invalid-syntax",
        },
        {
            "cell": None,
            "code": "unused-function",
            "end_location": {"column": 11, "row": 1},
            "filename": str((case / "good.py").absolute()),
            "fix": None,
            "location": {"column": 5, "row": 1},
            "message": "Function 'unused' is unused",
            "noqa_row": 1,
            "severity": "error",
            "url": "https://unref.readthedocs.io/en/latest/rules/#unused-function",
        },
    ]


def test_output_format_json_relative(tmp_path: Path) -> None:
    # A file given relative to the current directory is absolute in the output.
    (tmp_path / "main.py").write_text("def function():\n    pass\n")

    result = run("main.py", cwd=tmp_path, output_format="json")

    assert [finding["filename"] for finding in json.loads(result.stdout)] == [str(tmp_path / "main.py")]


def test_output_format_json_empty(tmp_path: Path) -> None:
    (tmp_path / "main.py").write_text("print(1)\n")

    result = run(tmp_path, output_format="json")

    assert result.exit_code == 0
    assert result.stdout == "[]\n"


def test_output_format_json_notes() -> None:
    # The detail and the notes of a finding are in its message, and a revealed definition has no
    # `noqa_row`, as no ignore comment ignores it.
    case = CASES_DIR / "reveal_comment"

    result = run(case, output_format="json")

    (finding, *_) = json.loads(result.stdout)
    assert finding["message"] == (
        "'used' is used:\n"
        f"  {case}/main.py:20:1  name 'used' in module code\n"
        f"  {case}/main.py:21:9  name 'used' in module code"
    )
    assert finding["noqa_row"] is None


def test_output_format_json_config(tmp_path: Path) -> None:
    config = write_config(tmp_path, 'output-format = "json"\n')

    result = run(CASES_DIR / "function", config=config)

    assert result.exit_code == 1
    assert [finding["code"] for finding in json.loads(result.stdout)] == ["unused-function"]


def test_output_format_json_warning(tmp_path: Path) -> None:
    config = write_config(tmp_path, '[rules]\nunused-function = "warn"\n')

    result = run(CASES_DIR / "function", config=config, output_format="json")

    assert result.exit_code == 0
    assert [finding["severity"] for finding in json.loads(result.stdout)] == ["warning"]


def test_output_format_unknown() -> None:
    result = run(CASES_DIR / "function", output_format="xml")

    assert result.exit_code == 2
    assert result.stdout == ""
    # The message is colored in some terminals, so only a part of it that has no color is checked.
    assert "[possible values: concise, github, json]" in result.stderr


def test_output_format_config(tmp_path: Path) -> None:
    config = write_config(tmp_path, 'output-format = "github"\n')
    case = CASES_DIR / "function"

    result = run(case, config=config)

    assert result.exit_code == 1
    assert result.stdout == (
        f"::error title=unref (unused-function),file={case}/main.py,line=1,col=5,endLine=1,endColumn=13::"
        f"{case}/main.py:1:5: unused-function 'function'\n"
    )


def test_output_format_option_over_config(tmp_path: Path) -> None:
    # The command-line option takes precedence over the configuration file.
    config = write_config(tmp_path, 'output-format = "github"\n')
    case = CASES_DIR / "function"

    result = run(case, config=config, output_format="concise")

    assert result.exit_code == 1
    assert result.stdout == f"{case}/main.py:1:5: unused-function 'function'\n"


# The option or the configuration file shows the methods of the unused class, which are reached only from it.
@pytest.mark.parametrize(
    ("show_transitive", "content"),
    [pytest.param(True, "", id="option"), pytest.param(None, "show-transitive = true\n", id="config")],
)
def test_show_transitive(tmp_path: Path, show_transitive: bool | None, content: str) -> None:  # noqa: FBT001
    config = write_config(tmp_path, content)
    case = CASES_DIR / "method"

    result = run(case, config=config, show_transitive=show_transitive)

    assert result.exit_code == 1
    assert result.stdout == (
        f"{case}/main.py:1:7: unused-class 'Class'\n"
        f"{case}/main.py:2:9: unused-method 'method'\n"
        f"{case}/main.py:5:15: unused-method 'async_method'\n"
    )


def test_show_transitive_option_over_config(tmp_path: Path) -> None:
    # The command-line option takes precedence over the configuration file.
    config = write_config(tmp_path, "show-transitive = true\n")
    case = CASES_DIR / "method"

    result = run(case, config=config, show_transitive=False)

    assert result.exit_code == 1
    assert result.stdout == f"{case}/main.py:1:7: unused-class 'Class'\n"


def test_rule_warn(tmp_path: Path) -> None:
    # A finding of a rule that is a warning is marked as one, and the command does not fail for it.
    config = write_config(tmp_path, '[rules]\nunused-function = "warn"\n')
    case = CASES_DIR / "function"

    result = run(case, config=config)

    assert result.exit_code == 0
    assert result.stdout == f"{case}/main.py:1:5: warning: unused-function 'function'\n"


def test_rule_warn_github(tmp_path: Path) -> None:
    config = write_config(tmp_path, '[rules]\nunused-function = "warn"\n')
    case = CASES_DIR / "function"

    result = run(case, config=config, output_format="github")

    assert result.exit_code == 0
    assert result.stdout == (
        f"::warning title=unref (unused-function),file={case}/main.py,line=1,col=5,endLine=1,endColumn=13::"
        f"{case}/main.py:1:5: unused-function 'function'\n"
    )


def test_rule_warn_with_error(tmp_path: Path) -> None:
    # The command fails for the findings of the other rules.
    config = write_config(tmp_path, '[rules]\nunused-method = "warn"\n')
    case = CASES_DIR / "method"

    result = run(case, config=config, show_transitive=True)

    assert result.exit_code == 1
    assert result.stdout == (
        f"{case}/main.py:1:7: unused-class 'Class'\n"
        f"{case}/main.py:2:9: warning: unused-method 'method'\n"
        f"{case}/main.py:5:15: warning: unused-method 'async_method'\n"
    )


def test_rule_ignore(tmp_path: Path) -> None:
    # The findings of a rule that is ignored are not printed. The methods of the class are reached only
    # from it, so they are not printed either.
    config = write_config(tmp_path, '[rules]\nunused-class = "ignore"\n')
    case = CASES_DIR / "method"

    result = run(case, config=config)

    assert result.exit_code == 0
    assert result.output == ""
