//! The signals that ask a long-running command to stop.

use std::io;

/// A request to stop the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StopSignal {
    /// SIGINT, or Ctrl-C on Windows.
    Interrupt,
    /// SIGTERM.
    #[cfg_attr(not(unix), allow(dead_code))]
    Terminate,
    /// SIGHUP: the terminal closed.
    #[cfg_attr(not(unix), allow(dead_code))]
    Hangup,
}

impl StopSignal {
    /// The exit code a shell reports for a process this signal killed.
    pub(crate) fn exit_code(self) -> i32 {
        match self {
            Self::Interrupt => 130,
            Self::Terminate => 143,
            Self::Hangup => 129,
        }
    }
}

/// Listens for SIGINT, SIGTERM and SIGHUP, which no longer end the process by
/// themselves once this exists.
///
/// A SIGHUP that was ignored when the process started stays ignored: `nohup`
/// works that way, and listening would undo it.
pub(crate) struct StopSignals {
    #[cfg(unix)]
    interrupt: tokio::signal::unix::Signal,
    #[cfg(unix)]
    terminate: tokio::signal::unix::Signal,
    #[cfg(unix)]
    hangup: Option<tokio::signal::unix::Signal>,
}

impl StopSignals {
    /// Starts listening on unix. Elsewhere listening starts with the first
    /// [`recv`](Self::recv). Must be called inside a tokio runtime.
    pub(crate) fn listen() -> io::Result<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            Ok(Self {
                interrupt: signal(SignalKind::interrupt())?,
                terminate: signal(SignalKind::terminate())?,
                hangup: if hangup_is_ignored() {
                    None
                } else {
                    Some(signal(SignalKind::hangup())?)
                },
            })
        }
        #[cfg(not(unix))]
        Ok(Self {})
    }

    /// The next signal.
    pub(crate) async fn recv(&mut self) -> StopSignal {
        #[cfg(unix)]
        {
            let hangup = async {
                match self.hangup.as_mut() {
                    Some(hangup) => hangup.recv().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = self.interrupt.recv() => StopSignal::Interrupt,
                _ = self.terminate.recv() => StopSignal::Terminate,
                _ = hangup => StopSignal::Hangup,
            }
        }
        #[cfg(not(unix))]
        {
            if tokio::signal::ctrl_c().await.is_err() {
                std::future::pending::<()>().await;
            }
            StopSignal::Interrupt
        }
    }

    /// Ends the process at once on the next signal, so an orderly shutdown
    /// that hangs can still be stopped without SIGKILL.
    pub(crate) async fn exit_on_next(mut self) {
        let signal = self.recv().await;
        tracing::warn!(?signal, "signalled again during shutdown; exiting at once");
        std::process::exit(signal.exit_code());
    }
}

/// Whether SIGHUP is set to be ignored, as `nohup` leaves it.
#[cfg(unix)]
#[allow(unsafe_code)]
fn hangup_is_ignored() -> bool {
    // SAFETY: a null `act` makes `sigaction` only report the current action,
    // into `current`, which is a valid place to write one. All-zero bytes are
    // a valid `sigaction`, so it is initialized even if the call fails.
    unsafe {
        let mut current: libc::sigaction = std::mem::zeroed();
        libc::sigaction(libc::SIGHUP, std::ptr::null(), &mut current) == 0
            && current.sa_sigaction == libc::SIG_IGN
    }
}
