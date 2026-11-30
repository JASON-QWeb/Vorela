"""Run with the local voice service's Python environment."""

import json
from pathlib import Path
import runpy
import sys
import unittest

from pydantic import ValidationError


class VoiceInputTest(unittest.TestCase):
    def test_speech_input_counts_unicode_codepoints(self):
        models = Path(__file__).resolve().parents[1] / "runtime" / "models"
        sys.path.insert(0, str(models))
        try:
            request = runpy.run_path(str(models / "voice-service.py"))["SpeechRequest"]
        finally:
            sys.path.pop(0)
        text = "🎵" * 598 + "e\u0301"
        self.assertEqual(request(model="voice", input=f"\u0085{text}\n").input, text)
        for invalid in (text + "字", "   "):
            with self.assertRaises(ValidationError):
                request(model="voice", input=invalid)
        cases = Path(__file__).with_name("fixtures") / "composer-whitespace.json"
        for raw, expected in json.loads(cases.read_text(encoding="utf-8")):
            with self.subTest(raw=ascii(raw)):
                if expected:
                    self.assertEqual(request(model="voice", input=raw).input, expected)
                else:
                    with self.assertRaises(ValidationError):
                        request(model="voice", input=raw)


if __name__ == "__main__":
    unittest.main()
