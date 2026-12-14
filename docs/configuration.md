# Configuration

`unref` reads the `[tool.unref]` table of the closest `pyproject.toml`, from the current directory up:

```toml
[tool.unref]
used-decorators = ["app.command", "app.route"]
exclude = ["generated"]
```

As with ty, the project root is the directory of the closest `pyproject.toml` with a `[tool.unref]`
table, or else of the closest `pyproject.toml`. Its paths are relative to the project root, which is
checked by default.

Another file can be given with `--config`. In a file not named `pyproject.toml`, the options are at the
top level. Its paths are relative to the current directory, as in Ruff.

## Options

### `used-names`

Names that count as used, such as those a framework looks up. Patterns, with `*`, `?` and `[abc]`.

**Default value**: `[]`

**Type**: `list[str]`

**Example usage**:

```toml
[tool.unref]
used-names = ["handle_*", "visit_*"]
```

### `used-decorators`

Decorators that make what they decorate count as used, such as a route or a command. A decorator is its
full dotted name as written, without the `@`. Arguments are ignored: `app.command` covers
`@app.command("name")`, but not `@command`.

**Default value**: `[]`

**Type**: `list[str]`

**Example usage**:

```toml
[tool.unref]
used-decorators = ["app.command"]
```

### `exclude`

Files and directories that are not checked, and whose references do not count. Patterns in the syntax of
`.gitignore`, anchored at the project root, as [ty's `exclude`](https://docs.astral.sh/ty/exclusions/):

**Default value**: `[]`

**Type**: `list[str]`

**Example usage**:

```toml
[tool.unref]
exclude = ["generated", "scripts/legacy.py", "**/fixtures/"]
```

As with ty, common directories such as `.git`, `.venv`, `dist` and `node_modules` are always left out
first, and so are the files that git ignores. `!pattern` brings one back: `exclude = ["!**/dist/"]`. A
path given to `unref` directly is checked unless [`force-exclude`](#force-exclude) is set.

An excluded file's references do not count either: a definition that only an excluded file uses is
reported as unused. `--show-files` prints the files that are checked.

### `force-exclude`

Leave out the files and directories given to `unref` directly when they are excluded or git ignores
them, as [Ruff's option](https://docs.astral.sh/ruff/settings/#force-exclude).

**Default value**: `false`

**Type**: `bool`

**Example usage**:

```toml
[tool.unref]
force-exclude = true
```

### `respect-gitignore`

Leave out the files and directories that git ignores, as
[Ruff's option](https://docs.astral.sh/ruff/settings/#respect-gitignore): those of the `.gitignore` files,
the `.git/info/exclude` file of the repository and the global ignore file of `core.excludesFile`.

**Default value**: `true`

**Type**: `bool`

**Example usage**:

```toml
[tool.unref]
respect-gitignore = false
```

### `python`

The Python environment or interpreter of the project, as [ty's `--python`](https://docs.astral.sh/ty/reference/cli/):
a virtual environment, an interpreter, or a `sys.prefix`. A base class from a package installed there,
such as `pydantic.BaseModel`, is followed through its source, so the members it defines count as used.
Nothing is imported or run.

**Default value**: `null`

**Type**: `str`

**Example usage**:

```toml
[tool.unref]
python = ".venv"
```

Without it, the environment is the first of these that exists, in this order:

1. The active virtual environment, unless it is the one that `unref` is installed in, such as that of a
   pre-commit or prek hook.
2. The active Conda or Pixi environment, unless it is the base one.
3. The `.venv` of the project root.
4. The base Conda environment, if it is active.
5. The virtual environment that `unref` is installed in.
6. The first `python3` or `python` on the `PATH`.

This is the order of ty, with the fifth added.

A package that a class inherits from and that is not found there is listed in a warning, as the results
may then be wrong. The [`import-not-found`](rules.md#import-not-found) rule makes it an error.

### `dummy-variable-rgx`

Names of variables that are unused on purpose, where Python needs a name to bind, such as an unpacking: `key, _rest = pair()`. Same option and default as
[Ruff's](https://docs.astral.sh/ruff/settings/#lint_dummy-variable-rgx), which matches `_`, `__` and
`_rest`.

**Default value**: `"^(_+|(_+[a-zA-Z0-9_]*[a-zA-Z0-9]+?))$"`

**Type**: `str`

**Example usage**:

```toml
[tool.unref]
dummy-variable-rgx = "^_$|^unused_"
```

### `frameworks`

Frameworks whose built-in rules apply, see [Frameworks](frameworks.md). A framework that is not listed
keeps its default. In a file that is not `pyproject.toml`, the table is `[frameworks]`.

**Default value**: `true` for every framework

**Type**: `dict[str, bool | dict]`

**Example usage**:

```toml
[tool.unref.frameworks]
unittest = false
```

### `rules`

The level of each [rule](rules.md#what-is-reported), by its code.

- `error`: the findings are printed, and `unref` exits with status 1.
- `warn`: the findings are printed as warnings, which do not change the exit status.
- `ignore`: the findings are not printed.

**Default value**: differs between rules, see [Rules](rules.md#what-is-reported)

**Type**: `dict[str, "error" | "warn" | "ignore"]`

**Example usage**:

```toml
[tool.unref.rules]
import-not-found = "error"
unused-variable = "warn"
unused-ignore-comment = "ignore"
```

### `output-format`

How the findings are printed, as [Ruff's option](https://docs.astral.sh/ruff/settings/#output-format).

- `concise`: one line for each finding, `src/app.py:40:5: unused-function 'parse_date'`.
- `github`: a [GitHub Actions annotation](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-commands)
  for each finding, shown on the file in a pull request.

**Default value**: `"concise"`

**Type**: `"concise" | "github"`

**Example usage**:

```toml
[tool.unref]
output-format = "github"
```

### `show-transitive`

By default, only the top of each unused chain is printed: a definition that only other unused
definitions call, read or contain is left out. Definitions that only reach each other, such as two
functions that call each other, are all printed. Set it to print every finding, as
[Ruff's `show-fixes`](https://docs.astral.sh/ruff/settings/#show-fixes) prints every fix. The exit code
is the same either way, while every rule has its default level.

**Default value**: `false`

**Type**: `bool`

**Example usage**:

```toml
[tool.unref]
show-transitive = true
```

### `strict-entry-points`

By default, every Python file is an entry point: its code counts as run, so a module that nothing
imports is not reported, and what it uses counts as used.

Set this option to report such modules as [`unused-module`](rules.md). A module then runs only if it
is one of these entry points, or if a module that runs imports it:

- the [entry points](#entry-points) in `pyproject.toml`,
- the files that Python and the [frameworks](frameworks.md) run by themselves, such as `__main__.py`,
  test files and migrations,
- the files and directories of [`extra-entry-points`](#extra-entry-points).

Checking `if __name__ == "__main__":` does not make a module an entry point. To keep a module without
listing it, put `# unref: ignore[unused-module]` on its first line.

**Default value**: `false`

**Type**: `bool`

**Example usage**:

```toml
[tool.unref]
strict-entry-points = true
```

### `extra-entry-points`

With [`strict-entry-points`](#strict-entry-points), the patterns of more files and directories that
are entry points, such as scripts that are run by their paths, with the syntax of
[`exclude`](#exclude). Setting it without `strict-entry-points` is an error.

**Default value**: `[]`

**Type**: `list[str]`

**Example usage**:

```toml
[tool.unref]
strict-entry-points = true
extra-entry-points = ["scripts", "examples/*.py"]
```

## Command line

`unref [paths]` checks the given files and directories, or the project root.

- `--config`: Configuration file. Defaults to the closest `pyproject.toml`.
- `--python`: The [`python`](#python) option. Overrides the configuration.
- `--output-format`: The [`output-format`](#output-format) option. Overrides the configuration.
- `--show-transitive`, `--no-show-transitive`: The [`show-transitive`](#show-transitive) option. Overrides the configuration.
- `--exclude`: Patterns that replace the [`exclude`](#exclude) option. Repeat it or separate the patterns with commas.
- `--extend-exclude`: Patterns added to the [`exclude`](#exclude) option.
- `--force-exclude`, `--no-force-exclude`: The [`force-exclude`](#force-exclude) option. Overrides the configuration.
- `--respect-gitignore`, `--no-respect-gitignore`: The [`respect-gitignore`](#respect-gitignore) option. Overrides the configuration.
- `--show-files`: Print the files that would be checked, and exit.
- `--exit-zero`, `-e`: Exit with status 0 even if something is found.
- `--jobs`, `-j`: Number of threads. Defaults to one for each CPU.
- `--version`: Print the version and exit.

The patterns of `--exclude` and `--extend-exclude` are anchored at the current directory, as those of
`exclude` are at the project root: `generated` matches only `./generated`, and `**/generated` matches
one at any depth. Absolute paths work too.

## Entry points

The objects that the entry points in `pyproject.toml` name count as used, and so does what they use:

```toml
[project.scripts]
tool = "tool.cli:main"

[project.entry-points."tool.plugins"]
plugin = "tool.plugins:Plugin.load"
```

Here, `main`, `Plugin` and `Plugin.load` count as used.

## Overrides

Options that apply only to some definitions. An override selects them with at least one selector:

- `paths`: Definitions in these files and directories.
- `base-classes`: Definitions in subclasses of these classes, such as `ast.NodeVisitor`.
- `class-decorators`: Definitions in classes with these decorators, such as `plugins.register`.
- `class-names`: Definitions in classes whose names match these patterns, such as `*Values`.

With several selectors, an override applies to what matches all of them. It then takes these options,
which add to those of the project:

- `used-names`: As [`used-names`](#used-names), for the selected definitions.
- `used-decorators`: As [`used-decorators`](#used-decorators), for the selected definitions.

```toml
[[tool.unref.overrides]]
paths = ["migrations"]
used-names = ["Migration"]

[[tool.unref.overrides]]
base-classes = ["ast.NodeVisitor"]
used-names = ["visit_*"]

[[tool.unref.overrides]]
class-decorators = ["plugins.register"]
used-names = ["*"]

[[tool.unref.overrides]]
class-names = ["*Values"]
used-names = ["*"]
```

A base class or decorator is its dotted name as the project imports it. Subclasses of subclasses count
too, including through classes from outside the project. A class name is a pattern, as in
[`used-names`](#used-names), matched against the class's own name: `*Values` matches `Outer.SizeValues`.
In a file that is not `pyproject.toml`, the table is `[[overrides]]`.
