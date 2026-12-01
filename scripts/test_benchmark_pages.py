import unittest

import benchmark_pages as pages


class BenchmarkPagesTests(unittest.TestCase):
    def test_match_run(self) -> None:
        workflow = {
            "head_sha": "abc",
            "run_started_at": "2026-11-01T12:00:00Z",
            "updated_at": "2026-11-01T12:03:00Z",
        }
        run = {"commit": {"hash": "abc"}, "date": "2026-11-01T12:03:00.500Z"}
        others = [
            {**run, "commit": {"hash": "def"}},
            {**run, "date": "2026-11-01T11:59:59Z"},
            {**run, "date": "2026-11-01T12:03:01Z"},
        ]
        self.assertIsNone(pages.match_run(workflow, others))
        self.assertEqual(pages.match_run(workflow, [*others, run]), run)
        with self.assertRaisesRegex(ValueError, "Multiple"):
            pages.match_run(workflow, [run, run])

    def test_render(self) -> None:
        results: list[dict] = [
            {"benchmark": {"uri": pages.uri(group, fixture, impl)}, "value": 0.001}
            for group, (fixtures, implementations) in pages.GROUPS.items()
            for fixture in fixtures
            for impl in implementations
        ]
        keys = {result["benchmark"]["uri"] for result in results}
        self.assertIn(pages.RUST + "parse::uv-ci[ayaml]", keys)
        self.assertIn(pages.RUST + "deserialize_services_128::deser-yaml", keys)
        self.assertIn(pages.PYTHON + "test_dumps[airflow-compose]", keys)
        self.assertIn(pages.PYTHON + "test_dumps[airflow-compose-pyyaml-libyaml]", keys)

        html = pages.render(
            {
                "results": results,
                "commit": {"hash": "abc"},
                "date": "2026-11-01T12:00:00Z",
                "url": "https://app.codspeed.io/",
            }
        )
        self.assertRegex(html, r"PyYAML \d+\.\d+")
        self.assertRegex(html, r"ayaml \d+\.\d+")
        self.assertEqual(html.count('scope="row"'), len(results))

    def test_faster_competitor(self) -> None:
        chart = pages.chart("uv-ci", {"astral-yaml": 0.001, "ayaml": 0.0005})
        self.assertIn("--width:50.0000%", chart)
        self.assertIn("<td>500.00 µs</td><td>0.50×</td>", chart)

    def test_reject_invalid_results(self) -> None:
        result = {"benchmark": {"uri": pages.PYTHON + "test_load[uv-ci]"}, "value": 1}
        with self.assertRaisesRegex(ValueError, "Missing"):
            pages.timings([result])
        with self.assertRaisesRegex(ValueError, "duplicate"):
            pages.timings([result, result])
        with self.assertRaisesRegex(ValueError, "Unexpected"):
            pages.timings([{"benchmark": {"uri": pages.RUST + "unknown"}, "value": 1}])
        for value in (None, 0, -1, float("nan"), float("inf")):
            with (
                self.subTest(value=value),
                self.assertRaisesRegex(ValueError, "Invalid"),
            ):
                pages.timings([{**result, "value": value}])
