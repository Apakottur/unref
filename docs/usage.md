# Usage

## Command line

Run it with [`uvx`](https://docs.astral.sh/uv/):

```shell
$ uvx unref check
src/project/models.py:12:7: unused-class 'Account'
src/project/utils.py:40:5: unused-function 'parse_date'
```

`unref check` checks the current project by default. To check specific files or directories, pass their paths:

```shell
uvx unref check src scripts
```

`unref` exits with status 1 when it reports findings at the `error` level. Warnings do not affect the
exit status. Use `--exit-zero` to return status 0 even when findings are reported. See
[rules](rules.md) for what it reports and how to suppress a finding, and the
[CLI reference](cli.md) for its options.

## pre-commit and prek

Run `unref` as a [pre-commit](https://pre-commit.com/) or [prek](https://prek.j178.dev/) hook, alongside
[Ruff](https://docs.astral.sh/ruff/), which covers the unused imports and local variables that `unref`
leaves out:

```yaml
repos:
  - repo: https://github.com/astral-sh/ruff-pre-commit
    rev: v0.17.7
    hooks:
      - id: ruff-check
      - id: ruff-format
  - repo: https://github.com/Apakottur/unref-pre-commit
    rev: v0.8.0
    hooks:
      - id: unref
```

prek supports `.pre-commit-config.yaml`. You can also configure the same hooks in `prek.toml`:

```toml
[[repos]]
repo = "https://github.com/astral-sh/ruff-pre-commit"
rev = "v0.17.7"
hooks = [{ id = "ruff-check" }, { id = "ruff-format" }]

[[repos]]
repo = "https://github.com/Apakottur/unref-pre-commit"
rev = "v0.8.0"
hooks = [{ id = "unref" }]
```

Set `rev` to the [latest release](https://github.com/Apakottur/unref-pre-commit/releases), or let
`pre-commit autoupdate` or `prek autoupdate` update it.

The hook checks the whole project so that references across files are included, even when only a few
files have changed.

## Editors

`unref server` is a language server, which shows the findings in any editor that supports the
[Language Server Protocol](https://microsoft.github.io/language-server-protocol/). Configure the editor to
run it for Python files. In Neovim 0.11 or later, for example:

```lua
vim.lsp.config("unref", {
  cmd = { "unref", "server" },
  filetypes = { "python" },
  root_markers = { "pyproject.toml", ".git" },
})
vim.lsp.enable("unref")
```

The server checks the whole project when it starts, when a file is saved, and when the editor reports that
files changed on the disk. Unsaved edits do not count. Each workspace folder is checked as `unref check`
checks it when run there, with the same [configuration](configuration.md) and cache.

## GitHub Actions

With `--output-format github`, the findings show as annotations on the files of a pull request:

```yaml
jobs:
  unref:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7
      - uses: astral-sh/setup-uv@v10
      - run: uv sync
      - run: uvx unref check --output-format github
```

The optional `uv sync` step installs project dependencies so `unref` can read external base classes.
See [Python environment](configuration.md#python) for environment selection.
