//! Ctrl-C inside a session stops the line that is running, not the session.

use std::sync::Arc;

use tokio::sync::Notify;
use tracing::warn;

/// A handle on "Ctrl-C was pressed".
#[derive(Clone, Default)]
pub struct Interrupt {
    pressed: Arc<Notify>,
}

impl Interrupt {
    /// Starts listening for Ctrl-C. From here on it no longer ends the process by
    /// itself: a press reaches whoever waits in [`pressed`](Self::pressed) at that
    /// moment, and is dropped when nobody does.
    ///
    /// Where the handler cannot be installed the session still runs, and Ctrl-C ends it.
    pub fn listen() -> Self {
        let interrupt = Self::default();

        // The handler is in place when this returns, not at some later poll.
        match presses() {
            Ok(mut presses) => {
                let listener = interrupt.clone();
                tokio::spawn(async move {
                    while presses.recv().await.is_some() {
                        listener.press();
                    }
                });
            },
            Err(error) => warn!("Ctrl-C will end the session, not the running line: {error}"),
        }
        interrupt
    }

    /// Reports a press to those waiting right now.
    pub fn press(&self) {
        self.pressed.notify_waiters();
    }

    /// Completes at the next press.
    pub async fn pressed(&self) {
        self.pressed.notified().await;
    }
}

#[cfg(unix)]
fn presses() -> std::io::Result<tokio::signal::unix::Signal> {
    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
}

#[cfg(windows)]
fn presses() -> std::io::Result<tokio::signal::windows::CtrlC> {
    tokio::signal::windows::ctrl_c()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::timeout;

    use super::*;

    #[tokio::test]
    async fn test_a_press_reaches_the_one_who_is_waiting() {
        let interrupt = Interrupt::default();
        let waiting = interrupt.pressed();
        tokio::pin!(waiting);
        // Polled once, so it is registered as waiting.
        assert!(timeout(Duration::from_millis(20), &mut waiting)
            .await
            .is_err());

        interrupt.press();

        assert!(timeout(Duration::from_secs(1), waiting).await.is_ok());
    }

    #[tokio::test]
    async fn test_a_press_nobody_waited_for_does_not_stop_the_next_line() {
        let interrupt = Interrupt::default();

        interrupt.press();

        let next_line = timeout(Duration::from_millis(50), interrupt.pressed()).await;
        assert!(next_line.is_err(), "an old press must not count");
    }
}
