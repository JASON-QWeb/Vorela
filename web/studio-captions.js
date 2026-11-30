// Each click keeps the server revision it was based on, including across timeouts.
// Only an acknowledgement of this tab's own preceding click can advance that base.
export class CaptionPreference {
  constructor({ write, syncForm, unsaved, conflict, delay, retryable }) {
    Object.assign(this, { write, syncForm, unsaved, conflict, delay, retryable });
    this.version = 0;
    this.error = null;
    this.retiredBoots = new Set();
  }

  push(value) {
    const previous = this.edit;
    this.edit = {
      value, base: this.known?.revision, id: crypto.randomUUID(),
      predecessor: previous?.sent ? previous.id : previous?.predecessor,
    };
    this.version++;
    this.setError(null);
    this.syncForm({ subtitles: value });
    clearTimeout(this.timer);
    this.timer = setTimeout(() => this.flush(), 180);
  }

  setError(error) {
    if (error !== this.error) {
      this.error = error;
      this.unsaved(error);
    }
  }

  observe(value, revision) {
    if (typeof value !== "boolean" || !revision?.boot || !Number.isSafeInteger(revision.seq)) return;
    const last = this.known?.revision;
    if (this.retiredBoots.has(revision.boot) || (last?.boot === revision.boot && last.seq > revision.seq)) return;
    if (last && last.boot !== revision.boot) this.retiredBoots.add(last.boot);
    this.known = { value, revision };
    const edit = this.edit;
    if (!edit || (edit.base?.boot === revision.boot && edit.base.seq === revision.seq)) return;
    if (edit.predecessor && edit.predecessor === revision.edit) {
      edit.base = revision;
      return;
    }
    this.edit = null;
    this.version++;
    this.setError(null);
    if (value !== edit.value && revision.edit !== edit.id) this.conflict?.();
  }

  overlay() {
    const version = this.version, dirty = !!this.edit;
    return (values, revision) => {
      if (revision) this.observe(values?.subtitles, revision);
      if (this.edit) return { subtitles: this.edit.value };
      if ((revision || dirty || version !== this.version) && this.known) return { subtitles: this.known.value };
      return {};
    };
  }

  async drain() {
    let failures = 0;
    while (this.edit && !this.error) {
      const edit = this.edit;
      const body = { subtitles: edit.value };
      if (edit.base) Object.assign(body, { subtitle_revision: edit.base, edit_id: edit.id });
      edit.sent = true;
      try {
        const ack = await this.write(body, "/api/live-controls");
        if (ack?.subtitle_revision) this.observe(ack.subtitles, ack.subtitle_revision);
        else this.known = { value: edit.value }; // Older servers acknowledge with just {ok:true}.
        if (this.edit === edit) this.edit = null;
        this.setError(null);
        failures = 0;
      } catch (error) {
        failures++;
        if (error.status === 409 && error.data?.subtitle_revision) {
          const { subtitles, subtitle_revision } = error.data;
          this.observe(subtitles, subtitle_revision);
          if (!this.edit) this.syncForm({ subtitles: this.known.value });
          if (this.edit === edit && edit.base !== body.subtitle_revision && failures < 3) continue;
        }
        if (!this.edit) break;
        if (this.retryable(error) && failures < 3) {
          if (this.edit === edit) await this.delay(250 * 2 ** (failures - 1));
          continue;
        }
        if (this.edit === edit) this.setError(error);
        failures = 0;
      }
    }
    return this.error;
  }

  flush(retryFailed = false) {
    clearTimeout(this.timer);
    if (this.work) return this.work;
    if (!this.edit || (this.error && !retryFailed)) return Promise.resolve(this.error);
    if (retryFailed) this.setError(null);
    this.work = this.drain().finally(() => { this.work = null; });
    return this.work;
  }
}
