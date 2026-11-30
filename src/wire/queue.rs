//! Bounded, single-consumer wire queue. An interrupt can reclaim its slots even
//! while the socket is paused; blocked producers must recheck their packet epoch.
use super::Packet;
use crate::state::lock;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tokio::sync::{
    Notify,
    mpsc::error::{SendError, TryRecvError, TrySendError},
};

pub const CAPACITY: usize = 16;

#[derive(Default)]
struct State {
    epoch: u64,
    packets: VecDeque<Packet>,
    closed: bool,
}
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    readable: Notify,
    writable: Notify,
}
pub struct Sender(Arc<Shared>);
pub struct Receiver(Arc<Shared>);

pub fn channel() -> (Sender, Receiver) {
    let shared = Arc::new(Shared::default());
    (Sender(shared.clone()), Receiver(shared))
}

impl Sender {
    pub fn invalidate(&self, epoch: u64) {
        let mut state = lock(&self.0.state);
        state.epoch = epoch;
        state.packets.retain(|p| p.epoch == epoch);
        self.0.writable.notify_waiters();
    }

    pub fn try_send(&self, packet: Packet) -> Result<(), TrySendError<Packet>> {
        let mut state = lock(&self.0.state);
        if state.closed || packet.epoch != state.epoch {
            return Err(TrySendError::Closed(packet));
        }
        if state.packets.len() == CAPACITY {
            return Err(TrySendError::Full(packet));
        }
        state.packets.push_back(packet);
        self.0.readable.notify_one();
        Ok(())
    }

    pub async fn send(&self, mut packet: Packet) -> Result<(), SendError<Packet>> {
        loop {
            let space = self.0.writable.notified();
            match self.try_send(packet) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Closed(p)) => return Err(SendError(p)),
                Err(TrySendError::Full(p)) => packet = p,
            }
            space.await;
        }
    }
}

impl Receiver {
    pub fn try_recv(&self) -> Result<Packet, TryRecvError> {
        let mut state = lock(&self.0.state);
        if let Some(p) = state.packets.pop_front() {
            self.0.writable.notify_waiters();
            return Ok(p);
        }
        Err(if state.closed {
            TryRecvError::Disconnected
        } else {
            TryRecvError::Empty
        })
    }

    pub async fn recv(&mut self) -> Option<Packet> {
        loop {
            let item = self.0.readable.notified();
            match self.try_recv() {
                Ok(p) => return Some(p),
                Err(TryRecvError::Disconnected) => return None,
                Err(TryRecvError::Empty) => item.await,
            }
        }
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        lock(&self.0.state).closed = true;
        self.0.readable.notify_one();
    }
}
impl Drop for Receiver {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.closed = true;
        state.packets.clear();
        self.0.writable.notify_waiters();
    }
}
