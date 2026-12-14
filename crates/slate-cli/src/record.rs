//! Recordings: `--record` and the `record` and `stop_record` steps. While a
//! recording runs, a thread asks the app's server for the frame it draws
//! (`GET /shot`) about ten times a second and keeps each one with the time
//! it came. A recording is the frames between its start and its stop, saved
//! as an MP4 through ffmpeg when it's installed, or as a GIF.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, RgbaImage};

use crate::client::Client;
use crate::report::Problem;
use crate::shoot::to_points;

/// How often the grabber asks for a frame.
pub const FRAME: Duration = Duration::from_millis(100);

/// A GIF is at most this many points wide, to keep it small.
pub const GIF_WIDTH: u32 = 800;

/// What `--video` asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Video {
    /// MP4 when ffmpeg is installed, else GIF.
    #[default]
    Auto,
    Gif,
    /// Needs ffmpeg.
    Mp4,
}

/// How a recording is saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Encoding {
    Gif,
    Mp4,
}

impl Encoding {
    pub fn extension(self) -> &'static str {
        match self {
            Encoding::Gif => "gif",
            Encoding::Mp4 => "mp4",
        }
    }
}

impl Video {
    /// The encoding to use, given where ffmpeg is (if anywhere).
    pub fn encoding(self, ffmpeg: Option<&Path>) -> Result<Encoding, String> {
        match (self, ffmpeg) {
            (Video::Gif, _) | (Video::Auto, None) => Ok(Encoding::Gif),
            (Video::Mp4 | Video::Auto, Some(_)) => Ok(Encoding::Mp4),
            (Video::Mp4, None) => Err("--video mp4 needs ffmpeg on the PATH; install it or use --video gif".into()),
        }
    }
}

/// ffmpeg on the PATH.
pub fn ffmpeg() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join("ffmpeg")).find(|file| file.is_file())
}

/// One frame the grabber kept.
#[derive(Clone, Debug)]
struct Frame {
    /// From when the recorder started.
    at: Duration,
    path: PathBuf,
    /// Device pixels a point, from the shot's `Slate-Scale`.
    scale: f32,
}

/// The thread that takes frames, and what it took.
struct Grabber {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Shared {
    frames: Mutex<Vec<Frame>>,
    /// How many recordings are running: none, and the grabber idles.
    running: AtomicUsize,
    /// The last time a shot didn't come.
    problem: Mutex<Option<String>>,
}

/// One recording: a name, where it goes and the stretch of time it covers.
struct Recording {
    name: String,
    path: PathBuf,
    encoding: Encoding,
    from: Duration,
    to: Option<Duration>,
}

/// The recordings of one test.
pub struct Recorder {
    client: Client,
    ffmpeg: Option<PathBuf>,
    started: Instant,
    dir: Option<tempfile::TempDir>,
    shared: Arc<Shared>,
    grabber: Option<Grabber>,
    recordings: Vec<Recording>,
}

impl Recorder {
    pub fn new(client: Client, ffmpeg: Option<PathBuf>) -> Self {
        Self {
            client,
            ffmpeg,
            started: Instant::now(),
            dir: None,
            shared: Arc::default(),
            grabber: None,
            recordings: Vec::new(),
        }
    }

    /// Whether any recording was started.
    pub fn is_empty(&self) -> bool {
        self.recordings.is_empty()
    }

    /// Starts a recording to be saved at `path`.
    pub fn start(&mut self, name: &str, path: PathBuf, encoding: Encoding) -> Result<(), Problem> {
        if encoding == Encoding::Mp4 && self.ffmpeg.is_none() {
            return Err(Problem::error("an MP4 recording needs ffmpeg on the PATH"));
        }
        if self.grabber.is_none() {
            let dir = tempfile::Builder::new()
                .prefix("slate-frames-")
                .tempdir()
                .map_err(|error| Problem::error(format!("making a folder for the frames: {error}")))?;
            self.grabber = Some(grab(self.client.clone(), dir.path().to_owned(), self.started, self.shared.clone()));
            self.dir = Some(dir);
        }
        self.shared.running.fetch_add(1, Ordering::SeqCst);
        self.recordings.push(Recording { name: name.into(), path, encoding, from: self.started.elapsed(), to: None });
        Ok(())
    }

    /// Stops the running recording called `name`.
    pub fn stop(&mut self, name: &str) {
        let now = self.started.elapsed();
        if let Some(recording) =
            self.recordings.iter_mut().find(|recording| recording.name == name && recording.to.is_none())
        {
            recording.to = Some(now);
            self.shared.running.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// Stops the grabber and every recording still running, and saves each.
    /// Gives each recording's path, or why it couldn't be saved.
    pub fn finish(mut self) -> Vec<(String, Result<PathBuf, String>)> {
        let end = self.started.elapsed();
        if let Some(grabber) = self.grabber.take() {
            grabber.stop.store(true, Ordering::SeqCst);
            if let Some(thread) = grabber.thread {
                let _ = thread.join();
            }
        }
        let frames = std::mem::take(&mut *self.shared.frames.lock().unwrap_or_else(|poison| poison.into_inner()));
        let problem = self.shared.problem.lock().unwrap_or_else(|poison| poison.into_inner()).clone();
        let mut saved = Vec::new();
        for recording in &self.recordings {
            let to = recording.to.unwrap_or(end);
            let result = pick(&frames, recording.from, to)
                .ok_or_else(|| match &problem {
                    Some(problem) => format!("no frames: {problem}"),
                    None => "no frames: the app's server sent none".to_owned(),
                })
                .and_then(|picked| {
                    if let Some(parent) = recording.path.parent() {
                        std::fs::create_dir_all(parent)
                            .map_err(|error| format!("making {}: {error}", parent.display()))?;
                    }
                    match (recording.encoding, &self.ffmpeg) {
                        (Encoding::Mp4, Some(ffmpeg)) => {
                            let list = self.dir.as_ref().map_or(Path::new("."), |dir| dir.path()).join("frames.txt");
                            mp4(ffmpeg, &picked, &list, &recording.path)
                        }
                        _ => gif(&picked, &recording.path),
                    }
                })
                .map(|()| recording.path.clone());
            saved.push((recording.name.clone(), result));
        }
        saved
    }
}

fn grab(client: Client, dir: PathBuf, started: Instant, shared: Arc<Shared>) -> Grabber {
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let thread = std::thread::spawn(move || {
        let mut count = 0usize;
        while !stopped.load(Ordering::SeqCst) {
            let asked = Instant::now();
            if shared.running.load(Ordering::SeqCst) == 0 {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            match client.shot() {
                Ok(png) => {
                    let path = dir.join(format!("frame-{count:06}.png"));
                    count += 1;
                    let at = asked.saturating_duration_since(started);
                    match std::fs::write(&path, &png.bytes) {
                        Ok(()) => {
                            let frame = Frame { at, path, scale: png.scale.unwrap_or(1.) };
                            shared.frames.lock().unwrap_or_else(|poison| poison.into_inner()).push(frame);
                        }
                        Err(error) => {
                            *shared.problem.lock().unwrap_or_else(|p| p.into_inner()) = Some(error.to_string())
                        }
                    }
                }
                Err(failure) => {
                    *shared.problem.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(failure.to_string());
                }
            }
            std::thread::sleep(FRAME.saturating_sub(asked.elapsed()));
        }
    });
    Grabber { stop, thread: Some(thread) }
}

/// The frames from `from` to `to`, each with how long it shows: the last
/// one taken before `from` first, as that's what was on screen then.
fn pick(frames: &[Frame], from: Duration, to: Duration) -> Option<Vec<(Frame, Duration)>> {
    let first = frames.iter().rposition(|frame| frame.at <= from).unwrap_or(0);
    let mut picked = vec![frames.get(first)?];
    picked.extend(frames[first + 1..].iter().take_while(|frame| frame.at <= to));
    let shown = picked
        .iter()
        .enumerate()
        .map(|(index, frame)| {
            let start = frame.at.max(from);
            let shown = match picked.get(index + 1) {
                Some(next) => next.at.saturating_sub(start),
                None => to.saturating_sub(start).max(FRAME),
            };
            ((*frame).clone(), shown.max(Duration::from_millis(20)))
        })
        .collect();
    Some(shown)
}

fn read(frame: &Frame) -> Result<RgbaImage, String> {
    let image = image::open(&frame.path).map_err(|error| format!("reading a frame: {error}"))?.into_rgba8();
    let points = |pixels: u32| ((pixels as f32 / frame.scale).round() as u32).max(1);
    Ok(to_points(image.clone(), (points(image.width()), points(image.height()))))
}

/// Saves the frames as a looping GIF in points, at most [`GIF_WIDTH`] wide.
fn gif(frames: &[(Frame, Duration)], path: &Path) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|error| format!("writing {}: {error}", path.display()))?;
    let mut encoder = GifEncoder::new_with_speed(std::io::BufWriter::new(file), 10);
    encoder.set_repeat(Repeat::Infinite).map_err(|error| error.to_string())?;
    for (frame, shown) in frames {
        let mut image = read(frame)?;
        if image.width() > GIF_WIDTH {
            let height = (image.height() as f32 * GIF_WIDTH as f32 / image.width() as f32).round().max(1.) as u32;
            image = image::imageops::resize(&image, GIF_WIDTH, height, image::imageops::FilterType::Triangle);
        }
        let delay = Delay::from_numer_denom_ms(shown.as_millis().try_into().unwrap_or(u32::MAX), 1);
        encoder
            .encode_frame(image::Frame::from_parts(image, 0, 0, delay))
            .map_err(|error| format!("writing {}: {error}", path.display()))?;
    }
    Ok(())
}

/// Saves the frames as an H.264 MP4 with ffmpeg, at the size they were drawn.
fn mp4(ffmpeg: &Path, frames: &[(Frame, Duration)], list: &Path, path: &Path) -> Result<(), String> {
    let quoted = |path: &Path| format!("'{}'", path.display().to_string().replace('\'', r"'\''"));
    let mut text = String::from("ffconcat version 1.0\n");
    for (frame, shown) in frames {
        text.push_str(&format!("file {}\nduration {:.3}\n", quoted(&frame.path), shown.as_secs_f64()));
    }
    // The concat demuxer drops the last frame's duration unless it's listed again.
    if let Some((frame, _)) = frames.last() {
        text.push_str(&format!("file {}\n", quoted(&frame.path)));
    }
    std::fs::write(list, text).map_err(|error| format!("writing {}: {error}", list.display()))?;
    let output = Command::new(ffmpeg)
        .args(["-y", "-loglevel", "error", "-f", "concat", "-safe", "0", "-i"])
        .arg(list)
        .args([
            "-vf",
            "fps=30,scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p",
            "-c:v",
            "libx264",
            "-movflags",
            "+faststart",
        ])
        .arg(path)
        .output()
        .map_err(|error| format!("running {}: {error}", ffmpeg.display()))?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        return Err(format!("ffmpeg couldn't make {}: {}", path.display(), said.trim()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, Reply};

    fn png(width: u32, height: u32, shade: u8) -> Vec<u8> {
        let mut bytes = Vec::new();
        let image = RgbaImage::from_pixel(width, height, image::Rgba([shade, 0, 0, 255]));
        image.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        bytes
    }

    fn frames(times: &[u64]) -> Vec<Frame> {
        times
            .iter()
            .map(|at| Frame { at: Duration::from_millis(*at), path: PathBuf::from(format!("{at}.png")), scale: 1. })
            .collect()
    }

    fn shown(picked: &[(Frame, Duration)]) -> Vec<(u64, u64)> {
        picked.iter().map(|(frame, shown)| (frame.at.as_millis() as u64, shown.as_millis() as u64)).collect()
    }

    #[test]
    fn the_encoding_follows_ffmpeg() {
        let ffmpeg = Some(Path::new("/opt/ffmpeg"));
        assert_eq!(Video::Auto.encoding(ffmpeg), Ok(Encoding::Mp4));
        assert_eq!(Video::Auto.encoding(None), Ok(Encoding::Gif));
        assert_eq!(Video::Gif.encoding(ffmpeg), Ok(Encoding::Gif));
        assert!(Video::Mp4.encoding(None).unwrap_err().contains("ffmpeg"));
    }

    #[test]
    fn a_recording_is_the_frames_from_its_start_to_its_stop() {
        let all = frames(&[0, 100, 200, 300, 400]);
        let picked = pick(&all, Duration::from_millis(150), Duration::from_millis(320)).unwrap();
        // The frame on screen at the start shows from the start.
        assert_eq!(shown(&picked), [(100, 50), (200, 100), (300, 100)]);
        let picked = pick(&all, Duration::ZERO, Duration::from_millis(400)).unwrap();
        assert_eq!(shown(&picked).last(), Some(&(400, 100)));
        assert!(pick(&[], Duration::ZERO, Duration::from_secs(1)).is_none());
    }

    #[test]
    fn a_recording_before_any_frame_takes_the_first() {
        let all = frames(&[60, 160]);
        let picked = pick(&all, Duration::ZERO, Duration::from_millis(100)).unwrap();
        assert_eq!(shown(&picked)[0].0, 60);
    }

    #[test]
    fn frames_are_grabbed_while_recording_and_saved_as_a_gif() {
        let fake = Fake::start(|_| Reply {
            body: png(20, 10, 200),
            headers: vec![("Slate-Scale".into(), "2".into())],
            ..Reply::default()
        });
        let out = tempfile::tempdir().unwrap();
        let mut recorder = Recorder::new(Client::new(fake.port, "t"), None);
        recorder.start("all", out.path().join("all.gif"), Encoding::Gif).unwrap();
        std::thread::sleep(Duration::from_millis(250));
        recorder.stop("all");
        assert!(recorder.start("mp4", out.path().join("x.mp4"), Encoding::Mp4).is_err(), "no ffmpeg");
        let saved = recorder.finish();
        assert_eq!(saved.len(), 1);
        let path = saved[0].1.clone().unwrap();
        let decoder =
            image::codecs::gif::GifDecoder::new(std::io::BufReader::new(std::fs::File::open(&path).unwrap())).unwrap();
        let frames = image::AnimationDecoder::into_frames(decoder).collect_frames().unwrap();
        assert!(frames.len() >= 2, "{} frames", frames.len());
        assert_eq!(frames[0].buffer().dimensions(), (10, 5), "in points");
    }

    #[test]
    fn a_recording_with_no_frames_says_why() {
        let fake = Fake::start(|_| Reply::error(501, "unsupported", "no render"));
        let out = tempfile::tempdir().unwrap();
        let mut recorder = Recorder::new(Client::new(fake.port, "t"), None);
        recorder.start("all", out.path().join("all.gif"), Encoding::Gif).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let saved = recorder.finish();
        let problem = saved[0].1.clone().unwrap_err();
        assert!(problem.starts_with("no frames: no render"), "{problem}");
    }

    #[test]
    fn an_mp4_is_made_with_ffmpeg_when_it_is_there() {
        let Some(ffmpeg) = ffmpeg() else {
            eprintln!("no ffmpeg on the PATH; skipped");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mut frames = Vec::new();
        for (index, shade) in [10u8, 120, 240].into_iter().enumerate() {
            let path = dir.path().join(format!("f{index}.png"));
            std::fs::write(&path, png(33, 21, shade)).unwrap();
            frames.push((Frame { at: Duration::ZERO, path, scale: 1. }, Duration::from_millis(100)));
        }
        let out = dir.path().join("it's.mp4");
        mp4(&ffmpeg, &frames, &dir.path().join("list.txt"), &out).unwrap();
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(&bytes[4..8], b"ftyp");
    }
}
