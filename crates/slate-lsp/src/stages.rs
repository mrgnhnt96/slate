//! The words a pipeline's stages and a few values go by, for completion
//! and hover.

/// A stage: its word, what completion inserts, and what it does.
pub const STAGES: &[(&str, &str, &str)] = &[
    ("filter", "filter ${1:.field > 0}", "the items a condition holds for"),
    ("sort", "sort by ${1:.field}", "the items in order (`desc` for the other way)"),
    ("map", "map ${1:.field}", "a value for each item"),
    ("capture", "capture /${1:(\\d+)}/", "the regex's first group, or the match"),
    ("as number", "as number", "the text as a number"),
    ("as text", "as text", "the value as text"),
    ("trim", "trim", "the text without the space around it"),
    ("upper", "upper", "the text in capitals"),
    ("lower", "lower", "the text in small letters"),
    ("replace", "replace /${1:re}/ with ${2:\"x\"}", "the text with matches changed"),
    ("lines", "lines", "the text's non-empty lines"),
    ("first", "first", "a list's first item"),
    ("last", "last", "a list's last item"),
    ("count", "count", "how many items a list has"),
    ("keys", "keys", "a record's field names, as a list"),
    ("values", "values", "a record's values, as a list"),
    ("has", "has ${1:\"key\"}", "whether a record has the key, or a list the item"),
    ("join", "join ${1:\", \"}", "a list's items as one text, with a separator between"),
    ("split", "split ${1:\",\"}", "a text's pieces, cut at the separator"),
    ("unique", "unique", "a list without repeats"),
    ("sum", "sum", "the total of a list of numbers"),
    ("min", "min", "the least of a list of numbers"),
    ("max", "max", "the most of a list of numbers"),
    ("round", "round", "a number rounded; `round 2` keeps 2 places"),
    ("length", "length", "how many characters a text has, or items a list has"),
    ("flatten", "flatten", "a list of lists as one list"),
    (
        "format",
        "format ${1:\"yyyy-MM-dd\"}",
        "a date-time as text (each one of a list): `yyyy` `yy` `MM` `dd` `HH` `mm` `ss` `SSS`, `'text'` kept as it is",
    ),
];

/// What hovering a value word shows: `null` and `??`.
pub const SHELL: &str = "**shell json|csv|text|result \"command\"**: runs `sh -c` in the test file's folder. After the command: \
`env { NAME: value }` (variables it sees; records and lists as JSON), `input value` (its stdin; records and lists as JSON), \
`timeout 2m` (30 s by default, 10 m at most). `result` gives `{ code, stdout, stderr }` and doesn't fail on a non-zero exit; \
the others stop the test then.";

pub const FILE: &str = "**file json|csv|text \"path\"**: reads a file, from the test file's folder (`${…}` fills the path; \
1 MiB at most). `json` gives its data, `csv` records from its header, `text` its text.";
pub const ENV: &str = "**env(\"NAME\")**: a variable of the run's environment; **env(\"NAME\", default)** gives the \
default when it isn't set. Without a default, a missing one stops the test.";
pub const ROWS: &str = "**test \"name\" for row in value**: a test played once per row of data, each a test of its \
own with its own report. The value is a list, a range, `file json` or `shell json`, worked out once before any test \
(so it can't read the app's tree). The row's `${…}` in the name name each one; without any they're `name [0]`, \
`name [1]`. The tags are every row's.";
pub const SHOWS: &str = "**node shows \"text\"**: the text drawn in the node's area contains it, case and all. Slate \
reads it from a fresh shot with the Mac's Vision text recognition, not from the tree, so it's slower than a tree check \
and only runs where a test asks. A miss says what it read. Needs the slate command and the app's server.";
pub const LOG: &str = "**log value**: puts the value in the report, and in `--format verbose` and `ndjson`. Secrets are \
masked.";
pub const SAVE: &str = "**save value to \"name.json\"**: writes the value to a file in the run folder, listed in the \
report. `.json` for any value, `.csv` for a list of records, `.txt` for text or a list of text. A name's `${…}` is made \
file-safe, as a shot's. Secrets are masked.";
pub const HTTP: &str = "**http get|post|put|patch|delete \"url\"**: sends a request and gives `{ status, headers, body }`. \
After the URL: `headers { Name: value }`, `body value` (records and lists as JSON, text as it is), `timeout 10s` (30 s by \
default, 10 m at most). A reply that says it's JSON is read as JSON. Any status is a reply, redirects too; only no reply \
stops the test. `${…}` in the URL's path and query is percent-encoded. Secrets sent or got (auth headers, tokens, \
passwords) are `***` in reports.";

pub const NULL: &str = "**null**: no value, as JSON has it. It equals only `null`, is empty, joins into text as nothing \
                        and is written back to JSON as `null`.";
pub const COALESCE: &str = "**a ?? b**: `b` when `a` is a missing field or `null`; without `??` a missing field stops \
                            the line.";

/// What `node(sel)` gives: a node's fields, what each is, and the fields
/// inside the ones that are records.
pub const NODE_FIELDS: &[(&str, &str)] = &[
    ("role", "its role, as text"),
    ("id", "its accessibility id"),
    ("label", "its label"),
    ("value", "its value"),
    ("text", "its value, else its label"),
    ("hint", "its hint"),
    ("checked", "whether it's checked"),
    ("selected", "whether it's selected"),
    ("expanded", "whether it's expanded"),
    ("enabled", "whether it's enabled"),
    ("focused", "whether it has focus"),
    ("hidden", "whether it's hidden"),
    ("frame", "{x, y, width, height}, in window points from its top left"),
    ("x", "its frame's left edge, in window points"),
    ("y", "its frame's top edge, in window points"),
    ("width", "its frame's width, in points"),
    ("height", "its frame's height, in points"),
    ("center", "{x, y}, its frame's middle, in window points"),
];
/// The fields of a node's `.frame` and `.center`.
pub const FRAME_FIELDS: &[&str] = &["x", "y", "width", "height"];
pub const CENTER_FIELDS: &[&str] = &["x", "y"];

pub const NODE: &str = "**node(selector)**: the one node the selector finds, read as the line plays. Its fields: \
`.role`, `.id`, `.label`, `.value`, `.text` (its value, else its label), `.hint`, `.checked`, `.selected`, `.expanded`, \
`.enabled`, `.focused`, `.hidden`, and its frame: `.frame` is `{x, y, width, height}` and `.center` is `{x, y}`, in \
window points from its top left; `.x`, `.y`, `.width` and `.height` read one of them as a number: \
`expect node(#panel).width > 300`.";

/// What hovering a stage's word shows.
pub fn stage_about(word: &str) -> Option<String> {
    let (name, _, about) = STAGES.iter().find(|(name, ..)| name.split(' ').next() == Some(word))?;
    Some(format!("**| {name}**: {about}."))
}
