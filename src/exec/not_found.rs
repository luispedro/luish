//! What the shell says (or runs via `command-not-found` hooks) when a
//! command is not found.

use crate::shell::{ExecResult, Shell};

impl Shell {
    /// Handles a command `argv` that wasn't found in `PATH`. Runs any
    /// `command-not-found` plugin hooks first; if none handles it, prints the
    /// standard `cmd: not found` message and returns 127.
    pub(super) fn report_not_found(&mut self, argv: &[Vec<u8>]) -> ExecResult {
        if let Some(status) = crate::plugins::command_not_found(self, argv)? {
            return Ok(status);
        }
        self.error(format!("{}: not found", String::from_utf8_lossy(&argv[0])));
        Ok(127)
    }
}
