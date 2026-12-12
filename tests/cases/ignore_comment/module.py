import os  # unref: ignore[unused-module]  # expect: 12 [unused-ignore-comment]

# Without the `extra-entry-points` option, every module runs, so the comment above ignores nothing.
print(os.name)
