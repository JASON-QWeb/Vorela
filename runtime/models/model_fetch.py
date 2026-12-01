"""Model downloads that report progress to the Vorela console."""

import errno
import json
import math
import os
import sys
import threading
import time
from email.utils import parsedate_to_datetime
from pathlib import Path

import httpx

from huggingface_hub import snapshot_download
from tqdm import tqdm


def report(stage, **fields):
    """Replace the progress file the console polls. Progress is best effort."""
    path = os.environ.get("VORELA_PROGRESS")
    if not path:
        return
    try:
        partial = f"{path}.tmp"
        with open(partial, "w", encoding="utf-8") as f:
            json.dump({"stage": stage, **fields}, f)
        os.replace(partial, path)
    except OSError:
        pass


def fetch(repo, *, source=None, **options):
    """snapshot_download that reports received bytes while it runs."""
    bars, counters = [], []

    class Meter(tqdm):
        def __init__(self, *args, **kwargs):
            kwargs.setdefault("mininterval", 5)
            super().__init__(*args, **kwargs)
            (bars if getattr(self, "unit", None) == "B" else counters).append(self)

    # snapshot_download opens one byte bar for network transfer and one for
    # bytes written. Xet writes a file only after receiving all of it, so the
    # larger count is the one that moves. The smaller total is the file sizes;
    # the transfer total can be padded once it overshoots. Totals grow as each
    # file starts, so hold below 100% until every file is done.
    def measure():
        totals = [int(bar.total) for bar in bars if bar.total]
        total = min(totals, default=0)
        done = max((int(bar.n) for bar in bars), default=0)
        files = next(((int(c.n), int(c.total or 0)) for c in counters), (0, 0))
        if total:
            done = min(done, total if files[0] >= files[1] else total * 99 // 100)
        return done, total, files

    finished = threading.Event()

    def watch():
        # Small config files register first. Leave the total unknown until it
        # has held for 3 seconds so the bar does not flash full at the start.
        seen, steady = 0, 0
        while True:
            done, total, (files, files_total) = measure()
            steady = steady + 1 if total == seen else 0
            seen = total
            report(
                "download", model=repo, source=source, done=done, total=total if steady >= 6 else 0,
                files=files, files_total=files_total,
            )
            if finished.wait(0.5):
                return

    watcher = threading.Thread(target=watch, daemon=True)
    watcher.start()
    try:
        return snapshot_download(repo_id=repo, tqdm_class=Meter, **options)
    finally:
        finished.set()
        watcher.join()


OFFICIAL = "https://huggingface.co"
MIRROR = "https://hf-mirror.com"


def retry_after(value):
    if value:
        try:
            if value.isascii() and value.isdigit():
                return int(value)
            return max(0, math.ceil(parsedate_to_datetime(value).timestamp() - time.time()))
        except (ValueError, TypeError, OverflowError):
            pass
    return None


def download_error(error):
    """Hub may wrap a transport error in LocalEntryNotFoundError."""
    seen = set()
    while error is not None and id(error) not in seen:
        seen.add(id(error))
        response = getattr(error, "response", None)
        if response is not None:
            code = response.status_code
            if code in (408, 429) or 500 <= code < 600:
                return ("limited" if code == 429 else "network", retry_after(response.headers.get("Retry-After")))
            return "remote", None
        if isinstance(error, (httpx.TransportError, ConnectionError, TimeoutError)):
            return "network", None
        if isinstance(error, OSError):
            if error.errno == errno.ENOSPC:
                return "space", None
            if error.errno in (errno.EACCES, errno.EPERM, errno.EROFS):
                return "permission", None
            if str(error).startswith("Consistency check failed:"):
                return "network", None
        error = error.__cause__ or error.__context__
    return "other", None


def fetch_voice(repo, revision, files, path):
    mode = os.environ.get("VORELA_VOICE_SOURCE", "auto")
    retries = int(os.environ.get("VORELA_VOICE_RETRIES", "2"))
    primary = os.environ.get("HF_ENDPOINT", OFFICIAL).rstrip("/") if mode == "auto" else OFFICIAL
    endpoint = MIRROR if mode == "mirror" else primary
    for attempt in range(retries + 1):
        source = "mirror" if endpoint == MIRROR else "official" if endpoint == OFFICIAL else "custom"
        try:
            fetch(repo, source=source, endpoint=endpoint, token=False if source == "mirror" else None, revision=revision,
                  allow_patterns=list(files), local_dir=path)
            # Older Hub clients can return a partial directory after a network failure.
            if not all((Path(path) / name).is_file() for name in files):
                raise ConnectionError("Incomplete voice model snapshot")
            return
        except Exception as error:
            reason, delay = download_error(error)
            if reason not in ("network", "limited") or attempt == retries:
                report("download_error", reason=reason)
                raise
        if mode == "auto" and attempt >= 1 and reason == "network":
            endpoint = MIRROR
        delay = delay if delay is not None else min(5 * 2**attempt, 60)
        report("retry", reason=reason, attempt=attempt + 1, delay=delay,
               source="mirror" if endpoint == MIRROR else source)
        time.sleep(delay)


if __name__ == "__main__":
    # Fetch a chat model with the files mlx_lm.server loads, before the server starts.
    from mlx_lm.utils import DEFAULT_ALLOW_PATTERNS

    model = sys.argv[1]
    try:
        snapshot_download(repo_id=model, allow_patterns=DEFAULT_ALLOW_PATTERNS, local_files_only=True)
    except Exception:
        fetch(model, allow_patterns=DEFAULT_ALLOW_PATTERNS)
