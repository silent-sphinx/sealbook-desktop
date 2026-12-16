//! The app's side of the picture helpers. Pictures that other people made are
//! decoded in processes of their own, which hold no keys.
//!
//! Helpers are kept for the next picture: the RAW decoder takes seconds to start
//! and a fraction of one after that.

use std::io;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::wire::{self, Limit, Pixels, Refusal, HELPER_FLAG, RAW_HELPER_FLAG};
use crate::isolate::{self, Helper, Pipes};

pub struct Worker {
    pipes: Pipes,
    _helper: Helper,
}

impl Worker {
    /// Starts `program`, which is this app, as the helper that `flag` names.
    pub fn start(program: &Path, flag: &str) -> io::Result<Self> {
        let (helper, pipes) = isolate::spawn(program, flag)?;
        Ok(Self {
            pipes,
            _helper: helper,
        })
    }

    /// An error means the helper is no longer any use.
    pub fn decode(&mut self, bytes: &[u8], limit: Limit) -> io::Result<Result<Pixels, Refusal>> {
        wire::write_request(&mut self.pipes.to, bytes, limit)?;
        wire::read_reply(&mut self.pipes.from, limit)
    }
}

/// Helpers waiting for their next picture.
struct Pool {
    flag: &'static str,
    idle: Mutex<Idle>,
}

struct Idle {
    workers: Vec<Worker>,
    /// Moves on when the helpers are forgotten, so that one busy then is not
    /// kept afterwards.
    age: u64,
}

impl Pool {
    const fn new(flag: &'static str) -> Self {
        Self {
            flag,
            idle: Mutex::new(Idle {
                workers: Vec::new(),
                age: 0,
            }),
        }
    }

    fn idle(&self) -> MutexGuard<'_, Idle> {
        self.idle.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn decode(&self, bytes: &[u8], limit: Limit) -> Result<Pixels, Refusal> {
        let (waiting, age) = {
            let mut idle = self.idle();
            (idle.workers.pop(), idle.age)
        };
        // One that was waiting may have been ended by the system since.
        if let Some(worker) = waiting {
            if let Some(answer) = self.ask(worker, age, bytes, limit) {
                return answer;
            }
        }
        std::env::current_exe()
            .and_then(|program| Worker::start(&program, self.flag))
            .map_err(|error| eprintln!("start the decoder: {error}"))
            .ok()
            .and_then(|worker| self.ask(worker, age, bytes, limit))
            .unwrap_or(Err(Refusal::Unreadable))
    }

    /// `None` when the helper failed, which drops it.
    fn ask(
        &self,
        mut worker: Worker,
        age: u64,
        bytes: &[u8],
        limit: Limit,
    ) -> Option<Result<Pixels, Refusal>> {
        let answer = worker
            .decode(bytes, limit)
            .map_err(|error| eprintln!("decode picture: {error}"))
            .ok()?;
        let mut idle = self.idle();
        if idle.age == age {
            idle.workers.push(worker);
        }
        Some(answer)
    }

    fn forget(&self) {
        let mut idle = self.idle();
        idle.age += 1;
        idle.workers.clear();
    }
}

/// Holds as many as ever decode at once.
static RASTER: Pool = Pool::new(HELPER_FLAG);
static RAW: Pool = Pool::new(RAW_HELPER_FLAG);
/// One RAW file at a time, so that there is only ever one slow start to wait for.
static RAW_TURN: Mutex<()> = Mutex::new(());

pub fn raster(bytes: &[u8], limit: Limit) -> Result<Pixels, Refusal> {
    RASTER.decode(bytes, limit)
}

pub fn raw(bytes: &[u8], limit: Limit) -> Result<Pixels, Refusal> {
    let _turn = RAW_TURN.lock().unwrap_or_else(PoisonError::into_inner);
    RAW.decode(bytes, limit)
}

/// Ends the waiting helpers, which may still hold parts of what they decoded.
pub fn forget_helpers() {
    RASTER.forget();
    RAW.forget();
}
