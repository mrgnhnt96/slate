//! `slate steps` and `slate help`: what slate's tests and commands can be,
//! for a person or, with `--json`, an agent. The steps come from
//! [`slate::registry`], the commands from clap's own definitions, so
//! neither can drift from what slate reads.

use clap::{Arg, ArgAction, Command};
use serde_json::{Value, json};
use slate::registry::{self, Entry};

use crate::report::{Code, Exit};

#[derive(Debug, clap::Args)]
pub struct StepsArgs {
    /// Only the steps and lines with every one of these words in them, any case: in the name, the syntax, what it
    /// does or where it runs (gpui, flutter-android, flutter-ios, os).
    #[arg(value_name = "WORD")]
    pub words: Vec<String>,
    /// Print them as a JSON list.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, clap::Args)]
pub struct HelpArgs {
    /// The command, and its subcommand: help doctor ids. Every command when left out.
    #[arg(value_name = "COMMAND")]
    pub command: Vec<String>,
    /// Print the command, its arguments and its subcommands as one JSON object.
    #[arg(long)]
    pub json: bool,
}

/// `slate steps`: every step and line the words are in. None is a problem
/// (exit 2); with `--json` it still prints the empty list.
pub fn steps(args: &StepsArgs) -> Result<Code, Exit> {
    let found = registry::search(&args.words);
    if args.json {
        println!("{}", serde_json::to_string_pretty(&found).expect("the registry is JSON"));
    } else {
        let text: Vec<String> = found.iter().map(|entry| entry_text(entry)).collect();
        if !text.is_empty() {
            println!("{}", text.join("\n\n"));
        }
    }
    if found.is_empty() {
        return Err(Exit::parse(format!(
            "no step or line has {}; slate steps with no words lists them all",
            args.words.iter().map(|word| format!("{word:?}")).collect::<Vec<_>>().join(" and ")
        )));
    }
    Ok(Code::Pass)
}

/// An entry as `slate steps` prints it.
fn entry_text(entry: &Entry) -> String {
    let runs: Vec<&str> = entry.runs.iter().map(|runs| runs.label()).collect();
    let mut text = format!("{} ({}; {})\n  {}", entry.name, entry.kind.name(), runs.join(", "), entry.summary);
    let mut field = |label: &str, value: &str| {
        let indent = format!("\n  {:width$}", "", width = label.len() + 2);
        text.push_str(&format!("\n  {label}: {}", value.replace('\n', &indent)));
    };
    for form in entry.slate {
        field(".slate", form);
    }
    for form in entry.json {
        field("steps", form);
    }
    field("example", entry.example);
    if !entry.note.is_empty() {
        field("note", entry.note);
    }
    text
}

/// `slate help`: `root`'s help, or a command's in it, as `--help` prints
/// it or, with `--json`, as one object.
pub fn help(root: Command, args: &HelpArgs) -> Result<Code, Exit> {
    let name = root.get_name().to_string();
    let mut path = vec![name.clone()];
    let mut command = &root;
    for word in &args.command {
        command = command.find_subcommand(word).filter(|found| !found.is_hide_set()).ok_or_else(|| {
            Exit::parse(format!("there's no command `{} {word}`; slate help lists them", path.join(" ")))
        })?;
        path.push(command.get_name().to_string());
    }
    if args.json {
        let json = command_json(command, &path.join(" "));
        println!("{}", serde_json::to_string_pretty(&json).expect("a command is JSON"));
        return Ok(Code::Pass);
    }
    // Asking clap for --help prints it with the whole path in its usage.
    let asked = path.iter().map(String::as_str).chain(["--help"]);
    match root.try_get_matches_from(asked) {
        Err(shown) if shown.kind() == clap::error::ErrorKind::DisplayHelp => {
            shown.print().map_err(|error| Exit::parse(format!("couldn't print the help: {error}")))?;
            Ok(Code::Pass)
        }
        Err(error) => Err(Exit::parse(error.to_string())),
        Ok(_) => Err(Exit::parse(format!("{} printed no help", path.join(" ")))),
    }
}

/// A command as `slate help --json` gives it: what it does, its arguments
/// and its subcommands, each the same way. Hidden ones are left out.
pub fn command_json(command: &Command, path: &str) -> Value {
    let text = |text: Option<&clap::builder::StyledStr>| text.map(|text| text.to_string());
    let args: Vec<Value> = command.get_arguments().filter(|arg| !arg.is_hide_set()).map(arg_json).collect();
    let commands: Vec<Value> = command
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set())
        .map(|sub| command_json(sub, &format!("{path} {}", sub.get_name())))
        .collect();
    json!({
        "name": command.get_name(),
        "path": path,
        "about": text(command.get_about()),
        "long_about": text(command.get_long_about()),
        "aliases": command.get_visible_aliases().collect::<Vec<_>>(),
        "args": args,
        "commands": commands,
    })
}

fn arg_json(arg: &Arg) -> Value {
    let takes_value = arg.get_action().takes_values();
    let value_names: Vec<String> = match arg.get_value_names() {
        Some(names) => names.iter().map(ToString::to_string).collect(),
        None if takes_value => vec![arg.get_id().as_str().to_uppercase()],
        None => Vec::new(),
    };
    let multiple = matches!(arg.get_action(), ArgAction::Append | ArgAction::Count)
        || arg.get_num_args().is_some_and(|range| range.max_values() > 1);
    let defaults: Vec<String> = arg.get_default_values().iter().map(|value| value.to_string_lossy().into()).collect();
    let possible: Vec<String> = arg
        .get_possible_values()
        .iter()
        .filter(|value| !value.is_hide_set())
        .map(|value| value.get_name().to_string())
        .collect();
    json!({
        "name": arg.get_id().as_str(),
        "long": arg.get_long().map(|long| format!("--{long}")),
        "short": arg.get_short().map(|short| format!("-{short}")),
        "positional": arg.is_positional(),
        "takes_value": takes_value,
        "value_names": value_names,
        "multiple": multiple,
        "required": arg.is_required_set(),
        "default": defaults,
        "possible_values": possible,
        "help": arg.get_help().map(ToString::to_string),
        "long_help": arg.get_long_help().map(ToString::to_string),
    })
}
