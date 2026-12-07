//! The exit codes of `cfc`. They are part of its interface (docs/cli.md).

use cfc_interface::error::ErrorKind;

/// The command did what it was asked to do.
pub const SUCCESS: u8 = 0;
/// The command failed while it ran: a file could not be read or written.
pub const FAILURE: u8 = 1;
/// The command line is not one of `cfc`, or names what cannot be: a pattern
/// that is no glob, a file that is not one of the project.
pub const USAGE: u8 = 2;
/// The document does not fit the limit it was given: it would be larger than
/// `--max-output` allows, or it does not fit `--token-budget` even without a file.
pub const OUTPUT_TOO_LARGE: u8 = 3;
/// The run was interrupted (Ctrl-C) or asked to end (SIGTERM, SIGHUP): 128 +
/// SIGINT, as a shell reports an interrupted process. One code for all three,
/// as it is one outcome: the run was cancelled from outside and has tidied up.
pub const INTERRUPTED: u8 = 130;
/// Whoever read standard output has closed it before the output was complete
/// (`cfc . | head`): 128 + SIGPIPE, as a shell reports a process that the
/// signal ended. Nothing is said about it: nobody is listening.
pub const CLOSED_PIPE: u8 = 141;

/// The exit code of a command that fails with a failure of `kind`.
pub fn of(kind: ErrorKind) -> u8 {
    match kind {
        ErrorKind::Usage
        | ErrorKind::InvalidPattern
        | ErrorKind::OutsideProject
        | ErrorKind::NotAFile
        | ErrorKind::VcsMetadata
        | ErrorKind::InvalidRevision => USAGE,
        ErrorKind::OutputTooLarge | ErrorKind::TokenBudgetTooSmall => OUTPUT_TOO_LARGE,
        ErrorKind::Cancelled => INTERRUPTED,
        ErrorKind::ClosedPipe => CLOSED_PIPE,
        ErrorKind::Io
        | ErrorKind::Write
        | ErrorKind::InvalidUtf8
        | ErrorKind::Git
        | ErrorKind::Internal => FAILURE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kinds_have_documented_exit_codes() {
        for kind in ErrorKind::ALL {
            assert!([1, 2, 3, 130, 141].contains(&of(kind)), "{kind:?}");
        }
        assert_eq!(of(ErrorKind::Usage), 2);
        assert_eq!(of(ErrorKind::InvalidPattern), 2);
        assert_eq!(of(ErrorKind::OutputTooLarge), 3);
        assert_eq!(of(ErrorKind::TokenBudgetTooSmall), 3);
        assert_eq!(of(ErrorKind::Cancelled), 130);
        assert_eq!(of(ErrorKind::Io), 1);
        assert_eq!(of(ErrorKind::InvalidRevision), 2);
        assert_eq!(of(ErrorKind::Git), 1);
        assert_eq!(of(ErrorKind::ClosedPipe), 141);
    }
}
