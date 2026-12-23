# CLI reference

## `unref check`

`unref check [OPTIONS] [PATHS]...` checks the given files and directories, or the project root.
Command-line options override the corresponding [configuration](configuration.md) settings.

### Options

- `--config <CONFIG>`: Use an explicit [configuration file](configuration.md#configuration-files).
- `--cache-dir <CACHE_DIR>` sets the [cache directory](configuration.md#cache-dir).
- `--no-cache` skips reading and writing the cache.
- `--python <PYTHON>`: The [`python`](configuration.md#python) option.
- `--output-format <OUTPUT_FORMAT>`: The [`output-format`](configuration.md#output-format) option.
- `--show-transitive`, `--no-show-transitive`: The [`show-transitive`](configuration.md#show-transitive) option.
- `--exclude <FILE_PATTERN>`: Patterns that replace the [`exclude`](configuration.md#exclude) option. Repeat it or separate the patterns with commas.
- `--extend-exclude <FILE_PATTERN>`: Patterns added to the [`exclude`](configuration.md#exclude) option.
- `--force-exclude`, `--no-force-exclude`: The [`force-exclude`](configuration.md#force-exclude) option.
- `--respect-gitignore`, `--no-respect-gitignore`: The [`respect-gitignore`](configuration.md#respect-gitignore) option.
- `--show-files`: Print the files that would be checked, and exit.
- `--exit-zero`, `-e`: Exit with status 0 even if something is found.
- `--jobs <JOBS>`, `-j <JOBS>`: Number of threads. Defaults to one for each CPU.
- `--help`, `-h`: Print help and exit. `--help` includes more detail.
- `--version`, `-V`: Print the version and exit.

Patterns passed to `--exclude` and `--extend-exclude` are anchored at the current directory:
`generated` matches only `./generated`, and `**/generated` matches one at any depth. Absolute paths
work too.

## `unref server`

`unref server` starts the [language server](usage.md#editors), which an editor runs.

### Options

- `--config <CONFIG>`: Use an explicit [configuration file](configuration.md#configuration-files), relative to each open folder.
