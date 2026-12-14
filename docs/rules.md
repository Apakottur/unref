# Rules

## What is reported

Each rule has a code, which an [ignore comment](#ignoring-a-finding) names, and a level, which the
[`rules`](configuration.md#rules) option sets.

Unused imports and local variables are left to [Ruff](https://docs.astral.sh/ruff/). The contracts between
classes, such as a method marked `@override` that overrides nothing, are left to a type checker such as
[ty](https://docs.astral.sh/ty/), [mypy](https://mypy-lang.org/) or
[Pyright](https://microsoft.github.io/pyright/). `unref` only adds what these leave out.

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

Reports a function directly in a class that nothing uses.

**Example**

```python
class Parser:
    def reset(self):  # unused-method
        self.position = 0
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

Reports a class attribute, or an instance attribute, that nothing uses.

**Example**

```python
class Parser:
    strict = False  # unused-attribute

    def __init__(self):
        self.position = 0  # unused-attribute
```

### `unused-module`

Default level: `error`

**What it does**

Reports a module that nothing runs or imports. It is only reported with the
[`strict-entry-points`](configuration.md#strict-entry-points) option, at the first line of the module.

**Example**

```python
from app.helpers import run_pipeline  # unused-module


run_pipeline()
```

### `unused-ignore-comment`

Default level: `error`

**What it does**

Reports an ignore comment, or a code of one, that ignores nothing.

**Example**

```python
def main():  # unref: ignore[unused-function]
    ...


main()
```

### `invalid-ignore-comment`

Default level: `error`

**What it does**

Reports an ignore comment that names no code, or that does not parse.

**Example**

```python
TIMEOUT = 30  # unref: ignore
```

### `ignore-comment-unknown-rule`

Default level: `error`

**What it does**

Reports a code of an ignore comment that `unref` does not know.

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

Reports a package that a class inherits from and that is not found in the
[Python environment](configuration.md#python). The members of its classes are not known, so the results
for the classes that inherit from them may be wrong.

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

Reports a definition with a `# unref: reveal` comment, see
[below](#revealing-why-a-definition-is-used).

## What counts as used

A definition is used when something in the project refers to it:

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

An `# unref: ignore[...]` comment on the line of a finding ignores it, by its code:

```python
class Setup:
    def __init__(self, name: str) -> None:
        self.name = name  # unref: ignore[unused-attribute]
```

Several codes are separated by commas: `# unref: ignore[unused-function, unused-class]`. As with
`# ty: ignore[...]`, the comment must name its codes, and a comment that ignores nothing is reported.

For names that a framework uses, prefer the [configuration](configuration.md).

## Revealing why a definition is used

An `# unref: reveal` comment on the line of a definition reports what reads it, where, and the chain
of reads from each reader back to a root:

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

At most 5 usages are shown. The comment is a finding itself, so it is not left in the code by mistake.
It makes the check slower, as only then does unref track why each definition is used.
