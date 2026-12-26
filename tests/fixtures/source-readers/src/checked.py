import ast
import inspect
import sys
import types


def checked(function):
    """Compile the function again from the source of its module, as runtime type checkers do."""
    tree = ast.parse(inspect.getsource(sys.modules[function.__module__]))
    node = next(node for node in tree.body if getattr(node, "name", None) == function.__name__)
    node.decorator_list = []
    code = compile(ast.Module([node], []), function.__code__.co_filename, "exec")
    body = next(const for const in code.co_consts if isinstance(const, types.CodeType))
    return types.FunctionType(body, function.__globals__, function.__name__)
