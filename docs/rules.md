# Rules

## What is reported

| Code                          | Finding                                                               |
| ----------------------------- | --------------------------------------------------------------------- |
| `unused-function`             | A function, including a nested one.                                   |
| `unused-class`                | A class.                                                              |
| `unused-method`               | A function directly in a class.                                       |
| `unused-variable`             | A module-level variable.                                              |
| `unused-attribute`            | A class attribute, or an instance attribute (`self.value = ...`).     |
| `unused-ignore-comment`       | An ignore comment, or a code of one, that ignores nothing.            |
| `invalid-ignore-comment`      | An ignore comment that names no code, or that does not parse.         |
| `ignore-comment-unknown-rule` | A code of an ignore comment that unref does not know.                 |
| `revealed-usage`              | A definition with a `# unref: reveal` comment, see [below](#revealing-why-a-definition-is-used). |
| `invalid-syntax`              | A file that does not parse. It is skipped, the rest is still checked. |
| `io-error`                    | A file or directory that cannot be read, such as a given path that does not exist. |
| `unresolved-import`           | A package that a class inherits from and that is not found in the [Python environment](configuration.md#python). A warning by default: one line that lists the packages. |

The [`rules`](configuration.md#rules) option makes the findings of a rule errors, warnings or ignored.

Unused imports and local variables are left to [Ruff](https://docs.astral.sh/ruff/). The contracts between
classes, such as a method marked `@override` that overrides nothing, are left to a type checker such as
[ty](https://docs.astral.sh/ty/), [mypy](https://mypy-lang.org/) or
[Pyright](https://microsoft.github.io/pyright/). `unref` only adds what these leave out.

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
