//! `slate drive --break-at file:line`: the run pauses before those lines and
//! an editor drives it, over a line protocol. Out on stdout go the run's
//! `--format ndjson` events and a `paused` event for each stop; in on stdin
//! come `resume`, `step` and `stop`, one a line, read while paused.

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// What a debugger says to a paused run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Run to the next breakpoint.
    Resume,
    /// Play this line and pause before the next one played, in a function or
    /// a block too.
    Step,
    /// Play nothing more.
    Stop,
}

/// `--break-at file:line`.
#[derive(Clone, Debug, PartialEq)]
pub struct Breakpoint {
    pub file: PathBuf,
    pub line: usize,
}

impl Breakpoint {
    pub fn parse(text: &str) -> Result<Self, String> {
        let wrong = || format!("{text:?} isn't a file and a line, like tests/inbox.slate:12");
        let (file, line) = text.rsplit_once(':').ok_or_else(wrong)?;
        let line = line.parse().ok().filter(|line| *line > 0).ok_or_else(wrong)?;
        if file.is_empty() {
            return Err(wrong());
        }
        Ok(Self { file: file.into(), line })
    }
}

/// The breakpoints of a run and where its commands come from.
pub struct Debugger {
    /// Their files as they are on disk, so any way of naming one finds it.
    breakpoints: Vec<Breakpoint>,
    state: Mutex<State>,
}

struct State {
    input: Box<dyn BufRead + Send>,
    stepping: bool,
    stopped: bool,
}

impl Debugger {
    /// Fails for a breakpoint in a file that isn't there.
    pub fn new(breakpoints: &[Breakpoint], input: Box<dyn BufRead + Send>) -> Result<Self, String> {
        let breakpoints = breakpoints
            .iter()
            .map(|breakpoint| {
                let file = std::fs::canonicalize(&breakpoint.file)
                    .map_err(|error| format!("--break-at {}: {error}", breakpoint.file.display()))?;
                Ok(Breakpoint { file, line: breakpoint.line })
            })
            .collect::<Result<_, String>>()?;
        Ok(Self { breakpoints, state: Mutex::new(State { input, stepping: false, stopped: false }) })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    /// Why the run pauses before `line` of `file`, if it does.
    pub fn stops_at(&self, file: &Path, line: usize) -> Option<&'static str> {
        if self.state().stepping {
            return Some("step");
        }
        let file = std::fs::canonicalize(file).ok()?;
        let set = self.breakpoints.iter().any(|breakpoint| breakpoint.line == line && breakpoint.file == file);
        set.then_some("breakpoint")
    }

    /// Waits for the next command. No more input stops the run: whoever was
    /// driving it has gone.
    pub fn command(&self) -> Result<Command, String> {
        let mut state = self.state();
        let command = loop {
            let mut line = String::new();
            match state.input.read_line(&mut line) {
                Ok(0) | Err(_) => break Command::Stop,
                Ok(_) => {}
            }
            match line.trim() {
                "" => {}
                "resume" => break Command::Resume,
                "step" => break Command::Step,
                "stop" => break Command::Stop,
                other => return Err(format!("{other:?} isn't a command: resume, step or stop")),
            }
        };
        state.stepping = command == Command::Step;
        state.stopped = command == Command::Stop;
        Ok(command)
    }

    /// Whether a `stop` has ended the run.
    pub fn stopped(&self) -> bool {
        self.state().stopped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn debugger(breakpoints: &[Breakpoint], input: &str) -> Debugger {
        Debugger::new(breakpoints, Box::new(std::io::Cursor::new(input.to_owned()))).unwrap()
    }

    #[test]
    fn a_breakpoint_is_a_file_and_a_line() {
        let parsed = Breakpoint::parse("a/b.slate:12").unwrap();
        assert_eq!(parsed, Breakpoint { file: "a/b.slate".into(), line: 12 });
        for wrong in ["b.slate", "b.slate:", "b.slate:0", ":3", "b.slate:x"] {
            assert!(Breakpoint::parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn it_stops_at_its_lines_and_after_a_step_at_any() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.slate");
        std::fs::write(&file, "").unwrap();
        let debugger = debugger(&[Breakpoint { file: file.clone(), line: 3 }], "step\nwat\n\nresume\n");
        let dotted = dir.path().join(".").join("t.slate");
        assert_eq!(debugger.stops_at(&dotted, 3), Some("breakpoint"));
        assert_eq!(debugger.stops_at(&file, 4), None);
        assert_eq!(debugger.command(), Ok(Command::Step));
        assert_eq!(debugger.stops_at(&file, 4), Some("step"));
        assert!(debugger.command().unwrap_err().contains("wat"));
        assert_eq!(debugger.command(), Ok(Command::Resume));
        assert_eq!(debugger.stops_at(&file, 4), None);
        assert!(!debugger.stopped());
        // The input ran out.
        assert_eq!(debugger.command(), Ok(Command::Stop));
        assert!(debugger.stopped());
    }

    #[test]
    fn a_breakpoint_in_a_missing_file_is_a_problem() {
        let breakpoint = Breakpoint { file: "/nonexistent.slate".into(), line: 1 };
        let problem = Debugger::new(&[breakpoint], Box::new(std::io::empty())).err().unwrap();
        assert!(problem.contains("/nonexistent.slate"), "{problem}");
    }
}
