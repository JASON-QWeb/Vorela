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
        # These tests exercise adding and removing credentials in the temporary .env.
        external_keys = {"VORELA_YOUTUBE_KEY", "AVATAR3D_YOUTUBE_KEY", "YOUTUBE_API_KEY",
                         "VORELA_VIDU_KEY", "AVATAR3D_VIDU_KEY", "VIDU_API_KEY", "VIDU_KEY"}
        env = {k: v for k, v in os.environ.items() if k not in external_keys}
        server = stack.enter_context(subprocess.Popen(
            [target / "debug/vorela", "--no-open"], cwd=ROOT, stdout=subprocess.PIPE, text=True,
            env={**env, "VORELA_PORT": "0", "VORELA_DATA_DIR": str(data),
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

    def other_desk(self):
        page = self.browser.new_page()
        self.addCleanup(page.close)
        page.goto(self.url)
        expect(page.locator("#start")).to_be_enabled()
        return page

    def local_api(self, path, method="GET", data=None):
        root, token = self.url.split("#")
        response = self.page.request.fetch(root + "api/" + path, method=method, data=data,
                                           headers={"Authorization": "Bearer " + token})
        self.assertTrue(response.ok, f"{method} {path} returned {response.status}")
        return response.json()

    def configure(self, **changes):
        original = self.local_api("config")["settings"]
        self.addCleanup(self.local_api, "config", "PATCH", {k: original[k] for k in changes})
        self.local_api("config", "PATCH", changes)

    def hold_reads(self, page, path):
        routes = []

        def hold(route):
            if route.request.method != "GET":
                route.continue_()
                return
            routes.append(route)
            page.evaluate("([p,n]) => { (window.heldReads ??= {})[p] = n }", [path, len(routes)])

        page.route("**/api/" + path, hold)

        def request(number):
            page.wait_for_function("([p,n]) => window.heldReads?.[p] >= n", arg=[path, number])
            return routes[number - 1]

        return request

    def replay_policy_reads(self, stale_status):
        switches = ("auto_thank_gifts", "auto_sing", "song_requests", "auto_welcome", "welcome_joins", "subtitles")
        self.configure(live_platform="other", max_minutes=7, song_volume=37, recording=False,
                       audience_mode="reply", **dict.fromkeys(switches, True))
        page, other = self.page, self.other_desk()
        page.reload()
        page.get_by_role("button", name="设置", exact=True).click()
        minutes, volume = page.locator("[name=max_minutes]"), page.locator("[name=song_volume]")
        expect(minutes).to_have_value("7")
        self.local_api("config", "PATCH", {"recording": True})

        def change_rules(mode):
            for key in switches:
                with other.expect_response("**/api/live-controls") as write:
                    other.locator(f"[data-live-control={key}]").click()
                self.assertTrue(write.value.ok)
            with other.expect_response("**/api/live-controls") as write:
                other.locator("#liveAudienceMode").select_option(mode)
            self.assertTrue(write.value.ok)

        def check_rules(value, mode):
            for key in switches:
                expected = str(value).lower()
                self.assertEqual(page.locator(f"[data-live-control={key}]").get_attribute("aria-pressed"), expected, key)
                self.assertEqual(page.locator(f"[name={key}]").is_checked(), value, key)
            self.assertEqual(page.locator("#liveAudienceMode").input_value(), mode)
            self.assertEqual(page.locator("[name=audience_mode]").input_value(), mode)

        polls = self.hold_reads(page, "status")
        poll = polls(1)
        if stale_status:
            status = poll.fetch()
            change_rules("review")
        reads = self.hold_reads(page, "config")
        minutes.fill("8")
        page.locator("#save").click()
        read = reads(1)
        config = read.fetch()
        volume.fill("047")
        if not stale_status:
            change_rules("review")
            status = poll.fetch()
        self.assertEqual(status.json()["live_controls"]["auto_thank_gifts"], stale_status)
        self.assertEqual(config.json()["settings"]["auto_thank_gifts"], not stale_status)

        def deliver_config():
            read.fulfill(response=config)
            expect(page.locator("#save")).not_to_have_attribute("aria-busy", "true")

        def deliver_poll():
            # The next poll starts only after the previous one has painted. Hold it too.
            poll.fulfill(response=status)
            polls(2)

        first, last = (deliver_config, deliver_poll) if stale_status else (deliver_poll, deliver_config)
        first()
        check_rules(False, "review")
        last()
        check_rules(False, "review")
        expect(page.locator("[name=recording]")).to_be_checked()
        expect(volume).to_be_focused()
        expect(volume).to_have_value("047")
        self.assertEqual(self.local_api("config")["settings"]["song_volume"], 37)

        change_rules("read")
        polls(2).continue_()
        next_poll = polls(3)
        page.unroute("**/api/status")
        next_poll.continue_()
        check_rules(True, "read")
        with page.expect_response("**/api/audio-live") as committed:
            volume.press("Tab")
        self.assertTrue(committed.value.ok)
        self.assertEqual(self.local_api("config")["settings"]["song_volume"], 47)

    def test_old_status_cannot_undo_a_newer_form_refresh(self):
        self.replay_policy_reads(stale_status=True)

    def test_old_form_refresh_keeps_newer_polled_rules_and_fills_other_fields(self):
        self.replay_policy_reads(stale_status=False)

    def test_youtube_source_and_keys_reach_another_desk_through_polling(self):
        self.configure(live_platform="other", youtube_video="")
        self.local_api("key/youtube", "PUT", {"value": ""})
        self.addCleanup(self.local_api, "key/youtube", "PUT", {"value": ""})
        editor = self.other_desk()
        editor.get_by_role("button", name="设置", exact=True).click()
        chip = self.page.locator("#deskAudienceState")
        video = editor.locator("[name=youtube_video]")
        key = editor.locator("#key-youtube")

        def save_source(expected):
            with editor.expect_response(lambda r: r.url.endswith("/api/config") and r.request.method == "PATCH"):
                editor.locator("#save").click()
            expect(editor.locator("#save")).not_to_have_attribute("aria-busy", "true")
            expect(chip).to_have_text("YouTube 弹幕 · " + expected)
            expect(chip).not_to_have_class(re.compile(r"\bis-live\b"))

        editor.locator("#livePlatform").select_option("youtube")
        save_source("未设视频")
        video.fill("dQw4w9WgXcQ")
        save_source("未设密钥")
        for _ in range(2):
            key.fill(secrets.token_urlsafe())
            key.press("Enter")
            expect(chip).to_have_text("YouTube 弹幕 · 等待接入")
            key.locator("..").get_by_role("button", name="移除").click()
            editor.locator("#yes").click()
            expect(chip).to_have_text("YouTube 弹幕 · 未设密钥")
        video.fill("")
        save_source("未设视频")
        video.fill("dQw4w9WgXcQ")
        save_source("未设密钥")

    def test_confirmation_uses_saved_terms_while_another_desk_edits_audio(self):
        self.configure(max_minutes=7, estimate_cny_per_minute=2.5, song_volume=37,
                       avatar_id="local-browser-test", live_platform="other")
        self.local_api("key/vidu", "PUT", {"value": secrets.token_urlsafe()})
        self.addCleanup(self.local_api, "key/vidu", "PUT", {"value": ""})
        editor = self.other_desk()
        editor.get_by_role("button", name="设置", exact=True).click()
        page = self.page
        page.locator("#start").click()
        expect(page.locator("#confirmDesc")).to_contain_text("7 分钟，估算单价 ¥2.5/分钟，估算费用约 ¥17.50")

        editor.locator("[name=max_minutes]").fill("9")
        editor.locator("[name=estimate_cny_per_minute]").fill("3")
        # Clearing the avatar also keeps this fixture entirely local if the guard regresses.
        editor.locator("[name=avatar_id]").fill("")
        held = []
        editor.route("**/api/config", lambda r: held.append(r) if r.request.method == "GET" else r.continue_())
        with editor.expect_request(lambda r: r.url.endswith("/api/config") and r.method == "GET"):
            editor.locator("#save").click()
        field = editor.locator("[name=song_volume]")
        field.fill("047")
        held.pop().continue_()
        expect(editor.locator("#save")).not_to_have_attribute("aria-busy", "true")
        expect(field).to_be_focused()
        expect(field).to_have_value("047")
        self.assertEqual(self.local_api("config")["settings"]["song_volume"], 37)
        with page.expect_response("**/api/start") as rejected:
            page.locator("#yes").click()
        self.assertEqual(rejected.value.status, 400)
        self.assertEqual(rejected.value.request.post_data_json["confirmed_terms"],
                         {"max_minutes": 7, "estimate_cny_per_minute": 2.5})
        expect(page.locator("#notice")).to_contain_text("连线时限或估算单价已更改")
        self.assertFalse((self.settings_file.parent / "open-session.json").exists())
        self.local_api("config", "PATCH", {"avatar_id": "local-browser-test"})
        page.locator("#start").click()
        expect(page.locator("#confirmDesc")).to_contain_text("9 分钟，估算单价 ¥3/分钟，估算费用约 ¥27.00")
        page.locator("#no").click()
        with editor.expect_response("**/api/audio-live") as committed:
            field.press("Tab")
        self.assertTrue(committed.value.ok)
        self.assertEqual(self.local_api("config")["settings"]["song_volume"], 47)
        self.assertEqual(json.loads(self.settings_file.read_text())["song_volume"], 47)

    def test_concurrent_caption_and_settings_changes_preserve_a_focused_audio_draft(self):
        self.configure(live_platform="other", subtitles=False, max_minutes=7, song_volume=37)
        page, desk = self.page, self.other_desk()
        page.reload()
        page.get_by_role("button", name="设置", exact=True).click()
        minutes, volume = page.locator("[name=max_minutes]"), page.locator("[name=song_volume]")
        expect(minutes).to_have_value("7")
        minutes.fill("11")
        held = []
        page.route("**/api/config", lambda r: held.append(r) if r.request.method == "PATCH" else r.continue_())
        with page.expect_request(lambda r: r.url.endswith("/api/config") and r.method == "PATCH"):
            page.locator("#save").click()
        self.assertEqual(held[0].request.post_data_json, {"max_minutes": 11})
        volume.fill("047")

        with desk.expect_response("**/api/audio-live") as other_audio:
            desk.locator("#liveSongVol").press("ArrowRight")
        self.assertEqual(other_audio.value.request.post_data_json, {"song_volume": 38})
        caption = desk.get_by_role("button", name="舞台字幕", exact=True)
        with desk.expect_response("**/api/live-controls") as enabled:
            caption.click()
        self.assertTrue(enabled.value.ok)
        self.assertTrue(enabled.value.json()["subtitles"])
        expect(page.locator("[name=subtitles]")).to_be_checked()
        held.pop().continue_()
        expect(page.locator("#save")).not_to_have_attribute("aria-busy", "true")
        expect(volume).to_be_focused()
        expect(volume).to_have_value("047")
        before = self.local_api("config")["settings"]
        self.assertEqual((before["song_volume"], before["subtitles"], before["max_minutes"]), (38, True, 11))
        with page.expect_response("**/api/audio-live") as committed:
            volume.press("Tab")
        self.assertEqual(committed.value.request.post_data_json, {"song_volume": 47})
        self.assertTrue(committed.value.ok)
        saved = json.loads(self.settings_file.read_text())
        self.assertEqual((saved["song_volume"], saved["subtitles"], saved["max_minutes"]), (47, True, 11))
        desk.reload()
        expect(desk.locator("#liveSongVol")).to_have_value("47")
        expect(caption).to_have_attribute("aria-pressed", "true")
        caption.click()
        expect(page.locator("[name=subtitles]")).not_to_be_checked()

    def test_late_full_refresh_uses_the_latest_saved_settings_after_a_key_refresh(self):
        self.configure(live_platform="other", max_minutes=7)
        self.addCleanup(self.local_api, "key/vidu", "PUT", {"value": ""})
        page, other = self.page, self.other_desk()
        page.reload()
        for window in [page, other]:
            window.get_by_role("button", name="设置", exact=True).click()
            expect(window.locator("[name=max_minutes]")).to_have_value("7")
        held = []

        def delay_first_read(route):
            if route.request.method == "GET" and not held:
                held.append(route)
            else:
                route.continue_()

        page.route("**/api/config", delay_first_read)
        minutes = page.locator("[name=max_minutes]")
        minutes.fill("8")
        with page.expect_request(lambda r: r.url.endswith("/api/config") and r.method == "GET"):
            page.locator("#save").click()
        key = page.locator("#key-vidu")
        key.fill(secrets.token_urlsafe())
        key.press("Enter")
        expect(page.locator("#notice")).to_have_text("凭据已保存")
        other.locator("[name=max_minutes]").fill("9")
        other.locator("#save").click()
        expect(other.locator("#notice")).to_have_text("设置已保存")
        # The earlier request reaches the server last and sees the other desk's commit.
        held[0].continue_()
        expect(page.locator("#save")).not_to_have_attribute("aria-busy", "true")
        expect(minutes).to_have_value("9")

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

    def test_star_invitation_waits_for_six_previews_and_idle_then_remembers_dismissal(self):
        page = self.page
        marker = self.settings_file.parent / "github-star-prompt-dismissed"
        self.addCleanup(marker.unlink, missing_ok=True)
        methods = []

        def github(route):
            methods.append(route.request.method)
            # Exercise a failed star without changing the developer's GitHub account.
            route.fulfill(json="star" if route.request.method == "GET" else False)

        page.route("**/api/github-star", github)
        page.clock.install()
        page.reload()
        panel = page.locator("#starPrompt")
        expect(page.locator("#start")).to_be_enabled()
        page.locator("#addBgm").set_input_files(audio_file("Star invitation test"))
        track = page.locator("#bgmTracks option").filter(has_text="Star invitation test")
        expect(track).to_have_count(1)
        page.locator("#bgmTracks").select_option(value=track.get_attribute("value"))

        def preview(n):
            page.locator("#previewBgm").click()
            page.wait_for_function("n => Number(localStorage.getItem('vorela.github-star.uses')) === n", arg=n)
            page.wait_for_function("document.getElementById('audio').paused")

        for n in range(1, 6):
            preview(n)
        page.clock.fast_forward(31_000)
        expect(panel).to_be_hidden()
        self.assertEqual(methods, [])
        preview(6)
        page.clock.fast_forward(20_000)
        page.keyboard.press("Shift")
        page.clock.fast_forward(15_000)
        expect(panel).to_be_hidden()
        self.assertEqual(methods, [])
        page.clock.fast_forward(16_000)
        expect(panel).to_be_visible()
        self.assertEqual(methods, ["GET"])
        page.locator("#starWithGh").click()
        expect(page.locator("#starOnGithub")).to_be_visible()
        self.assertEqual(methods, ["GET", "PUT"])
        with page.expect_response("**/api/github-star/dismiss") as dismissed:
            page.locator("#dismissStar").click()
        self.assertTrue(dismissed.value.ok)
        expect(panel).to_be_hidden()
        self.assertTrue(marker.is_file())
        self.assertEqual(self.local_api("github-star"), "hidden")

        page.reload()
        expect(page.locator("#start")).to_be_enabled()
        page.clock.fast_forward(31_000)
        expect(panel).to_be_hidden()
        self.assertEqual(methods, ["GET", "PUT"])

    def test_already_starred_skips_the_invitation_and_a_successful_click_confirms_it(self):
        page, methods = self.page, []
        marker = self.settings_file.parent / "github-star-prompt-dismissed"
        self.addCleanup(marker.unlink, missing_ok=True)
        mode = "hidden"

        def github(route):
            methods.append(route.request.method)
            route.fulfill(json=mode if route.request.method == "GET" else True)

        def reopen():
            page.reload()
            expect(page.locator("#start")).to_be_enabled()
            with page.expect_response("**/api/github-star"):
                page.clock.fast_forward(31_000)

        page.route("**/api/github-star", github)
        page.evaluate("localStorage.setItem('vorela.github-star.uses', '6')")
        page.clock.install()
        reopen()
        expect(page.locator("#starPrompt")).to_be_hidden()
        mode = "star"
        reopen()
        expect(page.locator("#starWithGh")).to_be_visible()
        self.assertEqual(methods, ["GET", "GET"])
        with page.expect_response("**/api/github-star/dismiss") as dismissed:
            page.locator("#starWithGh").click()
        self.assertTrue(dismissed.value.ok)
        expect(page.locator("#notice")).to_have_text("感谢你给 Vorela 点了 Star！")
        expect(page.locator("#starPrompt")).to_be_hidden()
        self.assertEqual(methods, ["GET", "GET", "PUT"])
        self.assertTrue(marker.is_file())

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
