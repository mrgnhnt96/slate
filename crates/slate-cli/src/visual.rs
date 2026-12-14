//! `compare` steps: the window, or one node's frame, against its saved PNG.
//!
//! Baselines are kept beside the steps file, a folder for each kind of app,
//! `baselines/flutter-ios/<name>.png`, so one file can run against several.
//! What a step masks is see-through in both pictures, and a pixel that's
//! see-through in either one isn't compared.

use std::path::{Path, PathBuf};

use image::{Rgba, RgbaImage};
use slate::steps::Compare;
use slate::tree::{Frame, Tree};
use slate::wire::Info;

use crate::client::Client;
use crate::remote;
use crate::report::{Problem, SavedKind};

/// Where a test's baselines are, and whether this run accepts new pictures.
pub struct Baselines {
    pub dir: PathBuf,
    pub update: bool,
}

impl Baselines {
    pub fn of(steps_file: &Path, info: &Info, update: bool) -> Self {
        let beside = steps_file.parent().unwrap_or(Path::new(""));
        Self { dir: beside.join("baselines").join(format!("{}-{}", info.kit, info.platform)), update }
    }
}

/// What a `compare` step did.
#[derive(Debug, Default)]
pub struct Compared {
    /// The pictures in the run folder: the shot, and when it differs the
    /// baseline and the difference.
    pub saved: Vec<(SavedKind, PathBuf)>,
    /// A baseline it wrote.
    pub note: Option<String>,
    pub problem: Option<Problem>,
}

/// Takes the step's picture and compares it, saving what it shows in `out`.
pub fn compare(client: &Client, step: &Compare, baselines: &Baselines, out: &Path) -> Compared {
    let mut done = Compared::default();
    done.problem = picture(client, step).and_then(|image| check(&image, step, baselines, out, &mut done)).err();
    done
}

/// The step's picture now: shot, masked and cut to its node.
fn picture(client: &Client, step: &Compare) -> Result<RgbaImage, Problem> {
    let tree = match (&step.node, step.mask.is_empty()) {
        (None, true) => Tree { nodes: Vec::new() },
        _ => client.tree()?.tree(),
    };
    let mut image = remote::shot(client)?;
    for target in &step.mask {
        for node in tree.select(&target.selector()) {
            mask(&mut image, &node.frame);
        }
    }
    let Some(target) = &step.node else {
        return Ok(image);
    };
    let frame = tree.find_shown(target)?.frame;
    let (x, y, width, height) = pixels(&frame, &image);
    if width == 0 || height == 0 {
        return Err(Problem::failure(format!("{} has no frame in the window to compare", target.describe())));
    }
    Ok(image::imageops::crop_imm(&image, x, y, width, height).to_image())
}

/// The pixels of a picture in points that `frame` covers, any part of one
/// included.
fn pixels(frame: &Frame, image: &RgbaImage) -> (u32, u32, u32, u32) {
    let clamp = |value: f32, most: u32| (value.max(0.) as u32).min(most);
    let (x, y) = (clamp(frame.x.floor(), image.width()), clamp(frame.y.floor(), image.height()));
    let right = clamp((frame.x + frame.width).ceil(), image.width());
    let bottom = clamp((frame.y + frame.height).ceil(), image.height());
    (x, y, right.saturating_sub(x), bottom.saturating_sub(y))
}

fn mask(image: &mut RgbaImage, frame: &Frame) {
    let (x, y, width, height) = pixels(frame, image);
    for row in y..y + height {
        for column in x..x + width {
            image.put_pixel(column, row, Rgba([0, 0, 0, 0]));
        }
    }
}

fn check(
    image: &RgbaImage,
    step: &Compare,
    baselines: &Baselines,
    out: &Path,
    done: &mut Compared,
) -> Result<(), Problem> {
    let baseline_path = baselines.dir.join(format!("{}.png", step.name));
    let shot_path = out.join(format!("{}.png", step.name));
    save(image, &shot_path)?;
    done.saved.push((SavedKind::Shot, shot_path.clone()));
    let baseline = match baseline_path.try_exists() {
        Ok(true) => Some(
            image::open(&baseline_path)
                .map_err(|error| Problem::error(format!("reading {}: {error}", baseline_path.display())))?
                .into_rgba8(),
        ),
        Ok(false) => None,
        Err(error) => return Err(Problem::error(format!("reading {}: {error}", baseline_path.display()))),
    };
    let difference = baseline.as_ref().map(|baseline| difference(baseline, image, step.tolerance));
    let wrong = match (&baseline, &difference) {
        (None, _) => Some(format!("there's no baseline at {}", baseline_path.display())),
        (Some(baseline), Some(None)) => Some(format!(
            "the picture is {}x{}, the baseline {} is {}x{}",
            image.width(),
            image.height(),
            baseline_path.display(),
            baseline.width(),
            baseline.height()
        )),
        (Some(_), Some(Some(difference))) if difference.percent() > f64::from(step.allow_percent) => Some(format!(
            "{} pixels ({:.2}%) differ from the baseline {}, {}% may",
            difference.differing,
            difference.percent(),
            baseline_path.display(),
            step.allow_percent
        )),
        _ => None,
    };
    let Some(wrong) = wrong else {
        return Ok(());
    };
    if baselines.update {
        save(image, &baseline_path)?;
        done.note = Some(format!("saved the baseline {}", baseline_path.display()));
        return Ok(());
    }
    if let Some(baseline) = &baseline {
        let path = out.join(format!("{}-baseline.png", step.name));
        save(baseline, &path)?;
        done.saved.push((SavedKind::Shot, path));
    }
    if let Some(Some(difference)) = difference {
        let path = out.join(format!("{}-diff.png", step.name));
        save(&difference.picture, &path)?;
        done.saved.push((SavedKind::Shot, path));
    }
    Err(Problem::failure(format!("{wrong}; run with --update-baselines to accept {}", shot_path.display())))
}

fn save(image: &RgbaImage, path: &Path) -> Result<(), Problem> {
    let written = |error: &dyn std::fmt::Display| Problem::error(format!("writing {}: {error}", path.display()));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| written(&error))?;
    }
    image.save_with_format(path, image::ImageFormat::Png).map_err(|error| written(&error))
}

/// How two pictures of one size differ.
struct Difference {
    differing: u64,
    compared: u64,
    /// The new picture faded, with the pixels that differ in red and the
    /// ones left out in blue.
    picture: RgbaImage,
}

impl Difference {
    fn percent(&self) -> f64 {
        if self.compared == 0 { 0. } else { self.differing as f64 * 100. / self.compared as f64 }
    }
}

/// `None` when the two aren't the same size.
fn difference(baseline: &RgbaImage, image: &RgbaImage, tolerance: u8) -> Option<Difference> {
    if baseline.dimensions() != image.dimensions() {
        return None;
    }
    let (mut differing, mut compared) = (0, 0);
    let mut picture = RgbaImage::new(image.width(), image.height());
    for ((was, is), shown) in baseline.pixels().zip(image.pixels()).zip(picture.pixels_mut()) {
        *shown = if was[3] == 0 || is[3] == 0 {
            Rgba([80, 120, 220, 255])
        } else {
            compared += 1;
            if was.0.iter().zip(is.0).any(|(was, is)| was.abs_diff(is) > tolerance) {
                differing += 1;
                Rgba([230, 0, 60, 255])
            } else {
                let grey = (u16::from(is[0]) + u16::from(is[1]) + u16::from(is[2])) / 3;
                let faded = (191 + grey / 4) as u8;
                Rgba([faded, faded, faded, 255])
            }
        };
    }
    Some(Difference { differing, compared, picture })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{self, Fake, Reply};

    const GREY: Rgba<u8> = Rgba([100, 100, 100, 255]);

    fn grey(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_pixel(width, height, GREY)
    }

    fn with(mut image: RgbaImage, pixels: &[(u32, u32)], value: u8) -> RgbaImage {
        for (x, y) in pixels {
            image.put_pixel(*x, *y, Rgba([value, 100, 100, 255]));
        }
        image
    }

    #[test]
    fn a_pixel_differs_past_the_tolerance_and_see_through_ones_are_left_out() {
        let shot = with(with(grey(10, 10), &[(0, 0)], 108), &[(1, 0)], 109);
        let found = difference(&grey(10, 10), &shot, 8).unwrap();
        assert_eq!((found.differing, found.compared), (1, 100));
        assert_eq!(*found.picture.get_pixel(1, 0), Rgba([230, 0, 60, 255]));
        assert_ne!(*found.picture.get_pixel(0, 0), Rgba([230, 0, 60, 255]));
        let mut baseline = grey(10, 10);
        mask(&mut baseline, &Frame { x: 1., y: 0., width: 1., height: 1. });
        let found = difference(&baseline, &shot, 0).unwrap();
        assert_eq!((found.differing, found.compared), (1, 99));
        assert!(difference(&grey(10, 11), &shot, 0).is_none());
    }

    #[test]
    fn a_frame_covers_every_pixel_it_touches_and_stays_in_the_picture() {
        let image = grey(10, 10);
        assert_eq!(pixels(&Frame { x: 1.5, y: 2., width: 2., height: 0.5 }, &image), (1, 2, 3, 1));
        assert_eq!(pixels(&Frame { x: -5., y: 8., width: 8., height: 8. }, &image), (0, 8, 3, 2));
        assert_eq!(pixels(&Frame { x: 20., y: 0., width: 5., height: 5. }, &image), (10, 0, 0, 5));
    }

    /// An app 393x852 points big whose Send button is at 10,20, 100x40.
    fn app(image: RgbaImage) -> Fake {
        let mut png = Vec::new();
        image.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        Fake::start(move |request| match request.line().as_str() {
            "GET /tree" => Reply::json(200, fake::tree()),
            _ => Reply { body: png.clone(), ..Reply::default() },
        })
    }

    fn run(image: RgbaImage, step: &Compare, dir: &Path, update: bool) -> Compared {
        let fake = app(image);
        let baselines = Baselines { dir: dir.join("baselines"), update };
        compare(&Client::new(fake.port, "t"), step, &baselines, &dir.join("out"))
    }

    fn names(done: &Compared) -> Vec<String> {
        done.saved.iter().map(|(_, path)| path.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn a_missing_baseline_fails_until_it_is_updated_and_then_a_change_is_shown() {
        let dir = tempfile::tempdir().unwrap();
        let step = Compare::window("home");
        let done = run(grey(393, 852), &step, dir.path(), false);
        let problem = done.problem.clone().unwrap();
        assert!(problem.message.starts_with("there's no baseline at "), "{problem}");
        assert!(problem.message.contains("--update-baselines"), "{problem}");
        assert_eq!(names(&done), ["home.png"]);
        assert!(!dir.path().join("baselines").exists());

        let done = run(grey(393, 852), &step, dir.path(), true);
        assert!(done.problem.is_none() && done.note.unwrap().contains("home.png"));
        let done = run(grey(393, 852), &step, dir.path(), false);
        assert!(done.problem.is_none() && done.note.is_none());

        let changed = with(grey(393, 852), &[(0, 0), (1, 1)], 200);
        let done = run(changed.clone(), &step, dir.path(), false);
        let problem = done.problem.clone().unwrap();
        assert!(problem.message.starts_with("2 pixels (0.00%) differ"), "{problem}");
        assert_eq!(names(&done), ["home.png", "home-baseline.png", "home-diff.png"]);
        let diff = image::open(dir.path().join("out/home-diff.png")).unwrap().into_rgba8();
        assert_eq!(*diff.get_pixel(1, 1), Rgba([230, 0, 60, 255]));

        let allowed = Compare { allow_percent: 0.01, ..step.clone() };
        assert!(run(changed.clone(), &allowed, dir.path(), true).note.is_none(), "a match isn't rewritten");
        assert!(run(changed.clone(), &step, dir.path(), true).problem.is_none());
        assert!(run(changed, &step, dir.path(), false).problem.is_none());

        let done = run(grey(10, 10), &step, dir.path(), false);
        assert!(done.problem.unwrap().message.starts_with("the picture is 10x10, the baseline "));
    }

    #[test]
    fn a_node_is_cut_out_and_masked_nodes_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let send = Compare { node: Some(slate::tree::Target::Id("send".into())), ..Compare::window("send") };
        assert!(run(grey(393, 852), &send, dir.path(), true).problem.is_none());
        let baseline = image::open(dir.path().join("baselines/send.png")).unwrap().into_rgba8();
        assert_eq!(baseline.dimensions(), (100, 40));
        // A change outside the button doesn't count.
        assert!(run(with(grey(393, 852), &[(200, 200)], 200), &send, dir.path(), false).problem.is_none());

        // Both rows of the inbox, at y 100 and 140, are masked.
        let rows = slate::tree::Target::Select("listitem".parse().unwrap());
        let masked = Compare { mask: vec![rows], ..Compare::window("masked") };
        assert!(run(grey(393, 852), &masked, dir.path(), true).problem.is_none());
        let changed = with(grey(393, 852), &[(20, 110), (20, 150)], 200);
        assert!(run(changed, &masked, dir.path(), false).problem.is_none());
        let changed = with(grey(393, 852), &[(20, 190)], 200);
        assert!(run(changed, &masked, dir.path(), false).problem.is_some());

        let gone = Compare { node: Some(slate::tree::Target::Id("gone".into())), ..send };
        let done = run(grey(393, 852), &gone, dir.path(), true);
        assert_eq!(done.problem.unwrap().message, "no node is \"gone\"");
        assert!(done.saved.is_empty());
    }
}
