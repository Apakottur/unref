# CLI reference

`unref [OPTIONS] [PATHS]...` checks the given files and directories, or the project root.
Command-line options override the corresponding [configuration](configuration.md) settings.

## Options

- `--config <CONFIG>`: Use an explicit [configuration file](configuration.md#configuration-files).
- `--python <PYTHON>`: The [`python`](configuration.md#python) option.
- `--output-format <OUTPUT_FORMAT>`: The [`output-format`](configuration.md#output-format) option.
- `--show-transitive`, `--no-show-transitive`: The [`show-transitive`](configuration.md#show-transitive) option.
- `--exclude <FILE_PATTERN>`: Patterns that replace the [`exclude`](configuration.md#exclude) option. Repeat it or separate the patterns with commas.
- `--extend-exclude <FILE_PATTERN>`: Patterns added to the [`exclude`](configuration.md#exclude) option.
- `--force-exclude`, `--no-force-exclude`: The [`force-exclude`](configuration.md#force-exclude) option.
- `--respect-gitignore`, `--no-respect-gitignore`: The [`respect-gitignore`](configuration.md#respect-gitignore) option.
- `--show-files`: Print the files that would be checked, and exit.
- `--exit-zero`, `-e`: Exit with status 0 even if something is found.
- `--cache-dir <CACHE_DIR>` enables [caching](#caching) in the given directory.
- `--jobs <JOBS>`, `-j <JOBS>`: Number of threads. Defaults to one for each CPU.
- `--help`, `-h`: Print help and exit. `--help` includes more detail.
- `--version`, `-V`: Print the version and exit.

Patterns passed to `--exclude` and `--extend-exclude` are anchored at the current directory:
`generated` matches only `./generated`, and `**/generated` matches one at any depth. Absolute paths
work too.

## Caching

Use `unref --cache-dir .unref_cache` to reuse the definitions and references of unchanged Python
files across runs. The path is relative to the current directory. Caching is off by default.

The first run writes an entry for each file that parses successfully. Later runs read each source
file to check its contents and repeat the project-wide analysis, including import resolution and
framework rules. The first run can be slower, so caching is most useful for repeated checks.

Choose a directory you trust. Entries can contain names and strings from your source and may remain
after a file is deleted. You can remove the cache at any time. If an entry is missing or damaged,
unref parses the file again.
