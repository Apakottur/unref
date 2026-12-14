# FAQ

## What counts as dead code?

A definition is unused when no entry point of the project reaches it. The entry points are:

- The code at the top level of every checked file, including tests and scripts.
- The [entry points](configuration.md#entry-points) in `pyproject.toml`.
- What the [frameworks](frameworks.md) call by themselves, such as pytest's tests.
- The names in [`used-names`](configuration.md#used-names) and the decorators in
  [`used-decorators`](configuration.md#used-decorators).
- The names in the `__all__` of a module, and the names that it re-exports as
  `from .module import name as name`.

What an entry point uses is used, and so is what that uses, and so on. Anything else is unused, even if
other unused code references it.

## How do I adopt unref in an existing project?

A large project can have many findings at first, some of them wrong. Some guidelines:

1. Run `uvx unref` and delete what is really unused.
2. The remaining findings are likely used by:
    - A [framework](frameworks.md) that unref does not cover, or that is turned off.
    - An [entry point](configuration.md#entry-points) of the project that is not configured.
    - Code that finds them by name, such as plugins or handlers: list them in
      [`used-names`](configuration.md#used-names).
3. [Ignore](rules.md#ignoring-a-finding) what is left in the code, and report what unref gets wrong or
   misses in an [issue](https://github.com/Apakottur/unref/issues/new?template=bug_report.yml).
4. Once it is clean, run unref as a [pre-commit hook or in GitHub Actions](usage.md).

## How do I check a library?

A library is used by code outside the project, so its public API is unused unless the project uses it,
such as in its tests. List the public API in `__all__`, re-export it as `name as name`, or list it in
[`used-names`](configuration.md#used-names):

```python
__all__ = ["parse", "Parser"]
```

## Why is a variable that I increment reported as unused?

Writing to a name is not a use of it, and an augmented assignment such as `retries += 1` writes the
name. It reads the old value only to compute the new one, so a value that is set and updated but never
read is still unused:

```python
retries = 0  # unused-variable
retries += 1
```

The same goes for attributes (`self.count += 1`), except a property with a setter, and keys (`counts["total"] += 1`). If the update
matters by itself, such as `+=` extending a list that other code also holds, ignore the finding on the
line that first assigns the value:

```python
items = []  # unref: ignore[unused-variable]
items += [1]
```

## Why is a definition that looks unused not reported?

Something in the project counts as a use of it. It is either a real use that is hard to see, such as a
[framework](frameworks.md) that calls it or a `getattr` that builds its name, or a wrong match, such as
an attribute of another object with the same name.

To see which, add an [`# unref: reveal`](rules.md#revealing-why-a-definition-is-used) comment to its
line. If the use is wrong, report it in an
[issue](https://github.com/Apakottur/unref/issues/new?template=bug_report.yml).

## How do I resolve the warning that packages were not found in the Python environment?

A class of the project inherits from a class of each package that the warning lists, and `unref` reads
what that class defines from the [Python environment](configuration.md#python) of the project. Either
the package is not installed there, or `unref` found another environment:

- Install the dependencies of the project before `unref` runs, in the CI as well.
- If the environment is not the `.venv` of the project root, give it with the
  [`python`](configuration.md#python) option. A pre-commit or prek hook runs in an environment of its
  own, and reads the packages of the project from there.
- For a package that cannot be installed, add `# unref: ignore[unresolved-import]` to the line of the
  class.

The [`unresolved-import`](rules.md#unresolved-import) rule can also be an error, or ignored.
