# Configuration

Add configuration to the `[tool.unref]` table in your project's `pyproject.toml`:

```toml
[tool.unref]
used-decorators = ["app.command", "app.route"]
exclude = ["generated"]
```

## Configuration files

Starting in the current directory, `unref` searches parent directories for the closest `pyproject.toml`
with a `[tool.unref]` table. If none has that table, it uses the closest `pyproject.toml`.
The file's directory is the project root, which is checked by default. Paths in the configuration are
relative to this root. If no `pyproject.toml` is found, `unref` uses its defaults and checks the current
directory.

Use `--config path/to/config.toml` to select a configuration file explicitly. In this case, paths in
the configuration are relative to the current directory, which is also the default directory to check.
A file named `pyproject.toml` uses the `[tool.unref]` table; other files use top-level options:

```toml
used-decorators = ["app.command", "app.route"]
exclude = ["generated"]
```

Command-line options take precedence over configuration-file settings. `--exclude` replaces the
configured patterns, while `--extend-exclude` adds to them.

See the [CLI reference](cli.md) for all command-line options.

## Options

### `used-names`

Names that count as used, such as those a framework looks up. Supports glob patterns with `*`, `?`
and `[abc]`.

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

Files and directories to exclude from the check. Patterns use `.gitignore` syntax and are anchored
at the project root.

**Default value**: `[]`

**Type**: `list[str]`

**Example usage**:

```toml
[tool.unref]
exclude = ["generated", "scripts/legacy.py", "**/fixtures/"]
```

Common directories such as `.git`, `.venv`, `dist` and `node_modules` are excluded by default, along
with files ignored by Git when [`respect-gitignore`](#respect-gitignore) is enabled. Use `!pattern` to
include an excluded path: `exclude = ["!**/dist/"]`. A path given to `unref` directly is checked unless
[`force-exclude`](#force-exclude) is set.

References in excluded files do not count: a definition that only an excluded file uses is
reported as unused. `--show-files` prints the files that are checked.

### `force-exclude`

Apply exclusions and Git ignore rules even to files and directories passed directly to `unref`.

**Default value**: `false`

**Type**: `bool`

**Example usage**:

```toml
[tool.unref]
force-exclude = true
```

### `respect-gitignore`

Exclude files and directories matched by `.gitignore` files, the repository's `.git/info/exclude`,
and the global ignore file configured with `core.excludesFile`.

**Default value**: `true`

**Type**: `bool`

**Example usage**:

```toml
[tool.unref]
respect-gitignore = false
```

### `python`

The project's Python environment: a path to a virtual environment, an interpreter, or a `sys.prefix`.
`unref` reads the source of external base classes, such as `pydantic.BaseModel`, from packages installed
in this environment. Members matching those defined by a base class count as used. Nothing is imported
or run.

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

If a package containing a base class cannot be found, `unref` warns that results may be incomplete.
Set [`import-not-found`](rules.md#import-not-found) to `error` to fail the check for missing packages.

### `dummy-variable-rgx`

A regular expression matching intentionally unused variable names, such as `_rest` in
`key, _rest = pair()`. The default matches `_`, `__` and `_rest`.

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

The output format for findings.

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
functions that call each other, are all printed. Enable `show-transitive` to also print definitions
used only by other unused definitions. With the default rule levels, this does not change the exit
status.

**Default value**: `false`

**Type**: `bool`

**Example usage**:

```toml
[tool.unref]
show-transitive = true
```

### `cache-dir`

`unref` keeps what it finds in a cache, so that the next run redoes only what changed. By default it is
the `.unref_cache` directory at the root of the project. It holds a `.gitignore` that ignores everything in
it, so there is nothing to add to yours. A relative `cache-dir` is taken from the project root.

```toml
[tool.unref]
cache-dir = ".cache/unref"
```

A cache that cannot be read or written never fails the check: the run goes without it. To go without
it on purpose, use [`--no-cache`](cli.md#options).

To debug the cache, set the `UNREF_CHECK_CACHE` environment variable. Each run then also checks the
project without the cache, and if the findings differ, it prints those the cache added or missed, with
the way the run went with its cache, and exits with status 3.

### `strict-entry-points`

Report modules that nothing runs or imports, as [`unused-module`](rules.md#unused-module). By default,
every Python file counts as run. When enabled, a module runs only if a module that runs imports it, or
if it is:

- an [entry point](#entry-points) in `pyproject.toml`,
- a file that Python or a [framework](frameworks.md) runs by itself, such as `__main__.py`, a test
  file or a migration,
- a file matched by [`extra-entry-points`](#extra-entry-points).

Checking `if __name__ == "__main__":` does not make a module an entry point.

**Default value**: `false`

**Type**: `bool`

**Example usage**:

```toml
[tool.unref]
strict-entry-points = true
```

### `extra-entry-points`

More files and directories that are entry points, with the syntax of [`exclude`](#exclude). Requires
[`strict-entry-points`](#strict-entry-points).

**Default value**: `[]`

**Type**: `list[str]`

**Example usage**:

```toml
[tool.unref]
strict-entry-points = true
extra-entry-points = ["scripts", "examples/*.py"]
```

## Entry points

Objects named by entry points in `pyproject.toml` count as used, along with anything they use:

```toml
[project.scripts]
tool = "tool.cli:main"

[project.entry-points."tool.plugins"]
plugin = "tool.plugins:Plugin.load"
```

Here, `main`, `Plugin` and `Plugin.load` count as used.

## Overrides

Overrides add configuration for specific definitions. Each override must have at least one selector:

- `paths`: Definitions in these files and directories.
- `base-classes`: Definitions in subclasses of these classes, such as `ast.NodeVisitor`.
- `class-decorators`: Definitions in classes with these decorators, such as `plugins.register`.
- `class-names`: Definitions in classes whose names match these patterns, such as `*Values`.

When an override has several selectors, definitions must match all of them. The following options
add to the project-wide settings for matching definitions:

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
