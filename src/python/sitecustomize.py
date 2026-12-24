"""
Serves tooweak's mutated copy of one file to every interpreter that inherits the environment.

`TOOWEAK_TARGET` names the real file, `TOOWEAK_PATCH` the mutated text, and `TOOWEAK_MARKS` the
directory where each process that compiled the mutated text leaves a file named by its PID. The
target's bytecode cache is neither read nor written. With `TOOWEAK_SERVE` instead, a fork installs
the copy later, on its own, and its child interpreters find the same three in the request that the
file `TOOWEAK_FORK` holds. Where pytest rewrites the target's asserts, as
for a plugin, it rewrites the mutated text, in memory. `linecache`, and with it `inspect` and
`traceback`, reads the mutated text too. A test may mock `open` or `os.path.realpath` while it loads
the target, so the text is read and both are looked up here. A process compiled the mutated text when
a loader that read it returned code. A `sitecustomize` later on
`sys.path` still runs after this one and takes its place in `sys.modules`.
"""

import ast
import importlib.machinery
import importlib.util
import io
import linecache
import os
import pathlib
import sys


def _install(target: str, patch: str, marks: str) -> None:
    loader = importlib.machinery.SourceFileLoader
    path_stats, get_data = loader.path_stats, loader.get_data
    get_code, source_to_code = loader.get_code, loader.source_to_code
    updatecache = linecache.updatecache
    open_file, realpath, getpid = open, os.path.realpath, os.getpid
    with open_file(patch, "rb") as file:
        source = file.read()
    real: dict[str, bool] = {target: True}
    served = 0

    def is_target(path: str | os.PathLike[str]) -> bool:
        key = os.fspath(path)
        if key not in real:
            real[key] = realpath(key) == target
        return real[key]

    def patched_path_stats(self, path):
        if is_target(path):
            raise OSError("tooweak: the mutated file has no bytecode cache")
        return path_stats(self, path)

    def mark() -> None:
        open_file(f"{marks}/{getpid()}", "a").close()

    def patched_get_data(self, path):
        nonlocal served
        if is_target(path):
            served += 1
            return source
        return get_data(self, path)

    def patched_get_code(self, fullname):
        before = served
        code = get_code(self, fullname)
        if served > before:
            mark()
        return code

    def patched_source_to_code(self, data, path, *args, **kwargs):
        code = source_to_code(self, data, path, *args, **kwargs)
        if served and is_target(path):
            mark()
        return code

    def is_cached(name: str) -> bool:
        entry = linecache.cache.get(name, ())
        return len(entry) == 4 and is_target(entry[3])

    def patched_updatecache(filename, module_globals=None):
        found = updatecache(filename, module_globals)
        if not is_cached(filename):
            return found
        lines = io.StringIO(importlib.util.decode_source(source)).readlines()
        lines[-1:] = [line.removesuffix("\n") + "\n" for line in lines[-1:]]
        entry = linecache.cache[filename]
        vars(linecache)["cache"][filename] = (*entry[:2], lines, *entry[3:])
        return lines

    loader.path_stats = patched_path_stats
    loader.get_data = patched_get_data
    loader.get_code = patched_get_code
    loader.source_to_code = patched_source_to_code
    vars(linecache)["updatecache"] = patched_updatecache
    for name in filter(is_cached, list(linecache.cache)):
        del linecache.cache[name]
    _rewrite_the_mutant(is_target, source, mark)


def _rewrite_the_mutant(is_target, source, mark) -> None:
    """Have pytest rewrite the mutant, not the file on disk, wherever it rewrites the target's asserts."""

    def patch(rewrite) -> None:
        hook = rewrite.AssertionRewritingHook
        exec_module = hook.exec_module

        def exec_mutant(self, module) -> None:
            origin = module.__spec__.origin
            if origin is None or not is_target(origin):
                exec_module(self, module)
                return
            tree = ast.parse(source, filename=origin)
            rewrite.rewrite_asserts(tree, source, origin, self.config)
            code = compile(tree, origin, "exec", dont_inherit=True)
            mark()
            self._rewritten_names[module.__name__] = pathlib.Path(origin)
            exec(code, module.__dict__)  # noqa: S102

        hook.exec_module = exec_mutant

    name = "_pytest.assertion.rewrite"
    if name in sys.modules:
        patch(sys.modules[name])
        return

    class Watch:
        @staticmethod
        def find_spec(fullname, path=None, target=None):
            if fullname != name:
                return None
            sys.meta_path.remove(Watch)
            spec = importlib.machinery.PathFinder.find_spec(fullname, path)
            if spec is None or spec.loader is None:
                return spec
            exec_module = spec.loader.exec_module

            def exec_and_patch(module) -> None:
                exec_module(module)
                patch(module)

            spec.loader.exec_module = exec_and_patch
            return spec

    sys.meta_path.insert(0, Watch)


def _chain() -> None:
    here = os.path.dirname(os.path.realpath(__file__))
    rest = [entry for entry in sys.path if os.path.realpath(entry or os.curdir) != here]
    spec = importlib.machinery.PathFinder.find_spec("sitecustomize", rest)
    if spec is not None and spec.loader is not None:
        module = importlib.util.module_from_spec(spec)
        sys.modules["sitecustomize"] = module
        spec.loader.exec_module(module)


def _install_request(path: str) -> None:
    import json

    with open(path, "rb") as file:
        request = json.load(file)
    if request["target"] is not None:
        _install(request["target"], request["patch"], request["marks"])


if os.environ.get("TOOWEAK_TARGET"):
    _install(os.environ["TOOWEAK_TARGET"], os.environ["TOOWEAK_PATCH"], os.environ["TOOWEAK_MARKS"])
elif os.environ.get("TOOWEAK_SERVE") and os.environ.get("TOOWEAK_CLAIMED") in (None, str(os.getpid())):
    import _tooweak_fork

    _tooweak_fork.server = _tooweak_fork.Server(_install)
elif os.path.isfile(os.environ.get("TOOWEAK_FORK", "")):
    _install_request(os.environ["TOOWEAK_FORK"])
_chain()
