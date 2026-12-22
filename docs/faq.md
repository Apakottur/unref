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

An existing project may have many findings, including false positives. To adopt `unref`:

1. Run `uvx unref check`, review the findings, and delete unused code.
2. For code that is still needed, check whether it is used by:
    - A [framework](frameworks.md) that unref does not cover, or that is turned off.
    - An [entry point](configuration.md#entry-points) of the project that is not configured.
    - Code that finds them by name, such as plugins or handlers: list them in
      [`used-names`](configuration.md#used-names).
3. [Ignore](rules.md#ignoring-a-finding) what is left in the code, and report what unref gets wrong or
   misses in an [issue](https://github.com/Apakottur/unref/issues/new?template=bug_report.yml).
4. Once it is clean, run unref as a [pre-commit hook or in GitHub Actions](usage.md).

## How do I check a library?

A library's public API may be used only by external callers that `unref` cannot see. List the public
API in `__all__`, re-export it as `name as name`, or list it in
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

The same applies to attributes (`self.count += 1`), except properties with setters, and to keys
(`counts["total"] += 1`). If the update itself matters, such as `+=` extending a list shared with
other code, ignore the finding on the line that first assigns the value:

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

The listed packages contain base classes used by your project. `unref` needs their source code to
recognize inherited members. The packages may be missing from the
[Python environment](configuration.md#python), or `unref` may have selected a different environment:

- Install project dependencies before running `unref`, including in CI.
- Use the [`python`](configuration.md#python) option to select the project's environment explicitly.
  This also works for pre-commit and prek hooks, which run in their own isolated environments.
- For a package that cannot be installed, add `# unref: ignore[import-not-found]` to the line of the
  class.

Set [`import-not-found`](rules.md#import-not-found) to `error` to fail the check, or `ignore` to
suppress these warnings.
