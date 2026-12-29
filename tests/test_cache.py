"""Check that cached and uncached checks give the same findings."""

import os
import shutil
from pathlib import Path

import pytest

from tests._cli._files import CASES_DIR, write_config
from tests._unref import run


def test_default_cache(tmp_path: Path) -> None:
    """Use the project root even when invoked from a subdirectory."""
    write_config(tmp_path, "[tool.unref]\n", "pyproject.toml")
    src = tmp_path / "src"
    src.mkdir()
    source = src / "example.py"
    source.write_text("def unused(): pass\n")
    cache = tmp_path / ".unref_cache"

    assert run(cwd=src, cache=True, show_files=True).exit_code == 0
    assert not cache.exists()
    expected = run(cwd=src)
    assert not cache.exists()
    assert run(cwd=src, cache=True) == expected
    assert cache.is_dir()
    assert not (src / ".unref_cache").exists()
    assert "cached findings" in run(cwd=src, cache=True, timings=True).stderr
    assert "parse and walk" in run(cwd=src, timings=True).stderr

    # A check with caching disabled must leave the previous result intact.
    source.write_text("def changed(): pass\n")
    assert "unused-function 'changed'" in run(cwd=src).stdout
    source.write_text("def unused(): pass\n")
    assert "cached findings" in run(cwd=src, cache=True, timings=True).stderr


def test_cache_directory_excluded(tmp_path: Path) -> None:
    cache = tmp_path / ".unref_cache"
    cache.mkdir()
    (cache / "example.py").touch()
    assert run(cwd=tmp_path, show_files=True, respect_gitignore=False).stdout == ""


def test_no_cache_overrides_directory(tmp_path: Path) -> None:
    write_config(tmp_path, '[tool.unref]\ncache-dir = "configured"\n', "pyproject.toml")
    (tmp_path / "example.py").write_text("def unused(): pass\n")
    assert run(cwd=tmp_path).exit_code == 1
    assert run(cwd=tmp_path, args=["--cache-dir", "override"]).exit_code == 1
    assert not (tmp_path / "configured").exists()
    assert not (tmp_path / "override").exists()
    assert not (tmp_path / ".unref_cache").exists()


def test_reuse_and_repair(tmp_path: Path) -> None:
    """A hit leaves the entry alone. A damaged entry is replaced."""
    write_config(tmp_path)
    (tmp_path / "example.py").write_text("def unused(): pass\n")
    cache = tmp_path / ".unref_cache"
    expected = run(cwd=tmp_path)
    assert "unused-function 'unused'" in expected.stdout
    assert not cache.exists()
    assert run(cwd=tmp_path, cache=True) == expected
    (findings,) = cache.rglob("findings")
    (entry,) = cache.rglob("sources-*")
    findings.unlink()
    os.utime(entry, (1, 1))
    stamp = entry.stat().st_mtime_ns
    assert run(cwd=tmp_path, cache=True) == expected
    assert entry.stat().st_mtime_ns == stamp

    findings.unlink()
    data = entry.read_bytes()
    entry.write_bytes(bytes([data[0] ^ 1]) + data[1:])
    assert run(cwd=tmp_path, cache=True) == expected
    assert entry.read_bytes() == data


def test_many_sources(tmp_path: Path) -> None:
    """Sources share the files of the cache, and an edit keeps the entries of the others."""
    for index in range(300):
        (tmp_path / f"module_{index}.py").write_text(f"def function_{index}(): pass\n")
    assert run(cwd=tmp_path, cache=True) == run(cwd=tmp_path)
    (findings,) = (tmp_path / ".unref_cache").rglob("findings")
    before = {path: path.read_bytes() for path in findings.parent.glob("sources-*")}
    assert len(before) <= 64

    edited = tmp_path / "module_7.py"
    edited.write_text("def changed(): pass\n")
    assert run(cwd=tmp_path, cache=True) == run(cwd=tmp_path)
    assert sum(path.read_bytes() != data for path, data in before.items()) == 1

    edited.write_text("def function_7(): pass\n")
    assert run(cwd=tmp_path, cache=True) == run(cwd=tmp_path)
    assert {path: path.read_bytes() for path in before} == before


def test_edit_with_same_facts(tmp_path: Path) -> None:
    """Reuse the analysis through a local rename and comments that move definitions."""
    source = tmp_path / "example.py"
    original = "def unused():\n    value = 1\n    return value\n"
    source.write_text(original)
    assert run(cwd=tmp_path, cache=True) == run(cwd=tmp_path)

    renamed = original.replace("value", "count")
    for text in (renamed, "# comment\n" + renamed, original):
        source.write_text(text)
        expected = run(cwd=tmp_path)
        hit = run(cwd=tmp_path, cache=True, timings=True)
        assert "cached findings" in hit.stderr
        assert run(cwd=tmp_path, cache=True) == expected
        # The JSON format has the ends of the findings too.
        assert run(cwd=tmp_path, cache=True, output_format="json") == run(cwd=tmp_path, output_format="json")


def test_timings_notes(tmp_path: Path) -> None:
    """The timings tell how much of the cache a check can reuse, without naming any file."""
    source = tmp_path / "example.py"
    source.write_text("def unused(): pass\n")

    def notes() -> str:
        return (
            run(cwd=tmp_path, cache=True, timings=True)
            .stderr.splitlines()[0]
            .split("files: ")[1]
            .split(", findings")[0]
        )

    assert notes() == "1, no earlier check to reuse"
    assert notes() == "1, changed: 0"
    source.write_text("def other(): pass\n")
    assert notes() == "1, changed: 1"
    (tmp_path / "added.py").touch()
    assert notes() == "2, files added or removed"


def test_edits_with_same_facts(tmp_path: Path) -> None:
    """Reuse the analysis through edits to several files, unless one of them changes what it uses."""
    sources = [tmp_path / f"module_{index}.py" for index in range(3)]
    for source in sources:
        source.write_text("def used(): pass\ndef unused(): pass\nused()\n")
    assert run(cwd=tmp_path, cache=True) == run(cwd=tmp_path)

    for index, source in enumerate(sources):
        source.write_text("# comment\n" * index + source.read_text())
    expected = run(cwd=tmp_path)
    assert "module_2.py:4:5: unused-function 'unused'" in expected.stdout
    hit = run(cwd=tmp_path, cache=True, timings=True)
    assert "cached findings" in hit.stderr
    assert run(cwd=tmp_path, cache=True) == expected

    sources[0].write_text("# comment\n" + sources[0].read_text())
    sources[1].write_text(sources[1].read_text().replace("\nused()", "\nunused()"))
    expected = run(cwd=tmp_path)
    assert "module_1.py:2:5: unused-function 'used'" in expected.stdout
    assert run(cwd=tmp_path, cache=True) == expected


def test_moved_definitions_keep_uses(tmp_path: Path) -> None:
    """A new call above the definitions of a file leaves what the other files use as it was."""
    library = tmp_path / "library.py"
    library.write_text("def one(): pass\ndef two(): pass\n")
    (tmp_path / "main.py").write_text("import library\nlibrary.one()\n")
    assert run(cwd=tmp_path, cache=True) == run(cwd=tmp_path)

    library.write_text("print(two)\n\ndef one(): pass\ndef two(): pass\n")
    expected = run(cwd=tmp_path)
    assert expected.stdout == ""
    hit = run(cwd=tmp_path, cache=True, timings=True)
    assert "cached uses" in hit.stderr
    assert run(cwd=tmp_path, cache=True) == expected


def test_moved_definition_with_ignore(tmp_path: Path) -> None:
    """An ignore at the same position can start applying to a moved definition."""
    source = tmp_path / "example.py"
    source.write_text("       # unref: ignore[unused-variable]\nx = 1\n")
    assert "unused-variable 'x'" in run(cwd=tmp_path, cache=True).stdout

    source.write_text("x = 1  # unref: ignore[unused-variable]\n")
    expected = run(cwd=tmp_path)
    assert expected.stdout == ""
    assert run(cwd=tmp_path, cache=True) == expected


def test_moved_read_of_revealed_definition(tmp_path: Path) -> None:
    """The location of a read in another file is not part of the caller's facts."""
    (tmp_path / "library.py").write_text("def used():  # unref: reveal\n    pass\n")
    caller = tmp_path / "main.py"
    caller.write_text("import library\nlibrary.used()\n")
    assert "main.py:2:" in run(cwd=tmp_path, cache=True).stdout

    caller.write_text("import library\n\nlibrary.used()\n")
    expected = run(cwd=tmp_path)
    assert "main.py:3:" in expected.stdout
    assert run(cwd=tmp_path, cache=True) == expected


def test_changed_caller(tmp_path: Path) -> None:
    """Check the contents even when both the size and modification time are unchanged."""
    write_config(tmp_path)
    (tmp_path / "library.py").write_text("def one(): pass\ndef two(): pass\n")
    caller = tmp_path / "main.py"
    caller.write_text("import library\nlibrary.one()\n")
    stamp = caller.stat().st_mtime_ns
    assert "unused-function 'two'" in run(cwd=tmp_path, cache=True).stdout

    caller.write_text("import library\nlibrary.two()\n")
    os.utime(caller, ns=(stamp, stamp))
    expected = run(cwd=tmp_path)
    assert "unused-function 'one'" in expected.stdout
    hit = run(cwd=tmp_path, cache=True, timings=True)
    assert "cached uses" in hit.stderr
    assert run(cwd=tmp_path, cache=True) == expected

    caller.write_text("def broken(\n")
    assert run(cwd=tmp_path, cache=True) == run(cwd=tmp_path)
    caller.unlink()
    assert run(cwd=tmp_path, cache=True, show_transitive=True) == run(cwd=tmp_path, show_transitive=True)


@pytest.mark.parametrize("jobs", [1, 4])
def test_cached_uses(tmp_path: Path, jobs: int) -> None:
    """Follow changed calls through unchanged functions and invalidate their imports."""
    library = tmp_path / "library.py"
    library.write_text("def one(): pass\ndef two(): pass\n")
    bridge = tmp_path / "bridge.py"
    bridge.write_text("from library import one as target\n")
    (tmp_path / "wrapper.py").write_text("from bridge import target\ndef run(): target()\n")
    caller = tmp_path / "main.py"
    caller.write_text("import wrapper\n")
    assert run(cwd=tmp_path, cache=True, jobs=jobs) == run(cwd=tmp_path)

    caller.write_text("import wrapper\nwrapper.run()\n")
    expected = run(cwd=tmp_path)
    assert "unused-function 'two'" in expected.stdout
    assert "unused-function 'one'" not in expected.stdout
    hit = run(cwd=tmp_path, cache=True, timings=True)
    assert "cached uses" in hit.stderr
    assert run(cwd=tmp_path, cache=True) == expected

    bridge.write_text("from library import two as target\n")
    expected = run(cwd=tmp_path)
    assert "unused-function 'one'" in expected.stdout
    assert run(cwd=tmp_path, cache=True) == expected


@pytest.mark.parametrize(
    ("file", "old", "new"),
    [
        pytest.param("library.py", "target = one", "target = two", id="variable"),
        pytest.param("library.py", "import first as chosen", "import second as chosen", id="renamed-import"),
        pytest.param("library.py", "def one", "def added(): pass\ndef one", id="added-before"),
        pytest.param("library.py", "class Child(Base)", "class Child(Mixin, Base)", id="base-class"),
        pytest.param("library.py", "    size = 1", "    size = 1\n    def step(self): pass", id="override"),
        pytest.param("library.py", "def fetch", "def close", id="renamed-method"),
        pytest.param("library.py", "    name: str", "    name: str\n    other: int", id="typed-dict"),
        pytest.param("shared.py", "import third", "import fourth", id="star-import"),
        pytest.param("shared.py", "from", "__all__ = []\nfrom", id="star-import-all"),
    ],
)
def test_edit_changes_uses_of_other_files(tmp_path: Path, file: str, old: str, new: str) -> None:
    """An edit changes what the files that were not edited use, or where it is."""
    shutil.copytree(CASES_DIR / "uses_of_other_files", tmp_path, dirs_exist_ok=True)
    before = run(cwd=tmp_path)
    assert run(cwd=tmp_path, cache=True) == before

    edited = tmp_path / file
    source = edited.read_text()
    edited.write_text(source.replace(old, new, 1))
    expected = run(cwd=tmp_path)
    assert expected != before
    assert run(cwd=tmp_path, cache=True) == expected

    # The uses that the edit left are kept for the next one.
    edited.write_text(source)
    assert run(cwd=tmp_path, cache=True) == before


@pytest.mark.parametrize("jobs", [1, 4])
def test_script_imports_sibling(tmp_path: Path, jobs: int) -> None:
    """Resolve the imports that a cached script reads from the modules beside it, and those of the modules in turn."""
    write_config(tmp_path)
    scripts = tmp_path / "package" / "scripts"
    scripts.mkdir(parents=True)
    (tmp_path / "package" / "__init__.py").touch()
    (scripts / "__init__.py").touch()
    (scripts / "run.py").write_text('import helpers\nif __name__ == "__main__":\n    helpers.start()\n')
    (scripts / "helpers.py").write_text("import steps\ndef start(): steps.first()\ndef stop(): pass\n")
    (scripts / "steps.py").write_text("def first(): pass\ndef second(): pass\n")
    other = tmp_path / "other.py"
    other.write_text("")
    assert run(cwd=tmp_path, cache=True, jobs=jobs) == run(cwd=tmp_path)

    other.write_text("def added(): pass\n")
    expected = run(cwd=tmp_path)
    assert "unused-function 'stop'" in expected.stdout
    assert "unused-function 'second'" in expected.stdout
    assert "'start'" not in expected.stdout
    assert "'first'" not in expected.stdout
    assert run(cwd=tmp_path, cache=True, jobs=jobs) == expected


def test_reordered_methods(tmp_path: Path) -> None:
    """A cached read of a method by index must not start using a different method."""
    library = tmp_path / "library.py"
    library.write_text("class Example:\n    def one(self): pass\n    def two(self): pass\n")
    (tmp_path / "main.py").write_text("from library import Example\nExample().one()\n")
    assert "unused-method 'two'" in run(cwd=tmp_path, cache=True).stdout

    library.write_text("class Example:\n    def two(self): pass\n    def one(self): pass\n")
    expected = run(cwd=tmp_path)
    assert "library.py:2:9: unused-method 'two'" in expected.stdout
    assert run(cwd=tmp_path, cache=True) == expected


def test_damaged_uses(tmp_path: Path) -> None:
    """Fall back to resolution when the table is damaged, and repair it for the next edit."""
    (tmp_path / "library.py").write_text("def one(): pass\ndef two(): pass\n")
    caller = tmp_path / "caller.py"
    caller.write_text("import library\n")
    assert run(cwd=tmp_path, cache=True) == run(cwd=tmp_path)
    (uses,) = (tmp_path / ".unref_cache").rglob("uses")
    uses.write_bytes(b"broken")

    caller.write_text("import library\nlibrary.one()\n")
    assert run(cwd=tmp_path, cache=True) == run(cwd=tmp_path)
    caller.write_text("import library\nlibrary.two()\n")
    hit = run(cwd=tmp_path, cache=True, timings=True)
    assert "cached uses" in hit.stderr
    assert run(cwd=tmp_path, cache=True) == run(cwd=tmp_path)


def test_changed_framework_files(tmp_path: Path) -> None:
    """Alembic uses upgrade only while its script template exists."""
    write_config(tmp_path)
    versions = tmp_path / "migrations" / "versions"
    versions.mkdir(parents=True)
    (versions / "initial.py").write_text("def upgrade(): pass\n")
    (versions.parent / "env.py").touch()
    template = versions.parent / "script.py.mako"
    template.touch()
    assert "unused-function 'upgrade'" not in run(cwd=tmp_path, cache=True).stdout
    template.unlink()
    expected = run(cwd=tmp_path)
    assert "unused-function 'upgrade'" in expected.stdout
    assert run(cwd=tmp_path, cache=True) == expected


def test_unavailable_cache(tmp_path: Path) -> None:
    write_config(tmp_path)
    (tmp_path / "example.py").write_text("def unused(): pass\n")
    (tmp_path / ".unref_cache").touch()
    assert run(cwd=tmp_path, cache=True) == run(cwd=tmp_path)


def test_cache_dir_in_pyproject(tmp_path: Path) -> None:
    """Resolve the configured path from the project root and a CLI override from the working directory."""
    write_config(tmp_path, '[tool.unref]\ncache-dir = "configured"\n', "pyproject.toml")
    src = tmp_path / "src"
    src.mkdir()
    (src / "example.py").write_text("def unused(): pass\n")

    result = run(cwd=src, cache=True, args=["--cache-dir", "override"])
    assert "unused-function 'unused'" in result.stdout
    assert (src / "override").is_dir()
    assert not (tmp_path / "configured").exists()

    assert run(cwd=src, cache=True) == result
    assert (tmp_path / "configured").is_dir()


def test_cache_dir_with_explicit_config(tmp_path: Path) -> None:
    """Paths in a file given with --config are relative to the working directory."""
    config = write_config(tmp_path, 'cache-dir = "configured"\n')
    src = tmp_path / "src"
    src.mkdir()
    (src / "example.py").write_text("def unused(): pass\n")
    assert "unused-function 'unused'" in run(cwd=src, config=config, cache=True).stdout
    assert (src / "configured").is_dir()


def test_reuse_findings(tmp_path: Path) -> None:
    """Reuse the findings before parsing, but apply the current output options."""
    (tmp_path / "example.py").write_text("def unused(): pass\n")
    expected = run(cwd=tmp_path)
    assert run(cwd=tmp_path, cache=True) == expected
    hit = run(cwd=tmp_path, cache=True, timings=True, exit_zero=True)
    assert "cached findings" in hit.stderr
    assert "parse and walk" not in hit.stderr
    assert hit.exit_code == 0
    assert run(cwd=tmp_path, cache=True, exit_zero=True).stdout == expected.stdout
    assert run(cwd=tmp_path, cache=True, output_format="github") == run(cwd=tmp_path, output_format="github")
    assert run(cwd=tmp_path, cache=True, output_format="json") == run(cwd=tmp_path, output_format="json")

    (entry,) = (tmp_path / ".unref_cache").rglob("findings")
    entry.write_bytes(b"broken")
    assert run(cwd=tmp_path, cache=True) == expected
    assert "cached findings" in run(cwd=tmp_path, cache=True, timings=True).stderr


def test_changed_config_and_selection(tmp_path: Path) -> None:
    (tmp_path / "example.py").write_text("def unused(): pass\n")
    config = write_config(tmp_path)
    assert "unused-function 'unused'" in run(cwd=tmp_path, config=config, cache=True).stdout
    config.write_text('used-names = ["unused"]\n')
    assert run(cwd=tmp_path, config=config, cache=True).stdout == ""

    (tmp_path / "another.py").write_text("def another(): pass\n")
    assert "unused-function 'another'" in run(cwd=tmp_path, config=config, cache=True).stdout
    assert run("example.py", cwd=tmp_path, config=config, cache=True).stdout == ""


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
    assert run(cwd=src, env=env, cache=True) == run(cwd=src, env=env)
    library = packages / "external_library.py"
    library.write_text("class Base:\n    def method(self): pass\n")
    assert run(cwd=src, env=env, cache=True).stdout == ""
    assert "cached findings" in run(cwd=src, env=env, cache=True, timings=True).stderr

    # A comment in the project must not hide a simultaneous edit to an external class.
    with (src / "main.py").open("a") as source:
        source.write("# comment\n")
    library.write_text("class Base:\n    def other_(self): pass\n")
    expected = run(cwd=src, env=env)
    assert "unused-method 'method'" in expected.stdout
    assert run(cwd=src, env=env, cache=True) == expected
    assert run(cwd=src, cache=True) == run(cwd=src)


def test_unselected_package_marker(tmp_path: Path) -> None:
    """An __init__.py outside the selected files changes how a module can be imported."""
    package = tmp_path / "pkg"
    package.mkdir()
    (package / "helper.py").write_text("def public(): pass\n")
    (tmp_path / "consumer.py").write_text("from helper import public\npublic()\n")
    paths = ["pkg/helper.py", "consumer.py"]
    assert run(*paths, cwd=tmp_path, cache=True).stdout == ""
    (package / "__init__.py").touch()
    expected = run(*paths, cwd=tmp_path)
    assert "unused-function 'public'" in expected.stdout
    assert run(*paths, cwd=tmp_path, cache=True) == expected


def test_changed_link_target(tmp_path: Path) -> None:
    """Two identical modules share uses with a link only while it points to them."""
    for name in ("first.py", "second.py"):
        (tmp_path / name).write_text("def run(): pass\n")
    link = tmp_path / "api.py"
    try:
        link.symlink_to("first.py")
    except OSError:
        pytest.skip("the file system does not support links")
    (tmp_path / "main.py").write_text("from api import run\nrun()\n")

    first = run(cwd=tmp_path, cache=True)
    assert first.stdout == "second.py:1:5: unused-function 'run'\n"
    assert "cached findings" in run(cwd=tmp_path, cache=True, timings=True).stderr

    link.unlink()
    link.symlink_to("second.py")
    second = run(cwd=tmp_path, cache=True)
    assert second.stdout == "first.py:1:5: unused-function 'run'\n"
    assert second == run(cwd=tmp_path)


def test_cached_external_module(tmp_path: Path) -> None:
    """An edit uses the symbols of the modules outside the project that the check before it read."""
    shutil.copytree(CASES_DIR / "external_base_class", tmp_path, dirs_exist_ok=True)
    assert run(cwd=tmp_path, cache=True) == run(cwd=tmp_path)
    assert list((tmp_path / ".unref_cache").rglob("externals"))

    main = tmp_path / "main.py"
    main.write_text(main.read_text() + "\n\ndef added():\n    pass\n")
    assert run(cwd=tmp_path, cache=True) == run(cwd=tmp_path)


@pytest.mark.skipif(os.name == "nt", reason="Windows does not give the time of the last change of a file")
def test_changes_seen_without_reading(tmp_path: Path) -> None:
    """Files that look the same are not read again, but every change to them is seen."""
    source = tmp_path / "example.py"
    source.write_text("def one(): pass\n")
    # A stamp is kept only if the file changed before the cached check, so the other check comes first.
    expected = run(cwd=tmp_path)
    assert run(cwd=tmp_path, cache=True) == expected
    assert list((tmp_path / ".unref_cache").rglob("contents"))

    stat = source.stat()
    source.write_text("def six(): pass\n")
    os.utime(source, ns=(stat.st_atime_ns, stat.st_mtime_ns))
    assert "'six'" in run(cwd=tmp_path, cache=True).stdout


@pytest.mark.skipif(os.name == "nt", reason="Windows does not give the time of the last change of a directory")
def test_changed_directories(tmp_path: Path) -> None:
    """Directories that look the same are not listed again, but every change to what they select is seen."""
    shutil.copytree(CASES_DIR / "gitignore", tmp_path, dirs_exist_ok=True)
    (tmp_path / ".git").mkdir()
    package = tmp_path / "package"
    (package / "nested").mkdir(parents=True)
    module = package / "nested" / "module.py"
    shutil.copy(CASES_DIR / "function" / "main.py", module)

    def is_checked(exclude: list[str] | None = None) -> bool:
        expected = run(cwd=tmp_path, exclude=exclude)
        assert run(cwd=tmp_path, exclude=exclude, cache=True) == expected
        # The second check uses the listings that the first one kept.
        assert run(cwd=tmp_path, exclude=exclude, cache=True) == expected
        return "module.py" in expected.stdout

    assert is_checked()
    assert list((tmp_path / ".unref_cache").rglob("listings"))

    # An ignore file changes what is selected in the directories below it, which do not change.
    ignore = package / ".gitignore"
    ignore.write_text("module.py\n")
    assert not is_checked()
    ignore.unlink()
    assert is_checked()

    assert not is_checked(["package/nested/module.py"])
    assert is_checked()

    module.rename(package / "nested" / "module.txt")
    assert not is_checked()
    (package / "nested" / "module.txt").rename(module)
    assert is_checked()
    shutil.rmtree(package)
    assert not is_checked()
