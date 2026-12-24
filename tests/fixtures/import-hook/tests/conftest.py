import importlib.machinery
import sys


class Loader(importlib.machinery.SourceFileLoader):
    """Compile the source on its own, as the import hooks of runtime type checkers do."""

    def source_to_code(self, data, path, *, _optimize=-1):
        return compile(data, path, "exec", dont_inherit=True, optimize=_optimize)


class Finder:
    @staticmethod
    def find_spec(name, path=None, target=None):
        if name != "hooked":
            return None
        spec = importlib.machinery.PathFinder.find_spec(name, path)
        spec.loader = Loader(name, spec.origin)
        return spec


sys.meta_path.insert(0, Finder)
