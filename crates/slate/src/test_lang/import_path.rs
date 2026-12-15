//! An import's path with run variables in it, read before they're filled
//! in (by `slate check` and the language server): `import
//! "apps/${app}.slate"` stands for each file that fits, `${app}` any name.

use std::collections::BTreeMap;

use regex::Regex;

use super::{Loader, RunVars};

/// The values of run variables, by name.
pub(super) type Values = BTreeMap<String, String>;

/// A piece of one folder or file name in an import's path.
#[derive(Clone, Debug, PartialEq)]
enum Piece {
    Text(String),
    /// `${name}`.
    Var(String),
}

/// The files `path` (written in the file called `from`) may name, each with
/// the values its run variables take there, the first by path first.
/// `${name}` is `bound`'s value for it when it has one, and otherwise any
/// name in its folder that isn't hidden. A `${…}` that isn't a run variable
/// names no file, and says nothing: reading the file's `${…}` has told of it.
pub(super) fn files(
    loader: &mut dyn Loader,
    from: &str,
    path: &str,
    run: &RunVars,
    bound: &Values,
) -> Result<Vec<(String, Values)>, Vec<String>> {
    let segments = path.split('/').map(pieces).collect::<Result<Vec<_>, _>>().map_err(|problem| vec![problem])?;
    let vars = segments.iter().flatten().filter_map(|piece| match piece {
        Piece::Var(name) => Some(name),
        Piece::Text(_) => None,
    });
    if vars.into_iter().any(|name| !run.may_be(name)) {
        return Err(Vec::new());
    }
    let mut found = Vec::new();
    walk(loader, from, None, &segments, bound.clone(), &mut found);
    found.sort();
    Ok(found)
}

/// Each `${name}` in `segment`, a folder or file name.
fn pieces(segment: &str) -> Result<Vec<Piece>, String> {
    let mut pieces = Vec::new();
    let mut rest = segment;
    while let Some(start) = rest.find("${") {
        if start > 0 {
            pieces.push(Piece::Text(rest[..start].to_owned()));
        }
        let inner = &rest[start + 2..];
        let end = inner.find('}').ok_or("this ${ has no closing }")?;
        let name = inner[..end].trim();
        let plain = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !plain {
            return Err(format!("${{{name}}}: an import's path takes a run variable by its name alone, like ${{app}}"));
        }
        pieces.push(Piece::Var(name.to_owned()));
        rest = &inner[end + 1..];
    }
    if !rest.is_empty() {
        pieces.push(Piece::Text(rest.to_owned()));
    }
    Ok(pieces)
}

/// The paths below `prefix` that `segments` fit, into `found`.
fn walk(
    loader: &mut dyn Loader,
    from: &str,
    prefix: Option<&str>,
    segments: &[Vec<Piece>],
    bound: Values,
    found: &mut Vec<(String, Values)>,
) {
    let join = |name: &str| match prefix {
        None => name.to_owned(),
        Some(prefix) => format!("{prefix}/{name}"),
    };
    let Some((segment, rest)) = segments.split_first() else {
        found.push((prefix.unwrap_or_default().to_owned(), bound));
        return;
    };
    let mut names = Vec::new();
    let mut pattern = String::from("^");
    for piece in segment {
        match piece {
            Piece::Text(text) => pattern.push_str(&regex::escape(text)),
            Piece::Var(name) => match bound.get(name) {
                Some(value) => pattern.push_str(&regex::escape(value)),
                None => {
                    names.push(name.clone());
                    pattern.push_str("(.+)");
                }
            },
        }
    }
    if names.is_empty() {
        let name: String = segment
            .iter()
            .map(|piece| match piece {
                Piece::Text(text) => text.as_str(),
                Piece::Var(name) => bound[name].as_str(),
            })
            .collect();
        walk(loader, from, Some(&join(&name)), rest, bound, found);
        return;
    }
    pattern.push('$');
    let Ok(pattern) = Regex::new(&pattern) else { return };
    let folder = match prefix {
        None => ".".to_owned(),
        Some("") => "/".to_owned(),
        Some(prefix) => prefix.to_owned(),
    };
    for entry in loader.entries(from, &folder) {
        if entry.starts_with('.') {
            continue;
        }
        let Some(captures) = pattern.captures(&entry) else { continue };
        let mut values = bound.clone();
        let fits = names.iter().zip(captures.iter().skip(1)).all(|(name, value)| {
            let value = value.map_or("", |value| value.as_str());
            !value.is_empty() && values.entry(name.clone()).or_insert_with(|| value.to_owned()).as_str() == value
        });
        if fits {
            walk(loader, from, Some(&join(&entry)), rest, values, found);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Source;
    use super::*;

    /// Files by path from the folder every file is in.
    struct Folder(Vec<&'static str>);

    impl Loader for Folder {
        fn load(&mut self, _: &str, _: &str) -> Result<Source, String> {
            Err("not read here".into())
        }

        fn entries(&mut self, _: &str, folder: &str) -> Vec<String> {
            let mut names: Vec<String> = self
                .0
                .iter()
                .filter_map(|path| {
                    let rest = if folder == "." { Some(*path) } else { path.strip_prefix(&format!("{folder}/")) };
                    rest.map(|rest| rest.split('/').next().unwrap_or_default().to_owned())
                })
                .collect();
            names.dedup();
            names
        }
    }

    fn paths(path: &str, files: Vec<&'static str>, bound: &[(&str, &str)]) -> Result<Vec<String>, String> {
        let bound = bound.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
        let found = super::files(&mut Folder(files), "t.slate", path, &RunVars::Any, &bound)
            .map_err(|problems| problems.join("\n"))?;
        Ok(found.into_iter().map(|(path, values)| format!("{path} {values:?}")).collect())
    }

    #[test]
    fn a_run_variable_stands_for_each_name_that_fits() {
        let files = vec!["apps/hello.slate", "apps/flutter.slate", "apps/notes.txt", "apps/.hidden.slate", "t.slate"];
        assert_eq!(
            paths("apps/${app}.slate", files.clone(), &[]).unwrap(),
            [r#"apps/flutter.slate {"app": "flutter"}"#, r#"apps/hello.slate {"app": "hello"}"#]
        );
        assert_eq!(
            paths("apps/${app}.slate", files.clone(), &[("app", "hello")]).unwrap(),
            [r#"apps/hello.slate {"app": "hello"}"#]
        );
        // A folder too, and one name twice takes one value.
        let files = vec!["mac/mac.slate", "mac/ios.slate", "ios/ios.slate"];
        assert_eq!(
            paths("${os}/${os}.slate", files, &[]).unwrap(),
            [r#"ios/ios.slate {"os": "ios"}"#, r#"mac/mac.slate {"os": "mac"}"#]
        );
    }

    #[test]
    fn only_a_run_variable_by_its_name_goes_in_a_path() {
        let found = super::files(&mut Folder(vec![]), "t.slate", "${who}.slate", &RunVars::default(), &Values::new());
        assert_eq!(found, Err(Vec::new()));
        assert!(paths("${a.b}.slate", vec![], &[]).unwrap_err().contains("by its name alone"));
        assert_eq!(paths("${app}.slate", vec!["x.json"], &[]).unwrap(), Vec::<String>::new());
    }
}
