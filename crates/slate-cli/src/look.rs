//! The flags for a launch's time and look (`docs/time-and-look.md`).

use slate::look::{Key, Look};

/// `--time` and the rest, on each command that launches the app.
#[derive(Clone, Debug, Default, clap::Args)]
pub struct LookArgs {
    /// The time the app's clock shows, like 2026-03-14T09:26.
    #[arg(long, value_parser = |text: &str| Key::Time.read(text))]
    pub time: Option<String>,
    /// The app's time zone, like Europe/Berlin.
    #[arg(long, value_parser = |text: &str| Key::Zone.read(text))]
    pub zone: Option<String>,
    /// light or dark.
    #[arg(long, value_parser = |text: &str| Key::Appearance.read(text))]
    pub appearance: Option<String>,
    /// The accent colour, #rrggbb.
    #[arg(long, value_parser = |text: &str| Key::Accent.read(text))]
    pub accent: Option<String>,
    /// The text size, a scale from 0.5 to 3.
    #[arg(long, value_parser = |text: &str| Key::TextSize.read(text))]
    pub text_size: Option<String>,
    /// The language and region, like de-DE.
    #[arg(long, value_parser = |text: &str| Key::Locale.read(text))]
    pub locale: Option<String>,
}

impl LookArgs {
    /// What the flags set.
    pub fn look(&self) -> Look {
        let mut look = Look::default();
        let flags = [&self.time, &self.zone, &self.appearance, &self.accent, &self.text_size, &self.locale];
        for (key, value) in Key::ALL.into_iter().zip(flags) {
            if let Some(value) = value {
                // Checked as the command line was read.
                look.set(key, value).expect("a flag that was read");
            }
        }
        look
    }
}
