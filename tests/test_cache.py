"""Check that reusing parsed files gives the same findings as parsing them again."""

import os
from pathlib import Path

from tests._cli._files import write_config
from tests._unref import run

_CACHE = ["--cache-dir", ".cache"]


def test_reuse_and_repair(tmp_path: Path) -> None:
    """A hit leaves the entry alone. A damaged entry is replaced."""
    write_config(tmp_path)
    (tmp_path / "example.py").write_text("def unused(): pass\n")
    cache = tmp_path / ".cache"
    expected = run(cwd=tmp_path)
    assert "unused-function 'unused'" in expected.stdout
    assert not cache.exists()
    assert run(cwd=tmp_path, args=_CACHE) == expected
    (entry,) = (path for path in cache.rglob("*") if path.is_file() and path.name != ".gitignore")
    os.utime(entry, (1, 1))
    stamp = entry.stat().st_mtime_ns
    assert run(cwd=tmp_path, args=_CACHE) == expected
    assert entry.stat().st_mtime_ns == stamp

    data = entry.read_bytes()
    entry.write_bytes(bytes([data[0] ^ 1]) + data[1:])
    assert run(cwd=tmp_path, args=_CACHE) == expected
    assert entry.read_bytes() == data


def test_changed_caller(tmp_path: Path) -> None:
    """Check the contents even when both the size and modification time are unchanged."""
    write_config(tmp_path)
    (tmp_path / "library.py").write_text("def one(): pass\ndef two(): pass\n")
    caller = tmp_path / "main.py"
    caller.write_text("import library\nlibrary.one()\n")
    stamp = caller.stat().st_mtime_ns
    assert "unused-function 'two'" in run(cwd=tmp_path, args=_CACHE).stdout

    caller.write_text("import library\nlibrary.two()\n")
    os.utime(caller, ns=(stamp, stamp))
    expected = run(cwd=tmp_path)
    assert "unused-function 'one'" in expected.stdout
    assert run(cwd=tmp_path, args=_CACHE) == expected

    caller.write_text("def broken(\n")
    assert run(cwd=tmp_path, args=_CACHE) == run(cwd=tmp_path)
    caller.unlink()
    assert run(cwd=tmp_path, args=_CACHE, show_transitive=True) == run(cwd=tmp_path, show_transitive=True)


def test_changed_framework_files(tmp_path: Path) -> None:
    """Alembic uses upgrade only while its script template exists."""
    write_config(tmp_path)
    versions = tmp_path / "migrations" / "versions"
    versions.mkdir(parents=True)
    (versions / "initial.py").write_text("def upgrade(): pass\n")
    (versions.parent / "env.py").touch()
    template = versions.parent / "script.py.mako"
    template.touch()
    assert "unused-function 'upgrade'" not in run(cwd=tmp_path, args=_CACHE).stdout
    template.unlink()
    expected = run(cwd=tmp_path)
    assert "unused-function 'upgrade'" in expected.stdout
    assert run(cwd=tmp_path, args=_CACHE) == expected


def test_unavailable_cache(tmp_path: Path) -> None:
    write_config(tmp_path)
    (tmp_path / "example.py").write_text("def unused(): pass\n")
    (tmp_path / ".cache").touch()
    assert run(cwd=tmp_path, args=_CACHE) == run(cwd=tmp_path)


def test_cache_dir_in_pyproject(tmp_path: Path) -> None:
    """Resolve the configured path from the project root and a CLI override from the working directory."""
    write_config(tmp_path, '[tool.unref]\ncache-dir = "configured"\n', "pyproject.toml")
    src = tmp_path / "src"
    src.mkdir()
    (src / "example.py").write_text("def unused(): pass\n")

    result = run(cwd=src, args=_CACHE)
    assert "unused-function 'unused'" in result.stdout
    assert (src / ".cache").is_dir()
    assert not (tmp_path / "configured").exists()

    assert run(cwd=src) == result
    assert (tmp_path / "configured").is_dir()


def test_cache_dir_with_explicit_config(tmp_path: Path) -> None:
    """Paths in a file given with --config are relative to the working directory."""
    config = write_config(tmp_path, 'cache-dir = "configured"\n')
    src = tmp_path / "src"
    src.mkdir()
    (src / "example.py").write_text("def unused(): pass\n")
    assert "unused-function 'unused'" in run(cwd=src, config=config).stdout
    assert (src / "configured").is_dir()
