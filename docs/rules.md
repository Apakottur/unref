# Rules

Each rule has a code, which an [ignore comment](#ignoring-a-finding) names, and a level, which the
[`rules`](configuration.md#rules) option sets.

Unused imports and local variables are left to [Ruff](https://docs.astral.sh/ruff/). The contracts between
classes, such as a method marked `@override` that overrides nothing, are left to a type checker such as
[ty](https://docs.astral.sh/ty/), [mypy](https://mypy-lang.org/) or
[Pyright](https://microsoft.github.io/pyright/). `unref` only adds what these leave out.

## What counts as used

A definition counts as used when it is reachable from a project [entry point](faq.md#what-counts-as-dead-code).
`unref` recognizes the following uses:

- **Functions, classes and variables**: read in their module, read where they are imported, read as
  `module.name`, listed in `__all__`, or re-exported as `from .module import name as name`. An import
  that is never read does not count.
- **Methods and attributes**: read through their class (`self.name`, `super().name`, `Class.name`),
  or as `value.name` of any other object, matched by name.
- **Enum members and `TypedDict` fields**: read by name, or when the whole enum or dict is read, such
  as `list(Color)` or `json.dumps(movie)`.
- **Members of an external base**: named like a member of a base class from outside the project, such
  as `emit` in a subclass of `logging.Handler`. Bases are read from the
  [environment of the project](configuration.md#python).
- **Frameworks**: what a [framework](frameworks.md) finds and calls by itself.

Dynamic lookups with a literal name, such as `getattr(value, "name")` or `globals()["name"]`, count
too, and so do names built from literal parts, such as `getattr(self, f"visit_{kind}")`. A lookup with
no literal part, such as `getattr(value, name)`, cannot be followed.

A reference from inside an unused function does not count, so a function that only an unused function
calls is unused too. By default only the top of each such chain is printed, see
[`show-transitive`](configuration.md#show-transitive). Dunders and `_` are never reported.

To see why a definition counts as used, [reveal it](#revealing-why-a-definition-is-used).

## Ignoring a finding

To suppress a finding, add `# unref: ignore[<rule>]` on the same line:

```python
class Setup:
    def __init__(self, name: str) -> None:
        self.name = name  # unref: ignore[unused-attribute]
```

Separate multiple rule names with commas: `# unref: ignore[unused-function, unused-class]`.
Rule names are required. An ignore comment that suppresses no findings is reported.

For names that a framework uses, prefer the [configuration](configuration.md).

## Revealing why a definition is used

Add `# unref: reveal` on a definition's line to see what uses it, where those uses occur, and how
each connects to an entry point:

```python
class Handler:
    def visit_call(self, node):  # unref: reveal
        ...
```

```
handlers.py:2:9: revealed-usage 'Handler.visit_call' is used:
  handlers.py:9:30  name pattern 'visit_*' in Handler.dispatch
    <- attribute '.dispatch' at main.py:4:5 in run
    <- root: entry point
```

At most five uses are shown. The comment itself produces a finding to remind you to remove it.
Revealing usage slows the check because `unref` must track why each definition is used.

## What is reported

### `unused-function`

Default level: `error`

**What it does**

Reports a function that nothing uses, including a nested one.

**Example**

```python
def parse_date(text):  # unused-function
    return text.strip()
```

### `unused-class`

Default level: `error`

**What it does**

Reports a class that nothing uses.

**Example**

```python
class Parser:  # unused-class
    pass
```

### `unused-method`

Default level: `error`

**What it does**

Reports an unused method defined directly in a class.

**Example**

```python
class Parser:
    def reset(self):  # unused-method
        pass


Parser()
```

### `unused-variable`

Default level: `error`

**What it does**

Reports a module-level variable that nothing uses.

**Example**

```python
TIMEOUT = 30  # unused-variable
```

### `unused-attribute`

Default level: `error`

**What it does**

Reports an unused class or instance attribute.

**Example**

```python
class Parser:
    strict = False  # unused-attribute

    def __init__(self):
        self.position = 0  # unused-attribute


Parser()
```

### `unused-module`

Default level: `error`

**What it does**

Reports a module that nothing runs or imports, at its first line. Only with
[`strict-entry-points`](configuration.md#strict-entry-points).

**Example**

```python
from app.helpers import run_pipeline  # unused-module


run_pipeline()
```

### `unused-ignore-comment`

Default level: `error`

**What it does**

Reports an ignore comment, or an individual rule in one, that suppresses no findings.

**Example**

```python
def main():  # unref: ignore[unused-function]
    ...


main()
```

### `invalid-ignore-comment`

Default level: `error`

**What it does**

Reports an ignore comment with invalid syntax or no rule names.

**Example**

```python
TIMEOUT = 30  # unref: ignore
```

### `ignore-comment-unknown-rule`

Default level: `error`

**What it does**

Reports an unknown rule in an ignore comment.

**Example**

```python
TIMEOUT = 30  # unref: ignore[unused-constant]
```

### `invalid-syntax`

Default level: `error`

**What it does**

Reports a file that does not parse. It is skipped, and the rest is still checked.

### `io-error`

Default level: `error`

**What it does**

Reports a file or directory that cannot be read, such as a given path that does not exist.

### `import-not-found`

Default level: `warn`

**What it does**

Reports a missing package containing a base class used by the project. Without the package in the
[Python environment](configuration.md#python), `unref` cannot read the base class's members and may
report incorrect findings in its subclasses.

As a warning, one line lists the packages after the findings. As an error, each package is a finding at
the first class that inherits from it.

**Example**

```python
from rich.prompt import PromptBase


class Ask(PromptBase):  # import-not-found 'rich'
    ...
```

### `revealed-usage`

Default level: always reported

**What it does**

Reports usage information for a definition with a [`# unref: reveal`](#revealing-why-a-definition-is-used)
comment.
