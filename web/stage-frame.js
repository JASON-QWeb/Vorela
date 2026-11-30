export function frameUploader(upload) {
  let canvas, context, flight;

  async function capture(video, id, claimId) {
    if (flight || !id || !claimId || !video.videoWidth || !video.videoHeight) return;
    const job = flight = new AbortController();
    const stopped = new Promise(resolve => job.signal.addEventListener("abort", () => resolve(null), { once: true }));
    const deadline = setTimeout(() => job.abort(), 4500);
    try {
      canvas ??= document.createElement("canvas");
      const width = Math.min(480, video.videoWidth);
      const height = Math.max(1, Math.round(video.videoHeight * width / video.videoWidth));
      if (canvas.width !== width) canvas.width = width;
      if (canvas.height !== height) canvas.height = height;
      context ??= canvas.getContext("2d");
      context.drawImage(video, 0, 0, width, height);
      const encoded = new Promise(resolve => canvas.toBlob(resolve, "image/jpeg", 0.65));
      const blob = await Promise.race([encoded, stopped]);
      if (blob && !job.signal.aborted) await Promise.race([upload(id, blob, job.signal, claimId), stopped]);
    } finally {
      clearTimeout(deadline);
      if (flight === job) flight = null;
    }
  }

  function reset() {
    flight?.abort();
    flight = null;
  }
  return { capture, reset };
}
