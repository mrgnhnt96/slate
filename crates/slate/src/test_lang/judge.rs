//! A check judges the screen (docs/visible-state.md): an `expect` or `wait
//! for` whose subject is a script value is a problem, and so is an `assume`
//! whose subject reads the screen.
//!
//! Where a value comes from is followed through `let`, loops, `${…}` and
//! calls: it's from the screen when any part of it is, and what a command,
//! a file or a request gives is a script's whatever went into it. A name
//! nothing here says the source of is taken to be from the screen.

use std::collections::HashMap;

use super::values::{Compare, Cond, Eval, Expr, Read, Stage, Statement, Test};
use super::{Action, Ask, File, Flow, Function, Hole, Line, Over, When};

/// A problem with a check, on a line of the file read.
pub(super) struct Finding {
    pub line: usize,
    pub message: String,
    /// The line of the file it's in, to tell each place once.
    at: (Option<String>, usize),
}

/// Where a value comes from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Origin {
    screen: bool,
    /// The selector, as written, when the value is `node(…)` itself.
    node: Option<String>,
    /// The line of a call that passed a script's value in as this one.
    via: Option<usize>,
}

impl Origin {
    fn screen() -> Self {
        Self { screen: true, ..Self::default() }
    }

    fn script() -> Self {
        Self::default()
    }

    /// The origin of a value worked out from this and `other`.
    fn and(self, other: Self) -> Self {
        Self { screen: self.screen || other.screen, node: None, via: self.via.or(other.via) }
    }
}

type Scope = HashMap<String, Origin>;

/// The problems with what `file`'s checks judge.
pub(super) fn judge(file: &File) -> Vec<Finding> {
    let mut judge = Judge { functions: &file.functions, called: HashMap::new(), holes: Vec::new(), found: Vec::new() };
    let mut kept = Scope::new();
    for hook in file.hooks.iter().filter(|hook| hook.when == When::BeforeAll) {
        let mut scope = kept.clone();
        judge.lines(&hook.lines, &mut scope, &Place::of(hook.from.as_ref().map(|from| from.file.as_str()), 1));
        kept = scope;
    }
    for hook in file.hooks.iter().filter(|hook| hook.when != When::BeforeAll) {
        let mut scope = kept.clone();
        if hook.when.each() {
            scope.insert("test".into(), Origin::script());
        }
        judge.lines(&hook.lines, &mut scope, &Place::of(hook.from.as_ref().map(|from| from.file.as_str()), 1));
    }
    for test in &file.tests {
        let mut scope = kept.clone();
        if let Some(rows) = &test.rows {
            let over = judge.over(&rows.over, &scope);
            scope.insert(rows.var.clone(), over);
        }
        judge.lines(&test.lines, &mut scope, &Place::default());
    }
    // A function nothing here calls still has its own script values.
    for function in file.functions.iter().filter(|function| function.from.is_none()) {
        if !judge.called.keys().any(|(name, _)| *name == function.name) {
            let mut scope = kept.clone();
            scope.extend(function.params.iter().map(|param| (param.name.clone(), Origin::screen())));
            judge.lines(&function.lines, &mut scope, &Place::default());
        }
    }
    judge.found
}

/// Where the lines being judged are: in the file read, or in one it
/// imports, told at the line of this one that got there.
#[derive(Clone, Default)]
struct Place {
    imported: Option<(String, usize)>,
}

impl Place {
    fn of(file: Option<&str>, at: usize) -> Self {
        Self { imported: file.map(|file| (file.to_owned(), at)) }
    }
}

struct Judge<'f> {
    functions: &'f [Function],
    /// What each function returns, for each way it has been called.
    called: HashMap<(String, Vec<Origin>), Origin>,
    /// The `${…}` of the line being judged.
    holes: Vec<Hole>,
    found: Vec<Finding>,
}

impl Judge<'_> {
    /// Judges `lines`, and gives the origin of what they `return`.
    fn lines(&mut self, lines: &[Line], scope: &mut Scope, place: &Place) -> Origin {
        let mut returned = Origin::script();
        for line in lines {
            returned = returned.and(self.action(&line.action, line.line, scope, place));
        }
        returned
    }

    fn action(&mut self, action: &Action, line: usize, scope: &mut Scope, place: &Place) -> Origin {
        match action {
            Action::Value(eval) => self.eval(eval, line, scope, place),
            Action::Return(back) => {
                return back.value.as_ref().map_or_else(Origin::script, |value| self.expr(value, scope, None));
            }
            Action::Call(call) => {
                let at = place.imported.as_ref().map_or(line, |(_, at)| *at);
                let args: Vec<Origin> = call.args.iter().map(|arg| self.expr(arg, scope, None)).collect();
                let result = self.call(&call.name, args, at, scope);
                if let Some(bind) = &call.bind {
                    scope.insert(bind.clone(), result);
                }
            }
            Action::Block(block) => {
                return match &block.flow {
                    Flow::For { var, over } => {
                        let over = self.over(over, scope);
                        let mut inner = scope.clone();
                        inner.insert(var.clone(), over);
                        self.lines(&block.lines, &mut inner, place)
                    }
                    Flow::Branch(guard) => {
                        if let Some(Ask::Value(cond)) = guard.as_ref().map(|guard| &guard.ask) {
                            self.cond(cond, scope, None);
                        }
                        self.lines(&block.lines, &mut scope.clone(), place)
                    }
                    _ => self.lines(&block.lines, scope, place),
                };
            }
            Action::Fill(fill) => {
                let outer = self.holes.len();
                self.holes.extend(fill.holes.iter().cloned());
                let returned = self.action(&fill.action, line, scope, place);
                self.holes.truncate(outer);
                return returned;
            }
            Action::Step(_) | Action::Record { .. } | Action::StopRecord(_) | Action::Settle(_) => {}
        }
        Origin::script()
    }

    fn call(&mut self, name: &str, args: Vec<Origin>, at: usize, scope: &Scope) -> Origin {
        let functions = self.functions;
        let Some(function) = functions.iter().find(|function| function.name == name) else {
            return Origin::screen();
        };
        // A before all block's values are known in every function.
        let mut inner = scope.clone();
        let mut key = Vec::new();
        for (index, param) in function.params.iter().enumerate() {
            let given = args.get(index).cloned();
            let mut origin = given
                .or_else(|| param.default.as_ref().map(|value| self.expr(value, &inner, None)))
                .unwrap_or_else(Origin::screen);
            if !origin.screen {
                origin.via = Some(at);
            }
            key.push(origin.clone());
            inner.insert(param.name.clone(), origin);
        }
        let key = (name.to_owned(), key);
        // What comes back isn't something this call passed in.
        if let Some(returned) = self.called.get(&key) {
            return Origin { via: None, ..returned.clone() };
        }
        // Recursion is a problem of its own: don't follow it.
        self.called.insert(key.clone(), Origin::screen());
        let place = Place::of(function.from.as_ref().map(|from| from.file.as_str()), at);
        let holes = std::mem::take(&mut self.holes);
        let returned = self.lines(&function.lines, &mut inner, &place);
        self.holes = holes;
        self.called.insert(key, returned.clone());
        Origin { via: None, ..returned }
    }

    fn eval(&mut self, eval: &Eval, line: usize, scope: &mut Scope, place: &Place) {
        match &eval.statement {
            Statement::Let { name, value } => {
                let mut origin = self.expr(value, scope, None);
                if matches!(value, Expr::Read(Read::Node, _)) {
                    origin.node = node_selector(&self.written(&eval.code)).map(str::to_owned);
                }
                scope.insert(name.clone(), origin);
            }
            Statement::Expect { cond, within } => {
                if let Some(message) = self.expect(cond, within.is_some(), &eval.code, scope) {
                    self.find(line, message, place);
                }
            }
            Statement::Assume(cond) => {
                if self.expr(&cond.left, scope, None).screen {
                    let code = self.written(&eval.code);
                    let rest = code.strip_prefix("assume ").unwrap_or(&code);
                    let message =
                        format!("assume checks a script value, and this reads the screen: write expect {rest}");
                    self.find(line, message, place);
                }
            }
            Statement::Type(_) | Statement::Set { .. } | Statement::Log(_) | Statement::Save { .. } => {}
        }
    }

    fn find(&mut self, line: usize, message: String, place: &Place) {
        // A function called from two places is one problem.
        let inner = (place.imported.as_ref().map(|(file, _)| file.clone()), line);
        if self.found.iter().any(|found| found.at == inner) {
            return;
        }
        let (line, message) = match &place.imported {
            Some((file, at)) => (*at, format!("{file}:{line}: {message}")),
            None => (line, message),
        };
        self.found.push(Finding { line, message, at: inner });
    }

    /// Why an `expect` or `wait for` on values judges no UI, and the fix.
    fn expect(&mut self, cond: &Cond, waits: bool, code: &str, scope: &Scope) -> Option<String> {
        let code = self.written(code);
        if let Some(message) = self.state_as_value(cond, waits, &code, scope) {
            return Some(message);
        }
        let subject = self.expr(&cond.left, scope, None);
        if subject.screen {
            return None;
        }
        let called = subject.via.map_or_else(String::new, |line| format!(" (as called on line {line})"));
        let judged = format!("this judges a script value{called}, not the screen");
        let other = match &cond.test {
            Some(Test::Compare(_, value) | Test::Contains(value) | Test::StartsWith(value)) => {
                self.expr(value, scope, None).screen
            }
            Some(Test::Between(low, high)) => self.expr(low, scope, None).screen || self.expr(high, scope, None).screen,
            Some(Test::Matches(_) | Test::Empty) | None => false,
        };
        if other {
            return Some(format!("{judged}: swap the sides, so the screen's value is on the left"));
        }
        let rest = code.strip_prefix("expect ").or_else(|| code.strip_prefix("wait for ")).unwrap_or(&code);
        // `assume` doesn't wait.
        let rest = match rest.rsplit_once(" within ") {
            Some((rest, _)) if waits => rest,
            _ => rest,
        };
        Some(format!("{judged}: check it with assume {rest}"))
    }

    /// `expect node(#row).selected == true` reads a state the tree has, so
    /// nothing looks at the pixels: `expect #row is selected` does.
    fn state_as_value(&mut self, cond: &Cond, waits: bool, code: &str, scope: &Scope) -> Option<String> {
        let Expr::Field(node, field) = &cond.left else { return None };
        let state = crate::check::STATES.iter().map(|(name, _)| *name).find(|name| name == field)?;
        let selector = match &**node {
            Expr::Read(Read::Node, _) => node_selector(code)?.to_owned(),
            Expr::Var(name) => scope.get(name)?.node.clone()?,
            _ => return None,
        };
        let not = match &cond.test {
            None => false,
            Some(Test::Compare(compare @ (Compare::Equal | Compare::NotEqual), Expr::Bool(wanted))) => {
                (*compare == Compare::NotEqual) == *wanted
            }
            Some(_) => return None,
        } != cond.not;
        let verb = if waits { "wait for" } else { "expect" };
        let not = if not { "not " } else { "" };
        Some(format!(
            "this reads a state as a value, so nothing looks at the screen: write {verb} {selector} is {not}{state}"
        ))
    }

    /// `text` with each `${…}` as it was written.
    fn written(&self, text: &str) -> String {
        // The longest token first: `…1` starts `…10`.
        let mut holes: Vec<&Hole> = self.holes.iter().collect();
        holes.sort_by_key(|hole| std::cmp::Reverse(hole.token.len()));
        holes.into_iter().fold(text.to_owned(), |text, hole| text.replace(&hole.token, &hole.written()))
    }

    fn over(&mut self, over: &Over, scope: &Scope) -> Origin {
        match over {
            Over::Value(value) => self.expr(value, scope, None),
            Over::Range(low, high) => self.expr(low, scope, None).and(self.expr(high, scope, None)),
        }
    }

    fn cond(&mut self, cond: &Cond, scope: &Scope, item: Option<&Origin>) -> Origin {
        let left = self.expr(&cond.left, scope, item);
        match &cond.test {
            Some(Test::Compare(_, value) | Test::Contains(value) | Test::StartsWith(value)) => {
                left.and(self.expr(value, scope, item))
            }
            Some(Test::Between(low, high)) => left.and(self.expr(low, scope, item)).and(self.expr(high, scope, item)),
            Some(Test::Matches(_) | Test::Empty) | None => left,
        }
    }

    /// Where `expr` comes from; `item` is where `it` does, in a stage.
    fn expr(&mut self, expr: &Expr, scope: &Scope, item: Option<&Origin>) -> Origin {
        match expr {
            Expr::Read(..) | Expr::Find { .. } => Origin::screen(),
            Expr::Var(name) => scope.get(name).cloned().unwrap_or_else(Origin::screen),
            Expr::Item => item.cloned().unwrap_or_else(Origin::screen),
            Expr::Text(text) => {
                let paths: Vec<Expr> =
                    self.holes.iter().filter(|hole| text.contains(&hole.token)).map(|hole| hole.path.clone()).collect();
                paths.iter().fold(Origin::script(), |origin, path| origin.and(self.expr(path, scope, item)))
            }
            Expr::Number(_)
            | Expr::Bool(_)
            | Expr::Null
            | Expr::Now
            | Expr::Uuid
            | Expr::Duration(_)
            | Expr::Fake(_)
            | Expr::Shell { .. }
            | Expr::File { .. }
            | Expr::Env(..)
            | Expr::Http { .. } => Origin::script(),
            Expr::List(items) => {
                items.iter().fold(Origin::script(), |origin, value| origin.and(self.expr(value, scope, item)))
            }
            Expr::Record(fields) => {
                fields.iter().fold(Origin::script(), |origin, (_, value)| origin.and(self.expr(value, scope, item)))
            }
            Expr::Field(value, _) | Expr::Negate(value) | Expr::Random(value) | Expr::Date(value) => {
                let origin = self.expr(value, scope, item);
                Origin { node: None, ..origin }
            }
            Expr::RandomBetween(a, b) | Expr::Math(a, _, b) | Expr::Index(a, b) | Expr::Coalesce(a, b) => {
                self.expr(a, scope, item).and(self.expr(b, scope, item))
            }
            Expr::Slice(value, from, to) => {
                self.expr(value, scope, item).and(self.expr(from, scope, item)).and(self.expr(to, scope, item))
            }
            Expr::Pipe(value, stages) => {
                let from = self.expr(value, scope, item);
                stages.iter().fold(from.clone(), |origin, stage| {
                    let stage = match stage {
                        Stage::Filter(cond) => self.cond(cond, scope, Some(&from)),
                        Stage::Sort { by: Some(value), .. }
                        | Stage::Map(value)
                        | Stage::Replace(_, value)
                        | Stage::Has(value)
                        | Stage::Join(value)
                        | Stage::Split(value)
                        | Stage::Format(value) => self.expr(value, scope, Some(&from)),
                        _ => Origin::script(),
                    };
                    origin.and(stage)
                })
            }
        }
    }
}

/// The selector in the `node(…)` of a line's code.
fn node_selector(code: &str) -> Option<&str> {
    let start = code.find("node(")? + "node(".len();
    let (mut depth, mut quoted, mut escaped) = (0, false, false);
    for (at, c) in code[start..].char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => quoted = !quoted,
            _ if quoted => {}
            '(' => depth += 1,
            ')' if depth == 0 => return Some(code[start..start + at].trim()),
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}
