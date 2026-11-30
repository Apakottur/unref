#!/usr/bin/env python
"""
Write the report of the comparison with main in the description of its pull request.

Run with `uv run --only-group dev scripts/publish_report.py DIRECTORY HEAD_SHA RUN_URL`. The directory holds the
artifact of the CI run: `report.md`, and `number`, the number of the pull request. The environment holds
`GITHUB_REPOSITORY` and `GITHUB_TOKEN`, which can write to the pull requests of the repository.

The artifact can come from a fork, so the number and the report are untrusted.
"""

import os
import re
from pathlib import Path
from typing import Annotated

import httpx
import typer

# The report is between these markers, so that the report of a later run replaces it.
_START = "<!-- unref-report:start -->"
_END = "<!-- unref-report:end -->"
# The most characters that a description on GitHub holds.
_MAX_LENGTH = 65536

app = typer.Typer(add_completion=False)


def _describe(body: str, report: str) -> str:
    """Return the description with the report in place of the earlier one, or at the end if there is none."""
    before, _, rest = body.partition(_START)
    after = rest.partition(_END)[2]
    # A report that held a marker would end its own section early.
    report = report.replace(_START, "").replace(_END, "").strip()
    section = f"{_START}\n\n{report}\n\n{_END}"
    return "\n\n".join(part for part in (before.strip(), section) if part) + after.rstrip()


@app.command()
def main(
    directory: Annotated[Path, typer.Argument(help="The directory of the artifact of the CI run.")],
    head_sha: Annotated[str, typer.Argument(help="The commit that the CI run checked.")],
    run_url: Annotated[str, typer.Argument(help="The page of the CI run.")],
) -> None:
    """Write the report in the description of its pull request."""
    report_file = directory / "report.md"
    report = report_file.read_text() if report_file.exists() else ""
    if not report.strip():
        print("The run has no report.")
        return

    number = (directory / "number").read_text().strip()
    if not re.fullmatch(r"[0-9]{1,20}", number):
        print(f"Not a pull request number: {number[:20]!r}")
        raise typer.Exit(1)

    with httpx.Client(
        base_url=f"https://api.github.com/repos/{os.environ['GITHUB_REPOSITORY']}/pulls",
        headers={"Authorization": f"Bearer {os.environ['GITHUB_TOKEN']}", "Accept": "application/vnd.github+json"},
        timeout=30,
    ) as github:
        pull_request = github.get(f"/{number}").raise_for_status().json()

        # A run of a fork could name any pull request, so the head of the pull request must be the commit of the
        # run. A newer push to the pull request skips the report, as the run of that push writes its own.
        if pull_request["head"]["sha"] != head_sha:
            print(f"The head of pull request #{number} is {pull_request['head']['sha']}, not {head_sha}.")
            return

        body = pull_request["body"] or ""
        description = _describe(body, report)
        if len(description) > _MAX_LENGTH:
            description = _describe(
                body,
                f"## Comparison\n\nThe report does not fit in the description. See the [summary of the run]({run_url}).",
            )
        github.patch(f"/{number}", json={"body": description}).raise_for_status()
        print(f"Wrote the report in the description of pull request #{number}.")


if __name__ == "__main__":
    app()
