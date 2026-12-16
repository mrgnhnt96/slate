//! What `shows` reads: the text drawn in a node's area, from a shot of the
//! screen rather than the tree (`docs/visible-state.md#reading-the-drawn-text-with-shows`).
//!
//! Apple's Vision reads the whole shot, on the Mac, through `osascript`'s
//! JavaScript bridge ([`SCRIPT`]): no build step and no Objective-C here.
//! Vision finds a lone `3` in a badge when it reads the window around it,
//! and often misses it in the badge cut out alone, so the shot goes in
//! whole and the text is kept by where it's drawn: each line inside the
//! node's frame, and of a line that crosses the frame's edge, the words
//! whose middles are inside. A phone connection's shot is read the same
//! way, on the Mac.
//!
//! The text read is its lines in reading order (top to bottom, a row of
//! lines side by side left to right), joined with spaces.

use std::io::Write;
use std::process::{Command, Stdio};

use serde::Deserialize;
use slate::tree::Frame;

use crate::client::Png;
use crate::report::Problem;

/// The script that asks Vision for the text in a picture.
const SCRIPT: &str = include_str!("drawn.js");

/// The text drawn in `frame` (points, from the window's top-left corner) of
/// a shot. A problem reading it, such as a host that isn't a Mac, is an
/// error: the test never got to judge the app.
pub fn read(shot: &Png, frame: &Frame) -> Result<String, Problem> {
    let (width, height) = image::ImageReader::new(std::io::Cursor::new(&shot.bytes))
        .with_guessed_format()
        .map_err(|error| Problem::error(format!("reading the shot: {error}")))?
        .into_dimensions()
        .map_err(|error| Problem::error(format!("the shot isn't a picture: {error}")))?;
    let scale = shot.scale.unwrap_or(1.);
    let Some(area) = Area::of(frame, (width as f64 / scale as f64, height as f64 / scale as f64)) else {
        return Ok(String::new());
    };
    let lines = recognize(&shot.bytes, &area)?;
    Ok(pick(&lines, &area))
}

/// A part of the picture as Vision measures it: parts of its width and
/// height, from its bottom-left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Area {
    /// The part of a picture `size` points across that `frame` covers, cut
    /// to the picture. None when none of it is in the picture.
    fn of(frame: &Frame, (width, height): (f64, f64)) -> Option<Self> {
        let left = (frame.x as f64).clamp(0., width);
        let right = (frame.x as f64 + frame.width as f64).clamp(0., width);
        let top = (frame.y as f64).clamp(0., height);
        let bottom = (frame.y as f64 + frame.height as f64).clamp(0., height);
        (right > left && bottom > top).then(|| Area {
            x: left / width,
            y: 1. - bottom / height,
            width: (right - left) / width,
            height: (bottom - top) / height,
        })
    }

    fn from_box([x, y, width, height]: [f64; 4]) -> Self {
        Self { x, y, width, height }
    }

    /// Whether the middle of `other` is in it.
    fn holds_middle(&self, other: &Area) -> bool {
        let (x, y) = (other.x + other.width / 2., other.y + other.height / 2.);
        (self.x..=self.x + self.width).contains(&x) && (self.y..=self.y + self.height).contains(&y)
    }

    fn empty(&self) -> bool {
        self.width <= 0. || self.height <= 0.
    }
}

/// A line of text Vision found, as the script writes it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Line {
    text: String,
    #[serde(rename = "box")]
    frame: [f64; 4],
    /// Each character's box, for a line that crosses the area's edge.
    /// Vision gives a word's box for each of its characters, and an empty
    /// one (or none) for a space.
    #[serde(default)]
    chars: Option<Vec<Option<[f64; 4]>>>,
}

/// Runs Vision over the picture, giving the lines that reach into `area`.
#[cfg(target_os = "macos")]
fn recognize(png: &[u8], area: &Area) -> Result<Vec<Line>, Problem> {
    let mut file = tempfile::Builder::new()
        .prefix("slate-shows-")
        .suffix(".png")
        .tempfile()
        .map_err(|error| Problem::error(format!("saving the shot to read: {error}")))?;
    file.write_all(png).map_err(|error| Problem::error(format!("saving the shot to read: {error}")))?;
    let numbers = [area.x, area.y, area.width, area.height].map(|number| number.to_string());
    let mut child = Command::new("osascript")
        .args(["-l", "JavaScript", "-"])
        .arg(file.path())
        .args(numbers)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| Problem::error(format!("starting osascript to read the screen: {error}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(SCRIPT.as_bytes())
            .map_err(|error| Problem::error(format!("sending osascript its script: {error}")))?;
    }
    let output =
        child.wait_with_output().map_err(|error| Problem::error(format!("reading the screen with Vision: {error}")))?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        return Err(Problem::error(format!("Vision couldn't read the screen: {}", said.trim())));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|error| Problem::error(format!("Vision's reading of the screen didn't parse: {error}")))
}

#[cfg(not(target_os = "macos"))]
fn recognize(_: &[u8], _: &Area) -> Result<Vec<Line>, Problem> {
    Err(Problem::error("shows reads the screen with Apple's Vision, on a Mac; this isn't one"))
}

/// The text of `lines` drawn in `area`, in reading order, spaces evened out.
fn pick(lines: &[Line], area: &Area) -> String {
    let mut kept: Vec<(Area, String)> = lines
        .iter()
        .filter_map(|line| {
            let text = match &line.chars {
                None => line.text.clone(),
                Some(chars) => {
                    // JavaScript counts a string in UTF-16 units, as the
                    // script's character ranges do. One outside is a space.
                    let units: Vec<u16> = line
                        .text
                        .encode_utf16()
                        .zip(chars.iter().chain(std::iter::repeat(&None)))
                        .map(|(unit, frame)| match frame.map(Area::from_box).filter(|frame| !frame.empty()) {
                            Some(frame) if !area.holds_middle(&frame) => u16::from(b' '),
                            _ => unit,
                        })
                        .collect();
                    String::from_utf16_lossy(&units)
                }
            };
            let text = slate::check::spaced(&text);
            (!text.is_empty()).then(|| (Area::from_box(line.frame), text))
        })
        .collect();
    // Top first (Vision's y grows upward), then rows of lines side by side.
    kept.sort_by(|a, b| (b.0.y + b.0.height).total_cmp(&(a.0.y + a.0.height)));
    let mut rows: Vec<Vec<(Area, String)>> = Vec::new();
    for line in kept {
        let middle = line.0.y + line.0.height / 2.;
        match rows.last_mut() {
            Some(row) if row.iter().any(|(frame, _)| (frame.y..=frame.y + frame.height).contains(&middle)) => {
                row.push(line);
            }
            _ => rows.push(vec![line]),
        }
    }
    let mut text = Vec::new();
    for mut row in rows {
        row.sort_by(|a, b| a.0.x.total_cmp(&b.0.x));
        text.extend(row.into_iter().map(|(_, line)| line));
    }
    text.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, frame: [f64; 4]) -> Line {
        Line { text: text.into(), frame, chars: None }
    }

    #[test]
    fn a_frame_becomes_parts_of_the_picture_from_its_bottom_left() {
        let frame = Frame { x: 100., y: 50., width: 200., height: 100. };
        let area = Area::of(&frame, (400., 200.)).unwrap();
        assert_eq!(area, Area { x: 0.25, y: 0.25, width: 0.5, height: 0.5 });
        // Cut to the picture, and none when it's all outside.
        let frame = Frame { x: -100., y: 150., width: 200., height: 100. };
        assert_eq!(Area::of(&frame, (400., 200.)).unwrap(), Area { x: 0., y: 0., width: 0.25, height: 0.25 });
        assert_eq!(Area::of(&Frame { x: 500., y: 0., width: 10., height: 10. }, (400., 200.)), None);
    }

    #[test]
    fn lines_read_top_to_bottom_and_side_by_side_left_to_right() {
        let area = Area { x: 0., y: 0., width: 1., height: 1. };
        let lines = [
            line("Second  line", [0.1, 0.4, 0.3, 0.1]),
            line("world", [0.5, 0.71, 0.2, 0.1]),
            line("Hello", [0.1, 0.7, 0.2, 0.1]),
        ];
        assert_eq!(pick(&lines, &area), "Hello world Second line");
        assert_eq!(pick(&[], &area), "");
    }

    #[test]
    fn of_a_line_crossing_the_edge_only_the_words_inside_are_kept() {
        // "Unread: 12 messages", the node only around "12".
        let area = Area { x: 0.08, y: 0.7, width: 0.04, height: 0.15 };
        let unread = Some([0.02, 0.73, 0.065, 0.07]);
        let twelve = Some([0.09, 0.73, 0.023, 0.07]);
        let messages = Some([0.12, 0.72, 0.08, 0.07]);
        let space = Some([0., 1., 0., 0.]);
        let mut chars = vec![unread; 7];
        chars.push(space);
        chars.extend([twelve; 2]);
        chars.push(None);
        chars.extend(vec![messages; 8]);
        let crossing = Line { chars: Some(chars), ..line("Unread: 12 messages", [0.02, 0.72, 0.18, 0.08]) };
        assert_eq!(pick(&[crossing], &area), "12");
    }
}
