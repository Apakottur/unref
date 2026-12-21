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
    (findings,) = cache.rglob("findings")
    (entry,) = (path for path in findings.parent.iterdir() if path.name not in {".gitignore", "findings"})
    findings.unlink()
    os.utime(entry, (1, 1))
    stamp = entry.stat().st_mtime_ns
    assert run(cwd=tmp_path, args=_CACHE) == expected
    assert entry.stat().st_mtime_ns == stamp

    findings.unlink()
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


def test_reuse_findings(tmp_path: Path) -> None:
    """Reuse the findings before parsing, but apply the current output options."""
    (tmp_path / "example.py").write_text("def unused(): pass\n")
    expected = run(cwd=tmp_path)
    assert run(cwd=tmp_path, args=_CACHE) == expected
    hit = run(cwd=tmp_path, args=_CACHE, timings=True, exit_zero=True)
    assert "cached findings" in hit.stderr
    assert "parse and walk" not in hit.stderr
    assert hit.stdout == expected.stdout
    assert hit.exit_code == 0
    assert run(cwd=tmp_path, args=_CACHE, output_format="github") == run(cwd=tmp_path, output_format="github")

    (entry,) = (tmp_path / ".cache").rglob("findings")
    entry.write_bytes(b"broken")
    assert run(cwd=tmp_path, args=_CACHE) == expected
    assert "cached findings" in run(cwd=tmp_path, args=_CACHE, timings=True).stderr


def test_changed_config_and_selection(tmp_path: Path) -> None:
    (tmp_path / "example.py").write_text("def unused(): pass\n")
    config = write_config(tmp_path)
    assert "unused-function 'unused'" in run(cwd=tmp_path, config=config, args=_CACHE).stdout
    config.write_text('used-names = ["unused"]\n')
    assert run(cwd=tmp_path, config=config, args=_CACHE).stdout == ""

    (tmp_path / "another.py").write_text("def another(): pass\n")
    assert "unused-function 'another'" in run(cwd=tmp_path, config=config, args=_CACHE).stdout
    assert run("example.py", cwd=tmp_path, config=config, args=_CACHE).stdout == ""


def test_changed_external_module(tmp_path: Path) -> None:
    """Notice a new import, an edit to an external base class and a different search path."""
    src = tmp_path / "src"
    src.mkdir()
    (src / "main.py").write_text(
        "from external_library import Base\nclass Child(Base):\n    def method(self): pass\nChild()\n"
    )
    packages = tmp_path / "packages"
    packages.mkdir()
    env = {"PYTHONPATH": str(packages)}
    assert run(cwd=src, env=env, args=_CACHE) == run(cwd=src, env=env)
    library = packages / "external_library.py"
    library.write_text("class Base:\n    def method(self): pass\n")
    assert run(cwd=src, env=env, args=_CACHE).stdout == ""
    assert "cached findings" in run(cwd=src, env=env, args=_CACHE, timings=True).stderr

    library.write_text("class Base:\n    def other_(self): pass\n")
    expected = run(cwd=src, env=env)
    assert "unused-method 'method'" in expected.stdout
    assert run(cwd=src, env=env, args=_CACHE) == expected
    assert run(cwd=src, args=_CACHE) == run(cwd=src)


def test_unselected_package_marker(tmp_path: Path) -> None:
    """An __init__.py outside the selected files changes how a module can be imported."""
    package = tmp_path / "pkg"
    package.mkdir()
    (package / "helper.py").write_text("def public(): pass\n")
    (tmp_path / "consumer.py").write_text("from helper import public\npublic()\n")
    paths = ["pkg/helper.py", "consumer.py"]
    assert run(*paths, cwd=tmp_path, args=_CACHE).stdout == ""
    (package / "__init__.py").touch()
    expected = run(*paths, cwd=tmp_path)
    assert "unused-function 'public'" in expected.stdout
    assert run(*paths, cwd=tmp_path, args=_CACHE) == expected
