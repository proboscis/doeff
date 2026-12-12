//! The guard that keeps the retirement lease while a retired process finishes its work.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{LeaseClient, LeaseError, LeaseOp, RETIREMENT_HOLD, RETIREMENT_HOLD_PERMITS};

/// The holder's name: `<job>/<instance>` (the worker drops a process's leases by this prefix when the process ends).
pub(super) fn holder(job: &str, instance: &str) -> String {
    format!("{job}/{instance}")
}

/// The first token of a holder (`<holder>/1`).
pub(super) fn first_token(holder: &str) -> String {
    format!("{holder}/1")
}

/// What the renewing thread and the guard share: the lease's token, its time-to-live, whether it is lost and the stop of the thread.
struct HoldState {
    client: LeaseClient,
    token: String,
    ttl: Duration,
    lost: AtomicBool,
    stopped: Mutex<bool>,
    wake: Condvar,
}

/// A held retirement lease. It is renewed in the background and released when the guard is dropped (or by [`RetirementHold::release`]).
pub struct RetirementHold {
    state: Arc<HoldState>,
    renewing: Option<JoinHandle<()>>,
}

impl RetirementHold {
    /// Takes the lease for the holder `<job>/<instance>`, renewed every third of `ttl` by a thread of its own. A refusal is an error: it is never retried here.
    pub fn acquire(client: LeaseClient, job: &str, instance: &str, ttl: Duration) -> Result<RetirementHold, LeaseError> {
        let token = first_token(&holder(job, instance));
        client.checked(LeaseOp::Claim, &token, ttl)?;
        let state = Arc::new(HoldState { client, token, ttl, lost: AtomicBool::new(false), stopped: Mutex::new(false), wake: Condvar::new() });
        let background = Arc::clone(&state);
        let renewing = std::thread::Builder::new()
            .name("retirement-hold".to_string())
            .spawn(move || renew_until_stopped(&background))
            .map_err(|error| LeaseError::Transport(format!("starting the renewing thread: {error}")))?;
        Ok(RetirementHold { state, renewing: Some(renewing) })
    }

    /// Whether the lease is still held as far as this process knows: false once the coordinator said it was lost, or once the time-to-live ended
    /// without a renewal getting through.
    pub fn is_held(&self) -> bool {
        !self.state.lost.load(Ordering::SeqCst)
    }

    /// Releases the lease now and says whether the coordinator took it back (a hold that is dropped releases too, but cannot say).
    pub fn release(mut self) -> Result<(), LeaseError> {
        self.finish()
    }

    /// Stops the renewing thread and gives the lease back, saying whether the coordinator took it (a second call has nothing left to do).
    fn finish(&mut self) -> Result<(), LeaseError> {
        let Some(renewing) = self.renewing.take() else { return Ok(()) };
        *self.state.stopped.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.state.wake.notify_all();
        let _ = renewing.join();
        let state = &self.state;
        let answer = state.client.request(RETIREMENT_HOLD, LeaseOp::Release, &state.token, RETIREMENT_HOLD_PERMITS, Duration::ZERO)?;
        if answer.ok {
            Ok(())
        } else {
            Err(LeaseError::refusal_of(LeaseOp::Release, answer))
        }
    }
}

impl Drop for RetirementHold {
    /// Gives the lease back when the guard goes away.
    fn drop(&mut self) {
        // A failed release is not lost work: the lease ends at its time-to-live by itself.
        let _ = self.finish();
    }
}

/// The renewing thread, which renews every third of the time-to-live until it is stopped. It marks the hold lost when the coordinator says so or when no
/// renewal got through for a whole time-to-live.
fn renew_until_stopped(state: &HoldState) {
    let every = state.ttl / 3;
    let mut last_ok = Instant::now();
    loop {
        let stopped = state.stopped.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (stopped, _) = state.wake.wait_timeout_while(stopped, every, |stopped| !*stopped).unwrap_or_else(std::sync::PoisonError::into_inner);
        if *stopped {
            return;
        }
        drop(stopped);
        match state.client.request(RETIREMENT_HOLD, LeaseOp::Renew, &state.token, RETIREMENT_HOLD_PERMITS, state.ttl) {
            Ok(answer) if answer.ok => last_ok = Instant::now(),
            Ok(_) => {
                state.lost.store(true, Ordering::SeqCst);
                return;
            }
            Err(_) if last_ok.elapsed() >= state.ttl => {
                state.lost.store(true, Ordering::SeqCst);
                return;
            }
            Err(_) => {}
        }
    }
}
