import ast
import subprocess
from pathlib import Path

ROOT = Path(__file__).parents[2]


def strings_as_statements(source: str) -> list[int]:
    return [
        node.lineno
        for node in ast.walk(ast.parse(source))
        if isinstance(node, ast.Expr) and isinstance(node.value, ast.Constant) and isinstance(node.value.value, str)
    ]


def test_a_string_after_a_statement_is_found_and_a_used_one_is_not():
    assert strings_as_statements('LIMIT = 1\n"""Why one."""\nprint("text")\n') == [2]


def test_python_files_hold_no_prose_in_strings():
    listed = subprocess.run(
        ["git", "ls-files", "-z", "-co", "--exclude-standard", "*.py"], cwd=ROOT, check=True, capture_output=True
    )
    names = [name for name in listed.stdout.decode().split("\0") if name]
    assert names
    assert [
        f"{name}:{line}" for name in names for line in strings_as_statements((ROOT / name).read_text("utf-8"))
    ] == []
