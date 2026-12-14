//! The running app's tree, read with `slate tree --to <connection>`, so the
//! server reaches an app however `slate connect` reached it (a Mac app, a
//! simulator, a phone over USB) and never holds a token itself.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use slate::tree::Tree;

/// How long `slate tree` gets before the editor stops waiting for it.
const TIMEOUT: Duration = Duration::from_secs(3);

/// Where trees come from.
pub enum Source {
    /// `slate tree --to <connection>`, with `slate` the command to run.
    Slate { slate: String, connection: String },
    /// A tree to answer with, for tests.
    #[cfg(test)]
    Fixed(Tree),
}

/// The last tree read and when.
pub struct App {
    pub source: Source,
    last: Option<(Instant, Tree)>,
    /// Counts the trees read, so a request about a node of one can tell it's
    /// still the tree it asks about.
    pub generation: u64,
}

impl App {
    pub fn new(source: Source) -> Self {
        Self { source, last: None, generation: 0 }
    }

    /// The connection trees come from, for what the editor shows.
    pub fn connection(&self) -> &str {
        match &self.source {
            Source::Slate { connection, .. } => connection,
            #[cfg(test)]
            Source::Fixed(_) => "test",
        }
    }

    /// Points at another connection or `slate` command, forgetting the tree.
    pub fn set(&mut self, slate: Option<String>, connection: Option<String>) {
        #[allow(irrefutable_let_patterns)]
        if let Source::Slate { slate: current_slate, connection: current } = &mut self.source {
            if let Some(slate) = slate.filter(|slate| !slate.is_empty()) {
                *current_slate = slate;
            }
            if let Some(connection) = connection.filter(|connection| !connection.is_empty()) {
                *current = connection;
            }
        }
        self.last = None;
    }

    /// A tree no older than `age`, read again when it is.
    pub fn tree(&mut self, age: Duration) -> Result<&Tree, String> {
        let fresh = self.last.as_ref().is_some_and(|(read, _)| read.elapsed() <= age);
        if !fresh {
            let tree = self.read()?;
            self.generation += 1;
            self.last = Some((Instant::now(), tree));
        }
        Ok(&self.last.as_ref().expect("read just now").1)
    }

    /// The tree read last, if it's of `generation`.
    pub fn held(&self, generation: u64) -> Option<&Tree> {
        self.last.as_ref().filter(|_| generation == self.generation).map(|(_, tree)| tree)
    }

    /// The tree read last, however old.
    pub fn last(&self) -> Option<&Tree> {
        self.last.as_ref().map(|(_, tree)| tree)
    }

    fn read(&self) -> Result<Tree, String> {
        match &self.source {
            Source::Slate { slate, connection } => read_tree(slate, connection),
            #[cfg(test)]
            Source::Fixed(tree) => Ok(tree.clone()),
        }
    }
}

/// Runs `slate tree --to <connection>` and reads what it prints.
fn read_tree(slate: &str, connection: &str) -> Result<Tree, String> {
    let mut child = Command::new(slate)
        .args(["tree", "--to", connection])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("running {slate}: {error} (set slate.path to the slate command)"))?;
    // Read both pipes as it runs: a big tree fills a pipe before it exits.
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_string(&mut text);
            }
            text
        })
    };
    let stdout = drain(child.stdout.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>));
    let stderr = drain(child.stderr.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            break status;
        }
        if started.elapsed() > TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("slate tree --to {connection} didn't answer in {}s", TIMEOUT.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    if !status.success() {
        let said = stderr.trim().trim_start_matches("slate: ");
        return Err(if said.is_empty() {
            format!("slate tree --to {connection} failed ({status})")
        } else {
            said.into()
        });
    }
    serde_json::from_str(&stdout).map_err(|error| format!("slate tree printed what isn't a tree: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_is_read_again_once_it_is_old() {
        let mut app = App::new(Source::Fixed(Tree::default()));
        app.tree(Duration::from_secs(60)).unwrap();
        app.tree(Duration::from_secs(60)).unwrap();
        assert_eq!(app.generation, 1);
        app.tree(Duration::ZERO).unwrap();
        assert_eq!(app.generation, 2);
        assert!(app.held(2).is_some() && app.held(1).is_none());
    }

    #[test]
    fn a_missing_slate_says_how_to_point_at_one() {
        let problem = read_tree("/nonexistent/slate", "app").unwrap_err();
        assert!(problem.contains("slate.path"), "{problem}");
    }

    #[test]
    fn what_slate_tree_says_on_failing_is_the_problem() {
        let dir = std::env::temp_dir().join(format!("slate-lsp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("slate");
        std::fs::write(&fake, "#!/bin/sh\necho \"slate: no connection called $3\" >&2\nexit 3\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let problem = read_tree(fake.to_str().unwrap(), "phone").unwrap_err();
        assert_eq!(problem, "no connection called phone");
        std::fs::write(&fake, "#!/bin/sh\necho '{\"nodes\": []}'\n").unwrap();
        assert_eq!(read_tree(fake.to_str().unwrap(), "app").unwrap(), Tree::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
