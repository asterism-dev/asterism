use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use asterism_proto::types::{HookEvent, SessionStatus};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;
use tokio::time::{sleep_until, Instant};

use crate::session::Pty;

pub const IDLE_AFTER: Duration = Duration::from_secs(2);
pub const BUSY_RECHECK: Duration = Duration::from_secs(10);

pub fn idle_status(screen: &str, waiting_patterns: &[String]) -> SessionStatus {
    if waiting_patterns.iter().any(|p| screen.contains(p.as_str())) {
        SessionStatus::WaitingInput
    } else {
        SessionStatus::Idle
    }
}

pub fn hook_status(event: HookEvent) -> Option<SessionStatus> {
    match event {
        HookEvent::PromptSubmit | HookEvent::Tool => Some(SessionStatus::Working),
        HookEvent::Stop | HookEvent::SubagentStop => None,
        HookEvent::SubagentStart => Some(SessionStatus::Working),
        HookEvent::Notification => Some(SessionStatus::WaitingInput),
        HookEvent::SessionEnd => Some(SessionStatus::Idle),
    }
}

/// Derives status from PTY activity; once hooks report for a session, only silence ending `Working` and exit are applied here.
/// Silence does not end `Working` while `busy` reports background work (subagents, background shells).
pub async fn track(
    pty: Arc<Pty>,
    waiting_patterns: Arc<[String]>,
    status: Arc<watch::Sender<SessionStatus>>,
    hooks_active: Arc<AtomicBool>,
    last_output: Arc<Mutex<Instant>>,
    busy: Arc<dyn Fn() -> bool + Send + Sync>,
) {
    let set = |next: SessionStatus| {
        status.send_if_modified(|current| {
            let changed = *current != next;
            *current = next;
            changed
        });
    };
    let mut output = pty.subscribe();
    let mut exited = pty.exited();
    let mut idle_at = Some(Instant::now() + IDLE_AFTER);
    loop {
        tokio::select! {
            received = output.recv() => {
                if matches!(received, Err(RecvError::Closed)) {
                    break;
                }
                *crate::lock(&last_output) = Instant::now();
                if !hooks_active.load(Ordering::Relaxed) {
                    set(SessionStatus::Working);
                }
                idle_at = Some(Instant::now() + IDLE_AFTER);
            }
            _ = sleep_until(idle_at.unwrap_or_else(Instant::now)), if idle_at.is_some() => {
                idle_at = None;
                if !hooks_active.load(Ordering::Relaxed) {
                    set(idle_status(&pty.text(), &waiting_patterns));
                } else if *status.borrow() == SessionStatus::Working {
                    if busy() {
                        idle_at = Some(Instant::now() + BUSY_RECHECK);
                    } else {
                        set(SessionStatus::Idle);
                    }
                }
            }
            _ = exited.wait_for(|done| *done) => {
                set(SessionStatus::Exited);
                break;
            }
        }
    }
}
