# /// script
# dependencies = ["playwright"]
# ///
"""Run with Chrome and FFmpeg installed: uv run tests/browser/studio_controls.py"""

from contextlib import ExitStack
import io
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import tempfile
import unittest
import wave

from playwright.sync_api import expect, sync_playwright


ROOT = Path(__file__).resolve().parents[2]


def audio_file(title):
    data = io.BytesIO()
    with wave.open(data, "wb") as wav:
        wav.setparams((1, 2, 24000, 0, "NONE", ""))
        wav.writeframes(bytes(4800))
    return {"name": title + ".wav", "mimeType": "audio/wav", "buffer": data.getvalue()}


class StudioControls(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        stack = ExitStack()
        cls.addClassCleanup(stack.close)
        data = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        cls.settings_file = data / "settings.json"
        target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
        subprocess.run(["cargo", "build", "--locked", "--target-dir", target], cwd=ROOT, check=True)
        server = stack.enter_context(subprocess.Popen(
            [target / "debug/vorela", "--no-open"], cwd=ROOT, stdout=subprocess.PIPE, text=True,
            env={**os.environ, "VORELA_PORT": "0", "VORELA_DATA_DIR": str(data),
                 "VORELA_ENV_FILE": str(data / ".env")},
        ))
        stack.callback(server.terminate)
        address = re.search(r"127\.0\.0\.1:\d+", server.stdout.readline())
        if not address:
            raise RuntimeError("Studio did not announce its listening address")
        admin = json.loads((data / "access.json").read_text())["admin"]
        cls.url = f"http://{address[0]}/#{admin}"
        driver = stack.enter_context(sync_playwright())
        cls.browser = driver.chromium.launch(channel="chrome")
        stack.callback(cls.browser.close)

    def setUp(self):
        self.page = self.browser.new_page()
        self.addCleanup(self.page.close)
        self.page.set_default_timeout(5000)
        self.page.goto(self.url)
        expect(self.page.locator("#bgmCount")).to_contain_text("首")

    def test_play_selected_bgm_after_next_and_filter(self):
        page = self.page
        page.locator("#addBgm").set_input_files([audio_file("Funk"), audio_file("Glass")])
        expect(page.locator("#bgmCount")).to_have_text("共 2 首")

        def control(button):
            with page.expect_response("**/api/bgm/control") as response:
                button.click()
            self.assertTrue(response.value.ok)
            return response.value.json()["bgm"]

        funk = control(page.locator("#toggleBgm"))
        self.assertEqual(funk["title"], "Funk")
        glass = control(page.locator("#nextBgm"))
        self.assertEqual(glass["title"], "Glass")
        page.locator("#bgmFilter").fill("Funk")
        tracks = page.locator("#bgmTracks")
        expect(tracks.locator("option")).to_have_count(1)
        expect(tracks).to_have_value(funk["track_id"])
        # The select already shows Funk. Chromium emits no change for this choice.
        tracks.press("Home")
        played = control(page.get_by_role("button", name="播放此首"))
        self.assertEqual(played["track_id"], funk["track_id"])
        self.assertEqual(played["revision"], glass["revision"] + 1)
        self.assertTrue(played["enabled"])

    def test_two_enter_presses_while_credential_save_is_pending(self):
        page = self.page
        page.get_by_role("button", name="设置", exact=True).click()
        key = page.locator("#key-llm")
        save = key.locator("..").get_by_role("button", name="保存", exact=True)
        pending = []
        page.route("**/api/key/llm", lambda route: pending.append(route))
        key.fill(secrets.token_urlsafe())
        with page.expect_request("**/api/key/llm"):
            key.press("Enter")
        key.press("Enter")
        # Wait for network events issued by both keydown handlers to reach Playwright.
        page.evaluate("() => fetch('/health').then(r => r.text())")
        self.assertEqual([r.request.method for r in pending], ["PUT"])
        expect(save).to_be_disabled()

        # Saving a different key refreshes the settings and rebuilds the LLM button.
        youtube = page.locator("#key-youtube")
        youtube.fill(secrets.token_urlsafe())
        youtube.press("Enter")
        expect(page.locator("#notice")).to_have_text("凭据已保存")
        expect(save).to_be_disabled()
        key.fill(secrets.token_urlsafe())
        key.press("Enter")
        page.evaluate("() => fetch('/health').then(r => r.text())")
        self.assertEqual(len(pending), 1)

        pending.pop().fulfill(status=503, json={"error": "busy"})
        expect(page.locator("#notice")).to_have_text("busy")
        expect(save).to_be_enabled()
        with page.expect_request("**/api/key/llm"):
            key.press("Enter")
        pending.pop().continue_()
        expect(page.locator("#notice")).to_have_text("凭据已保存")
        expect(key).to_have_value("")
        expect(save).to_be_enabled()

    def test_unicode_limit_on_preview(self):
        page = self.page
        text = "a" * 600
        page.get_by_role("textbox", name="播出内容").fill("\u0085" + text)
        expect(page.locator("#charCount")).to_have_text("600 / 600")
        page.route("**/api/preview", lambda route: route.abort())
        with page.expect_request("**/api/preview") as preview:
            page.locator("#audition").click()
        self.assertEqual(preview.value.post_data_json, {"text": text})

    def test_audio_drafts_survive_settings_reload_until_change(self):
        page = self.page
        root, token = self.url.split("#")
        url, headers = root + "api/config", {"Authorization": "Bearer " + token}

        def saved():
            return page.request.get(url, headers=headers).json()["settings"]

        def patch(fields):
            self.assertTrue(page.request.patch(url, headers=headers, data=fields).ok)

        initial = saved()
        changed = ("song_volume", "bgm_volume", "bgm_duck_percent", "song_sync_offset_ms",
                   "live_platform", "max_minutes", "recording")
        self.addCleanup(patch, {key: initial[key] for key in changed})
        patch({"live_platform": "douyin", "song_volume": 36, "bgm_volume": 24})
        page.reload()
        for desk_id, key, value in [("liveSongVol", "song_volume", 37), ("liveBgmVol", "bgm_volume", 25)]:
            slider = page.locator("#" + desk_id)
            expect(slider).to_have_value(str(value - 1))
            with page.expect_response("**/api/audio-live") as committed:
                slider.press("ArrowRight")
            self.assertTrue(committed.value.ok)
            expect(page.locator(f"[name={key}]")).to_have_value(str(value))
            self.assertEqual(saved()[key], value)
        held = []
        page.route("**/api/config", lambda r: held.append(r) if r.request.method == "PATCH" else r.continue_())
        writes = []
        page.on("request", lambda r: writes.append(r.post_data_json) if r.url.endswith("/api/audio-live") else None)

        for key, field_id, raw, desk_id in [
            ("song_volume", None, "47", "liveSongVol"),
            ("bgm_volume", None, "048", "liveBgmVol"),
            ("bgm_duck_percent", None, "039", None),
            ("song_sync_offset_ms", None, "0950", "liveSyncOffset"),
            ("song_sync_offset_ms", "liveSyncOffset", "01050", "liveSyncOffset"),
        ]:
            with self.subTest(field=field_id or key):
                previous = saved()
                page.get_by_role("button", name="设置", exact=True).click()
                minutes = previous["max_minutes"] + 1
                page.locator("[name=max_minutes]").fill(str(minutes))
                with page.expect_request(lambda r: r.url.endswith("/api/config") and r.method == "PATCH"):
                    page.locator("#save").click()
                route = held.pop()
                self.assertEqual(route.request.post_data_json, {"max_minutes": minutes})
                response = route.fetch()
                self.assertTrue(response.ok)
                if field_id:
                    page.get_by_role("button", name="直播台", exact=True).click()
                field = page.locator("#" + field_id if field_id else f"[name={key}]")
                writes.clear()
                field.fill(raw)
                recording = not previous["recording"]
                patch({"recording": recording})
                route.fulfill(response=response)
                expect(page.locator("#save")).not_to_have_attribute("aria-busy", "true")
                expect(field).to_be_focused()
                self.assertEqual(field.input_value(), raw)
                self.assertEqual(page.locator("[name=recording]").is_checked(), recording)
                self.assertEqual(saved()[key], previous[key])
                self.assertEqual(writes, [])
                with page.expect_response("**/api/audio-live") as committed:
                    field.press("Tab")
                self.assertTrue(committed.value.ok)
                self.assertEqual(writes, [{key: int(raw)}])
                self.assertEqual(saved()[key], int(raw))
                self.assertEqual(json.loads(self.settings_file.read_text())[key], int(raw))
                expect(page.locator(f"[name={key}]")).to_have_value(str(int(raw)))
                if desk_id:
                    expect(page.locator("#" + desk_id)).to_have_value(str(int(raw)))

    def test_audience_reply_preview_keeps_viewer_after_correcting_unicode_draft(self):
        page = self.page
        viewer, question = "小雨", "能再唱一首吗"
        page.locator(".sim-box summary").click()
        page.get_by_role("textbox", name="模拟用户名").fill(viewer)
        chat = page.get_by_role("textbox", name="模拟弹幕内容")
        chat.fill(question)
        chat.press("Enter")
        row = page.locator("#audienceFeed .event").filter(has_text=viewer)
        expect(row).to_have_count(1)
        row.get_by_role("button", name="填入").click()
        line = page.get_by_role("textbox", name="播出内容")
        expect(line).to_have_value(question)

        text = "🎵" * 598 + "e\u0301"
        line.fill(text + "字")
        audition = page.get_by_role("button", name="试听回复")
        audition.click()
        expect(page.locator("#notice")).to_have_text("请输入 1 至 600 字")
        expect(line).to_have_value(text + "字")
        line.fill("\u0085" + text + "\u3000")
        expect(page.locator("#charCount")).to_have_text("600 / 600")

        thanks = page.get_by_role("button", name="自动谢礼", exact=True)
        expect(thanks).to_have_attribute("aria-pressed", "true")
        with page.expect_response("**/api/live-controls") as controls:
            thanks.click()
        self.assertTrue(controls.value.ok)
        self.assertEqual(controls.value.request.post_data_json, {"auto_thank_gifts": False})

        page.get_by_role("button", name="设置", exact=True).click()
        expect(page.locator("[name=auto_thank_gifts]")).not_to_be_checked()
        page.locator("#livePlatform").select_option("douyin")
        with page.expect_response(lambda r: r.url.endswith("/api/config") and r.request.method == "PATCH") as save:
            page.get_by_role("button", name="保存设置").click()
        self.assertTrue(save.value.ok)
        self.assertEqual(save.value.request.post_data_json, {"live_platform": "douyin"})
        expect(page.locator("#notice")).to_have_text("设置已保存")
        page.get_by_role("button", name="直播台", exact=True).click()
        expect(thanks).to_have_attribute("aria-pressed", "false")
        expect(line).to_have_value("\u0085" + text + "\u3000")
        page.route("**/api/preview/reply", lambda route: route.abort())
        with page.expect_request("**/api/preview/reply") as preview:
            audition.click()
        self.assertEqual(preview.value.post_data_json, {"text": text, "viewer": viewer})

        gift = "玫瑰 · 星光"
        page.get_by_role("textbox", name="模拟礼物名称").fill(gift)
        page.get_by_role("spinbutton", name="模拟礼物数量").fill("2")
        page.get_by_role("button", name="模拟送礼").click()
        gift_row = page.locator("#audienceFeed .event").filter(has_text=gift)
        gift_row.get_by_role("button", name="填入").click()
        expect(line).to_have_value(f"谢谢你送的{gift}×2！")


if __name__ == "__main__":
    unittest.main()
