"""
Serves tooweak's mutated copy of one file to every interpreter that inherits the environment.

`TOOWEAK_TARGET` names the real file, `TOOWEAK_PATCH` the mutated text, and `TOOWEAK_MARKS` the
directory where each process that compiled the mutated text leaves a file named by its PID. The
target's bytecode cache is neither read nor written. A `sitecustomize` later on `sys.path` still
runs after this one and takes its place in `sys.modules`.
"""

import importlib.machinery
import importlib.util
import os
import sys


def _install(target: str, patch: str, marks: str) -> None:
    loader = importlib.machinery.SourceFileLoader
    path_stats, get_data, source_to_code = loader.path_stats, loader.get_data, loader.source_to_code
    real: dict[str, bool] = {}

    def is_target(path: str | os.PathLike[str]) -> bool:
        key = os.fspath(path)
        if key not in real:
            real[key] = os.path.realpath(key) == target
        return real[key]

    def patched_path_stats(self, path):
        if is_target(path):
            raise OSError("tooweak: the mutated file has no bytecode cache")
        return path_stats(self, path)

    def patched_get_data(self, path):
        if is_target(path):
            with open(patch, "rb") as file:
                return file.read()
        return get_data(self, path)

    def patched_source_to_code(self, data, path, *args, **kwargs):
        if is_target(path):
            open(os.path.join(marks, str(os.getpid())), "a").close()
        return source_to_code(self, data, path, *args, **kwargs)

    loader.path_stats = patched_path_stats
    loader.get_data = patched_get_data
    loader.source_to_code = patched_source_to_code


def _chain() -> None:
    here = os.path.dirname(os.path.realpath(__file__))
    rest = [entry for entry in sys.path if os.path.realpath(entry or os.curdir) != here]
    spec = importlib.machinery.PathFinder.find_spec("sitecustomize", rest)
    if spec is not None and spec.loader is not None:
        module = importlib.util.module_from_spec(spec)
        sys.modules["sitecustomize"] = module
        spec.loader.exec_module(module)


if os.environ.get("TOOWEAK_TARGET"):
    _install(os.environ["TOOWEAK_TARGET"], os.environ["TOOWEAK_PATCH"], os.environ["TOOWEAK_MARKS"])
_chain()
