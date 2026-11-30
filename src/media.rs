//! Serializes Stage media mutations, snapshots and publication in the same order.
//! Acquire before screen, view or configuration; those three locks stay disjoint.
use crate::{
    output,
    state::{App, lock},
};
use serde_json::{Value, json};
use std::{collections::VecDeque, sync::MutexGuard};

#[derive(Clone, Copy)]
pub enum Part {
    Bgm,
    Dance,
    Song,
    Subtitle,
}

pub struct Media<'a> {
    app: &'a App,
    version: MutexGuard<'a, u64>,
}

impl<'a> Media<'a> {
    pub fn lock(app: &'a App) -> Self {
        Self {
            app,
            version: lock(&app.media_version),
        }
    }

    pub fn version(&self) -> u64 {
        *self.version
    }

    pub fn stamped(&self, mut event: Value) -> Value {
        event["media_version"] = self.version().into();
        let screen = lock(&self.app.screen);
        event["lease_epoch"] = screen.lease_epoch.into();
        event["lease_start_epoch"] = screen.lease_start_epoch.into();
        event["stage_client"] = screen.lease.as_str().into();
        event["boot_id"] = self.app.boot_id.as_str().into();
        event
    }

    pub fn event(&self, part: Part) -> Value {
        let event = match part {
            Part::Subtitle => output::with_subtitle(self.app, json!({"event":"subtitle_state"})),
            Part::Bgm => json!({"event":"bgm_state","bgm":output::bgm_snapshot(self.app)}),
            Part::Dance => {
                json!({"event":"dance_state","dance":lock(&self.app.screen).dance.as_ref().map(|d| d.snapshot(tokio::time::Instant::now()))})
            }
            Part::Song => match &lock(&self.app.screen).song {
                Some(s) => {
                    let mut event = s.snapshot(tokio::time::Instant::now());
                    event["event"] = (if s.state == "play" {
                        "song_play"
                    } else {
                        "song_prepare"
                    })
                    .into();
                    event
                }
                None => json!({"event":"song_stop"}),
            },
        };
        self.stamped(event)
    }

    pub fn clear_song(&mut self) {
        if lock(&self.app.screen).song.take().is_some() {
            self.changed(&[Part::Song]);
        }
    }

    pub fn snapshot(&self) -> VecDeque<Value> {
        [Part::Bgm, Part::Dance, Part::Song, Part::Subtitle]
            .map(|part| self.event(part))
            .into()
    }

    pub fn changed(&mut self, parts: &[Part]) {
        *self.version += 1;
        for &part in parts {
            self.app.notify_stage(self.event(part));
        }
    }

    pub fn lease_changed(&mut self, previous: &str) {
        *self.version += 1;
        if !previous.is_empty() {
            self.app
                .notify_stage(self.stamped(json!({"event":"stage_release","client":previous})));
        }
    }
}
