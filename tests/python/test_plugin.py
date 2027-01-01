from __future__ import annotations

import os
from typing import TYPE_CHECKING

import pytest

if TYPE_CHECKING:
    from collections.abc import Callable

    from conftest import Probed

CALC = """def sign(value):
    if value > 0:
        return 1
    return -1


def one(): return 1
"""


def test_lines_are_recorded_per_test_and_per_parameter(pytester: pytest.Pytester, probe: Callable[..., Probed]) -> None:
    pytester.makepyfile(
        calc=CALC,
        test_calc="""
        import pytest

        from calc import sign


        @pytest.mark.parametrize("value", [5, -5])
        def test_sign(value):
            assert sign(value) in (1, -1)
        """,
    )
    probed = probe(files=["calc.py"])
    probed.result.assert_outcomes(passed=2)
    assert probed.lines["test_calc.py::test_sign[5]"] == {"calc.py": {2, 3}}
    assert probed.lines["test_calc.py::test_sign[-5]"] == {"calc.py": {2, 4}}
    assert probed.outcomes == {"test_calc.py::test_sign[5]": "passed", "test_calc.py::test_sign[-5]": "passed"}


def test_a_function_whose_body_shares_its_first_line_is_executed(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.makepyfile(calc=CALC, test_calc="from calc import one\n\n\ndef test_one():\n    one()\n")
    assert probe(files=["calc.py"]).lines["test_calc.py::test_one"] == {"calc.py": {7}}


def test_the_lines_of_a_shared_fixture_are_kept_with_each_test_that_uses_it(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.makepyfile(
        calc=CALC,
        test_calc="""
        import pytest

        from calc import one, sign


        @pytest.fixture(scope="module", params=[5, -5])
        def got(request):
            return sign(request.param)


        @pytest.fixture
        def own():
            return one()


        def test_first(got):
            sign(1)


        def test_second(own, got):
            pass


        def test_nothing():
            pass
        """,
    )
    probed = probe(files=["calc.py"])
    probed.result.assert_outcomes(passed=5)
    assert probed.lines["test_calc.py::test_first[5]"] == {"calc.py": {2, 3}}
    assert probed.lines["test_calc.py::test_second[5]"] == {"calc.py": {7}}
    assert probed.fixtures == [
        ({"calc.py": {2, 3}}, ["test_calc.py::test_first[5]", "test_calc.py::test_second[5]"]),
        ({"calc.py": {2, 4}}, ["test_calc.py::test_first[-5]", "test_calc.py::test_second[-5]"]),
    ]


def test_a_shared_fixture_has_the_lines_its_first_test_already_ran(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.makepyfile(
        calc=CALC,
        test_calc="""
        import pytest

        from calc import one, sign


        @pytest.fixture(scope="module")
        def inner():
            return sign(5)


        @pytest.fixture(scope="module")
        def outer(request):
            return one() + request.getfixturevalue("inner")


        def test_first(request):
            sign(5)
            request.getfixturevalue("outer")


        def test_second(outer):
            pass
        """,
    )
    both = ["test_calc.py::test_first", "test_calc.py::test_second"]
    fixtures = probe(files=["calc.py"]).fixtures
    assert ({"calc.py": {2, 3, 7}}, both) in fixtures


def test_code_run_by_collection_and_hooks_belongs_to_no_test(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.makepyfile(calc=CALC, test_calc="import calc\n\ncalc.sign(1)\n\n\ndef test_nothing():\n    pass\n")
    pytester.makeconftest(
        """
        import calc


        def pytest_runtest_logstart(nodeid):
            calc.sign(1)


        def pytest_runtest_logfinish(nodeid):
            calc.sign(-1)


        def pytest_sessionfinish():
            calc.one()
        """
    )
    assert probe(files=["calc.py"]).lines == {"test_calc.py::test_nothing": {}}


def test_outcomes_join_every_phase(pytester: pytest.Pytester, probe: Callable[..., Probed]) -> None:
    pytester.makepyfile(
        test_phases="""
        import pytest


        @pytest.fixture
        def broken_setup():
            raise RuntimeError


        @pytest.fixture
        def broken_teardown():
            yield
            raise RuntimeError


        def test_passes():
            pass


        def test_fails():
            assert False


        def test_skips():
            pytest.skip("no")


        @pytest.mark.xfail
        def test_xfails():
            assert False


        @pytest.mark.xfail
        def test_xpasses():
            pass


        def test_setup_errors(broken_setup):
            pass


        def test_teardown_errors(broken_teardown):
            pass
        """
    )
    outcomes = {test.split("::")[1]: outcome for test, outcome in probe().outcomes.items()}
    assert outcomes == {
        "test_passes": "passed",
        "test_fails": "failed",
        "test_skips": "skipped",
        "test_xfails": "skipped",
        "test_xpasses": "skipped",
        "test_setup_errors": "failed",
        "test_teardown_errors": "failed",
    }


def test_collection_errors_are_recorded(pytester: pytest.Pytester, probe: Callable[..., Probed]) -> None:
    pytester.makepyfile(test_ok="def test_ok():\n    pass\n", test_broken="import no_such_module\n")
    probed = probe("--continue-on-collection-errors")
    assert probed.records[0]["errors"] == ["test_broken.py"]
    assert probed.outcomes == {"test_ok.py::test_ok": "passed"}


def test_a_conftest_that_fails_to_import_is_recorded_as_a_collection_error(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.makeconftest("import no_such_module\n")
    pytester.makepyfile(test_ok="def test_ok():\n    pass\n")
    probed = probe()
    assert probed.result.ret == 4
    assert [record["errors"] for record in probed.records] == [["conftest.py"]]
    assert probed.outcomes == {}


def test_a_record_that_cannot_be_written_keeps_the_conftest_import_error(
    pytester: pytest.Pytester, probe: Callable[..., Probed], monkeypatch: pytest.MonkeyPatch
) -> None:
    probe()
    monkeypatch.setenv("TOOWEAK_OUT", str(pytester.path / "missing"))
    pytester.makeconftest("import no_such_module\n")
    result = pytester.runpytest_subprocess()
    assert result.ret == 4
    result.stderr.fnmatch_lines(["ImportError while loading conftest*"])


def test_a_test_imported_from_another_file_has_its_lines_there(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.makepyfile(common="def test_there():\n    pass\n", test_here="from common import test_there\n")
    [test] = probe(files=["common.py"]).records[0]["tests"].values()
    assert [os.path.basename(test[key]) for key in ("path", "defined")] == ["test_here.py", "common.py"]
    assert test["span"] == [1, 2]


def test_a_test_behind_a_wrapper_from_another_file_has_no_lines(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.makepyfile(
        common="def hide(test):\n    def wrapper():\n        test()\n\n    return wrapper\n",
        test_here="from common import hide\n\n\n@hide\ndef test_x():\n    pass\n",
    )
    [test] = probe(files=["common.py"]).records[0]["tests"].values()
    assert test == {"path": test["path"], "defined": test["path"], "span": None}


def test_selection_keeps_only_the_listed_tests(pytester: pytest.Pytester, probe: Callable[..., Probed]) -> None:
    pytester.makepyfile(
        test_three="def test_a():\n    pass\n\n\ndef test_b():\n    pass\n\n\ndef test_c():\n    pass\n"
    )
    probed = probe(select=["test_three.py::test_b"])
    probed.result.assert_outcomes(passed=1, deselected=2)
    assert probed.outcomes == {"test_three.py::test_b": "passed"}
    assert probed.records[0]["left_out"] == 2


def test_selection_runs_the_tests_in_the_listed_order(pytester: pytest.Pytester, probe: Callable[..., Probed]) -> None:
    pytester.makepyfile(
        test_three="def test_a():\n    pass\n\n\ndef test_b():\n    pass\n\n\ndef test_c():\n    pass\n"
    )
    probed = probe("-v", select=["test_three.py::test_c", "test_three.py::test_a"])
    probed.result.assert_outcomes(passed=2, deselected=1)
    probed.result.stdout.fnmatch_lines(["*test_three.py::test_c PASSED*", "*test_three.py::test_a PASSED*"])


def test_a_new_parameter_id_is_recorded_as_the_one_it_replaced(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.mkdir("unit[1]").joinpath("test_key.py").write_text(
        "import pytest\n\n"
        "@pytest.mark.parametrize('key', ['new 1', 'kept', 'new 2'])\n"
        "def test_one(key):\n    if key == 'new 2': pytest.skip()\n\n"
        "@pytest.mark.parametrize('key', ['new 1', 'new 2'])\ndef test_fewer_before(key): pass\n\n"
        "def test_two(): pass\n"
    )
    names = ["test_one[old 1]", "test_one[old 2]", "test_one[kept]", "test_fewer_before[old]", "test_two"]
    known = [f"unit[1]/test_key.py::{name}" for name in names]
    outcomes = {test.rpartition("::")[2]: outcome for test, outcome in probe(known=known).outcomes.items()}
    assert outcomes == {
        "test_one[old 1]": "passed",
        "test_one[kept]": "passed",
        "test_one[old 2]": "skipped",
        "test_fewer_before[new 1]": "passed",
        "test_fewer_before[new 2]": "passed",
        "test_two": "passed",
    }
    probed = probe(known=known, select=[known[4], known[1], known[0]])
    assert [test.rpartition("::")[2] for test in probed.outcomes] == ["test_two", "test_one[old 2]", "test_one[old 1]"]
    assert probed.records[0]["left_out"] == 3


def test_selection_keeps_a_test_whose_id_holds_a_line_separator(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.makeini("[pytest]\ndisable_test_id_escaping_and_forfeit_all_rights_to_community_support = true")
    pytester.makepyfile(
        test_a='import pytest\n\n@pytest.mark.parametrize("x", [1], ids=["a\\u2028b"])\ndef test_x(x): pass\n'
    )
    name = "test_a.py::test_x[a\u2028b]"
    assert probe(select=[name]).outcomes == {name: "passed"}


@pytest.mark.parametrize("start", ["os.execv(sys.executable, command)", "sys.exit(subprocess.call(command))"])
def test_a_session_that_conftest_starts_again_is_recorded(
    pytester: pytest.Pytester, probe: Callable[..., Probed], start: str
) -> None:
    pytester.makeconftest(
        f"""
        import os
        import subprocess
        import sys

        if "AGAIN" not in os.environ:
            os.environ["AGAIN"] = "1"
            command = [sys.executable, "-m", "pytest", *sys.argv[1:]]
            {start}
        """
    )
    pytester.makepyfile(test_one="def test_a():\n    pass\n")
    assert probe().outcomes == {"test_one.py::test_a": "passed"}


def test_the_environment_stays_as_it_was_before_the_first_plugin(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.makepyfile(
        early="import os\n\nSEEN = {key for key in os.environ if not key.startswith('PYTEST_')}\n",
        test_one="""
        import os

        import early


        def test_a():
            assert {key for key in os.environ if not key.startswith("PYTEST_")} == early.SEEN
        """,
    )
    pytester.syspathinsert()
    assert probe("-p", "early").outcomes == {"test_one.py::test_a": "passed"}


def test_a_session_inside_a_test_is_not_recorded(pytester: pytest.Pytester, probe: Callable[..., Probed]) -> None:
    pytester.makepyfile(
        test_outer="""
        import os
        import subprocess
        import sys

        import pytest


        def test_outer(tmp_path):
            inner = tmp_path / "test_inner.py"
            inner.write_text("def test_inner(): assert 0")
            assert pytest.main([str(inner)]) == 1
            assert subprocess.run([sys.executable, "-m", "pytest", inner]).returncode == 1
            assert not [name for name in os.listdir(os.environ["TOOWEAK_OUT"]) if name.endswith(".json")]
        """
    )
    probed = probe()
    assert probed.outcomes == {"test_outer.py::test_outer": "passed"}
    assert len(probed.records) == 1


def test_a_test_another_plugin_deselects_last_does_not_count_as_left_out(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.makeconftest(
        """
        import pytest


        @pytest.hookimpl(wrapper=True)
        def pytest_collection_modifyitems(items):
            yield
            items[:] = [item for item in items if item.name != "test_b"]
        """
    )
    pytester.makepyfile(test_two="def test_a():\n    pass\n\n\ndef test_b():\n    pass\n")
    probed = probe(select=["test_two.py::test_a"])
    assert probed.outcomes == {"test_two.py::test_a": "passed"}
    assert probed.records[0]["left_out"] == 0


def test_the_baseline_records_how_long_each_test_took(pytester: pytest.Pytester, probe: Callable[..., Probed]) -> None:
    pytester.makepyfile(
        calc=CALC,
        test_calc="""
        import time

        import pytest

        from calc import sign


        @pytest.fixture
        def slow():
            time.sleep(0.2)


        def test_slow(slow):
            assert sign(1) == 1


        def test_fast():
            assert sign(-1) == -1
        """,
    )
    durations = probe(files=["calc.py"]).records[0]["durations"]
    assert durations["test_calc.py::test_slow"] >= 0.2
    assert durations["test_calc.py::test_fast"] < 0.1


def test_a_session_that_crashes_while_finishing_leaves_no_record(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.makepyfile(test_ok="def test_ok():\n    pass\n")
    pytester.makeconftest("def pytest_sessionfinish():\n    raise RuntimeError('crash')\n")
    probed = probe()
    assert probed.records == []


def test_under_xdist_the_controller_keeps_outcomes_and_the_workers_keep_lines(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.makepyfile(
        calc=CALC,
        test_calc="""
        import pytest

        from calc import sign


        @pytest.mark.parametrize("value", [5, -5, 6, -6])
        def test_sign(value):
            assert sign(value) in (1, -1)
        """,
    )
    alone = probe(files=["calc.py"])
    spread = probe("-n", "2", files=["calc.py"])
    spread.result.assert_outcomes(passed=4)
    assert len(spread.records) == 3
    with_outcomes = [record for record in spread.records if record["outcomes"]]
    with_lines = [record for record in spread.records if record["lines"]]
    assert len(with_outcomes) == 1
    assert not with_outcomes[0]["lines"]
    assert all(not record["outcomes"] for record in with_lines)
    assert spread.lines == alone.lines
    assert spread.outcomes == alone.outcomes


def test_busy_monitoring_tool_ids_are_skipped_until_none_is_free(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.makepyfile(calc=CALC, test_calc="from calc import one\n\n\ndef test_one():\n    one()\n")
    pytester.makeconftest("import sys\n\nfor tool in (4, 5):\n    sys.monitoring.use_tool_id(tool, 'other')\n")
    assert probe(files=["calc.py"]).lines == {"test_calc.py::test_one": {"calc.py": {7}}}
    pytester.makeconftest("import sys\n\nfor tool in range(6):\n    sys.monitoring.use_tool_id(tool, 'other')\n")
    probed = probe(files=["calc.py"])
    assert probed.result.ret != 0
    assert "every sys.monitoring tool id is taken" in probed.result.stderr.str() + probed.result.stdout.str()


def test_the_monitoring_tool_id_is_free_once_the_session_ends(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.makepyfile(calc=CALC, test_calc="from calc import one\n\n\ndef test_one():\n    one()\n")
    pytester.makeconftest(
        """
        import sys


        def pytest_unconfigure():
            names = [sys.monitoring.get_tool(tool) for tool in range(6)]
            open("tools.txt", "w").write(repr(names))
        """
    )
    probe(files=["calc.py"]).result.assert_outcomes(passed=1)
    assert "tooweak" not in (pytester.path / "tools.txt").read_text()


def test_testpaths_globs_resolve_to_the_directories_pytest_collects(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.makeini("[pytest]\ntestpaths = pkg/*/checks missing\n")
    checks = pytester.mkpydir("pkg").joinpath("a", "checks")
    checks.mkdir(parents=True)
    checks.joinpath("test_x.py").write_text("def test_x():\n    pass\n")
    probed = probe()
    probed.result.assert_outcomes(passed=1)
    assert probed.records[0]["testpaths"] == [os.path.realpath(checks), os.path.realpath(pytester.path / "missing")]


def test_each_collected_test_gets_its_file_and_function_lines(
    pytester: pytest.Pytester, probe: Callable[..., Probed]
) -> None:
    pytester.makepyfile(
        calc=CALC,
        test_calc="""
        import pytest


        @pytest.mark.parametrize("value", [1])
        def test_decorated(value):
            assert value
        """,
    )
    tests = probe(files=["calc.py"]).records[0]["tests"]
    path = os.path.realpath(pytester.path / "test_calc.py")
    assert tests == {"test_calc.py::test_decorated[1]": {"path": path, "defined": path, "span": [4, 6]}}


def test_a_pytest_started_by_a_test_writes_no_record(pytester: pytest.Pytester, probe: Callable[..., Probed]) -> None:
    inner = pytester.mkdir("inner")
    inner.joinpath("test_inner.py").write_text("def test_inner():\n    pass\n")
    pytester.makepyfile(
        test_outer="""
        import subprocess
        import sys


        def test_outer():
            subprocess.run([sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", "inner"], check=True)
        """
    )
    probed = probe("--ignore=inner")
    probed.result.assert_outcomes(passed=1)
    assert len(probed.records) == 1
    assert probed.outcomes == {"test_outer.py::test_outer": "passed"}
