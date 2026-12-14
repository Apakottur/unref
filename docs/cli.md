# CLI reference

`unref [paths]` checks the given files and directories, or the project root.
Command-line options override the corresponding [configuration](configuration.md) settings.

## Options

- `--config`: Use an explicit [configuration file](configuration.md#configuration-files).
- `--python`: The [`python`](configuration.md#python) option.
- `--output-format`: The [`output-format`](configuration.md#output-format) option.
- `--show-transitive`, `--no-show-transitive`: The [`show-transitive`](configuration.md#show-transitive) option.
- `--exclude`: Patterns that replace the [`exclude`](configuration.md#exclude) option. Repeat it or separate the patterns with commas.
- `--extend-exclude`: Patterns added to the [`exclude`](configuration.md#exclude) option.
- `--force-exclude`, `--no-force-exclude`: The [`force-exclude`](configuration.md#force-exclude) option.
- `--respect-gitignore`, `--no-respect-gitignore`: The [`respect-gitignore`](configuration.md#respect-gitignore) option.
- `--show-files`: Print the files that would be checked, and exit.
- `--exit-zero`, `-e`: Exit with status 0 even if something is found.
- `--jobs`, `-j`: Number of threads. Defaults to one for each CPU.
- `--version`: Print the version and exit.

Patterns passed to `--exclude` and `--extend-exclude` are anchored at the current directory:
`generated` matches only `./generated`, and `**/generated` matches one at any depth. Absolute paths
work too.
