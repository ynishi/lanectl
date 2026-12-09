//! `clean` and `worktrees` when the daemon's hold on the places they remove is
//! lost: the removal is cancelled as on a signal, and the command fails naming
//! the places that were left.

use lanectl::app::CleanCancel;
use lanectl::domain::cleanup::CancelState;
use lanectl::domain::ids::WorkspaceKey;
use lanectl::domain::job::Signal;
use tokio::sync::watch;

use super::commands::{Stopped, close_when_stopped};
use super::desk::CallStop;
use super::error::CliError;
use super::exit::exit_code;

fn places() -> Vec<WorkspaceKey> {
    vec![
        WorkspaceKey::new("/work/a").unwrap(),
        WorkspaceKey::new("/work/b").unwrap(),
    ]
}

#[tokio::test]
async fn a_lost_hold_cancels_the_removal_and_the_command_fails_naming_the_places_left() {
    let (switch, cancel) = CleanCancel::new();
    let (_no_signal, signals) = CallStop::new();
    let (lost, told) = watch::channel(Vec::new());
    // A removal that goes on until it is cancelled, and then closes.
    let work = {
        let cancel = cancel.clone();
        async move {
            cancel.raised().await;
            "closed"
        }
    };
    let daemon = async {
        tokio::task::yield_now().await;
        // The daemon stops: the hold task tells the places of its hold.
        lost.send_replace(places());
    };

    let ((done, stopped), ()) = tokio::join!(
        close_when_stopped(work, &switch, &signals, Some(told)),
        daemon
    );

    assert_eq!(done, "closed");
    assert_eq!(cancel.state(), CancelState::Raised);
    assert_eq!(
        stopped,
        Stopped {
            signal: None,
            lost: places()
        }
    );
    let error = stopped.held(done).unwrap_err();
    assert!(
        matches!(&error, CliError::HoldLost { left } if left == &["/work/a", "/work/b"]),
        "{error:?}"
    );
    assert_eq!(
        error.to_string(),
        "the daemon's hold was lost before the removal was done (the daemon stopped); \
         the removal stopped, and these places were left: /work/a, /work/b"
    );
    assert_eq!(exit_code(&Err(error)), 125);
}

#[tokio::test]
async fn a_removal_that_keeps_its_holds_ends_as_its_own_and_a_signal_still_cancels_it() {
    let (switch, cancel) = CleanCancel::new();
    let (signal, signals) = CallStop::new();
    let (_lost, told) = watch::channel(Vec::new());
    let work = {
        let cancel = cancel.clone();
        async move {
            cancel.raised().await;
            "closed"
        }
    };
    let user = async {
        tokio::task::yield_now().await;
        signal.send_replace(Some(Signal::Interrupt));
    };

    let ((done, stopped), ()) = tokio::join!(
        close_when_stopped(work, &switch, &signals, Some(told)),
        user
    );

    assert_eq!(
        stopped,
        Stopped {
            signal: Some(Signal::Interrupt),
            lost: Vec::new()
        }
    );
    assert_eq!(stopped.held(done).unwrap(), "closed");
}
