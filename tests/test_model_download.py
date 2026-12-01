"""Exercise voice retry decisions without transferring model weights."""
import errno
import os
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

import httpx

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "runtime" / "models"))
import model_fetch as model


class VoiceDownloadTest(unittest.TestCase):
    def attempts(self, error, source="auto", retries=2):
        env = {"VORELA_VOICE_SOURCE": source, "VORELA_VOICE_RETRIES": str(retries),
               "HF_ENDPOINT": model.OFFICIAL}
        with patch.dict(os.environ, env), patch.object(model, "fetch", side_effect=error) as fetch, \
             patch.object(model, "report") as report, patch.object(model.time, "sleep") as sleep:
            with self.assertRaises(type(error)):
                model.fetch_voice("repo", "revision", (), Path("."))
        return [call.kwargs["endpoint"] for call in fetch.call_args_list], report, sleep

    def test_network_failover(self):
        wrapped = RuntimeError()
        wrapped.__cause__ = httpx.ReadTimeout("timed out")
        endpoints, report, sleep = self.attempts(wrapped)
        self.assertEqual(endpoints, [model.OFFICIAL, model.OFFICIAL, model.MIRROR])
        self.assertEqual([call.args[0] for call in sleep.call_args_list], [5, 10])
        self.assertEqual(report.call_args_list[-2].kwargs["source"], "mirror")
        report.assert_called_with("download_error", reason="network")

    def test_source_and_budget(self):
        for source, endpoint in (("official", model.OFFICIAL), ("mirror", model.MIRROR)):
            endpoints, _, _ = self.attempts(TimeoutError(), source)
            self.assertEqual(endpoints, [endpoint] * 3)
        endpoints, _, sleep = self.attempts(TimeoutError(), retries=0)
        self.assertEqual(endpoints, [model.OFFICIAL])
        sleep.assert_not_called()

    def test_rate_limit(self):
        response = httpx.Response(429, headers={"Retry-After": "42"})
        error = httpx.HTTPStatusError("rate limited", request=httpx.Request("GET", model.OFFICIAL), response=response)
        endpoints, _, sleep = self.attempts(error)
        self.assertEqual(endpoints, [model.OFFICIAL] * 3)
        self.assertEqual([call.args[0] for call in sleep.call_args_list], [42, 42])

    def test_local_error_is_terminal(self):
        for code, reason in ((errno.ENOSPC, "space"), (errno.EACCES, "permission")):
            _, report, sleep = self.attempts(OSError(code, os.strerror(code)))
            sleep.assert_not_called()
            report.assert_called_once_with("download_error", reason=reason)


if __name__ == "__main__":
    unittest.main()
