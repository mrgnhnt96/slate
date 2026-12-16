//! A tiny GPUI app wired up for Slate, used to prove it end to end:
//!
//! ```sh
//! cargo build -p slate --example hello --features render
//! cargo run -p slate-cli -- shoot --out /tmp/hello.png -- target/debug/examples/hello
//! cargo run -p slate-cli -- drive --steps crates/slate/examples/hello.steps.json --out /tmp/hello \
//!     -- target/debug/examples/hello
//! ```
//!
//! What it draws changes after the window opens (a "loaded" card appears and
//! a counter ticks five times), so a shot that shows them proves the hidden window kept
//! drawing. A fourth card is a view built during the first render after the
//! card loads, which loads 60 ms later itself, so it only shows loaded if
//! frames kept coming during the wait. The bottom half is there to be driven: a text field, a button
//! with a hover colour, and a list that takes focus and moves its selection
//! with `j` and `k`, bound only in the list's key context. `cmd-k` opens a
//! palette from anywhere. The status line says whether GPUI sees the window
//! as active and how many times the list heard it gained focus.
//!
//! Under the button are controls for the node actions
//! (`hello.actions.json` drives them): a pad that says what the pointer last
//! did to it (hovered, left, clicked, double or right clicked, held), a
//! volume slider (0 to 100 in tens, set by a click along it or by its
//! accessibility value), a fruit dropdown whose options open in a popup, a
//! chip to drag into one of two bins (each says so while the chip is over
//! it), a zone that lists files dropped on it, and a "Remember me" checkbox
//! that a click ticks and unticks.
//!
//! A "Pop out" button by the clock, and `cmd-n`, open a second window titled
//! "hello popout" the way an app opens a popout or a panel: with GPUI's
//! default options, which show it and give it the focus, and no Slate call.
//! Under Slate it opens hidden below the desktop all the same, and the app
//! never comes to the front (`scripts/prove.sh` watches for both).
//!
//! The cards, the text field, the button, the list and its rows, and those
//! controls are in the accessibility tree (each has an id, a role, a label and
//! an accessibility id), so a drive can wait for, press, focus and type into
//! them by name. Clicking a row selects it.
//!
//! Built with `HELLO_UNDRAWN_ROW=1` in the environment, row 3 is selected in
//! the tree but never drawn highlighted: a state a person can't see, for the
//! visible-state proof (`scripts/prove-visible.sh`) to show that a state
//! expect fails on it.
//!
//! Tab and shift-Tab move the focus through the controls in the order they
//! read, so `slate doctor accessibility` finds nothing on it. Launched with
//! `--break <check>`, it gets one of those checks wrong, so a proof can see
//! the check catch it (`hello.a11y.slate`):
//!
//! - `label`: the "Clicked" button has no label.
//! - `tab`: Tab never stops on the "Clicked" button.
//! - `order`: Tab reaches the "Clicked" button last, after the list.
//! - `contrast`: the "Blue" card's text is faint against it.
//! - `size`: the volume slider is 8 points tall, close under the pad.

use std::time::{Duration, Instant};

use gpui_kit::base::input::{Input, InputBase, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

actions!(hello, [TogglePalette, Next, Previous, FocusNext, FocusPrevious, OpenPopout]);

const ROWS: usize = 24;
/// Set at build time: row 3 then draws no highlight when it's selected.
const UNDRAWN_ROW: bool = option_env!("HELLO_UNDRAWN_ROW").is_some();
const TICKS: u32 = 5;
const FRUITS: [&str; 3] = ["Apple", "Pear", "Plum"];
/// How long a press on the pad lasts before it counts as held.
const HOLD: Duration = Duration::from_millis(500);

/// The accessibility check `--break` gets wrong, if any.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Break {
    Label,
    Tab,
    Order,
    Contrast,
    Size,
}

impl Break {
    /// The check after `--break` on the command line.
    fn from_args() -> Option<Self> {
        let args: Vec<String> = std::env::args().collect();
        let at = args.iter().position(|arg| arg == "--break")?;
        let name = args.get(at + 1).map(String::as_str);
        Some(match name {
            Some("label") => Break::Label,
            Some("tab") => Break::Tab,
            Some("order") => Break::Order,
            Some("contrast") => Break::Contrast,
            Some("size") => Break::Size,
            _ => panic!("--break takes label, tab, order, contrast or size, not {name:?}"),
        })
    }
}

/// What a drag of the chip carries.
#[derive(Clone, Copy)]
struct Chip;

/// What follows the pointer while the chip is dragged.
struct ChipGhost;

impl Render for ChipGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().px(px(8.)).py(px(4.)).rounded(px(6.)).bg(rgb(0x6a1b9a)).text_color(rgb(0xffffff)).child("Chip")
    }
}

struct Hello {
    loaded: bool,
    ticks: u32,
    clicks: u32,
    palette: bool,
    selected: usize,
    list_focus: FocusHandle,
    list_focus_events: u32,
    input: Entity<InputState>,
    /// What the pointer last did to the pad.
    pad: &'static str,
    pad_down: Option<Instant>,
    volume: f64,
    fruit: Option<&'static str>,
    fruits_open: bool,
    /// The bin the chip was dropped in.
    bin: Option<&'static str>,
    /// The bin the chip is being dragged over, while it is.
    over: Option<&'static str>,
    dropped: Vec<String>,
    /// Whether the "Remember me" checkbox is ticked.
    remember: bool,
    /// Built on the first render after loading, like a screen that makes its
    /// view lazily.
    lazy: Option<Entity<Lazy>>,
    broken: Option<Break>,
    /// The window's own focus, which it starts with, so keys like Tab reach
    /// the view before any control has the focus.
    focus: FocusHandle,
    /// Whether the window is dark, as of the last render.
    dark: bool,
    _subscriptions: Vec<Subscription>,
}

impl Hello {
    /// A text field's and the list's background.
    fn field(&self) -> u32 {
        if self.dark { 0x2b2823 } else { 0xffffff }
    }

    /// A text field's and the list's border, unfocused.
    fn line(&self) -> u32 {
        if self.dark { 0x5e584c } else { 0xbdb6a6 }
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            // So `wait for idle` waits for the load and the ticks.
            let _loading = slate::loading("the greeting and its ticks");
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let _ = this.update(cx, |this, cx| {
                this.loaded = true;
                cx.notify();
            });
            // Five ticks, done before the first step, so steps are all that
            // change the picture after that.
            for _ in 0..TICKS {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let ticked = this.update(cx, |this, cx| {
                    this.ticks += 1;
                    cx.notify();
                });
                if ticked.is_err() {
                    break;
                }
            }
        })
        .detach();
        let list_focus = cx.focus_handle().tab_stop(true);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Type here"));
        // Focus listeners only hear about focus in a window GPUI sees as active.
        let heard = cx.on_focus(&list_focus, window, |this: &mut Self, _, cx| {
            this.list_focus_events += 1;
            cx.notify();
        });
        Self {
            loaded: false,
            ticks: 0,
            clicks: 0,
            palette: false,
            selected: 0,
            list_focus,
            list_focus_events: 0,
            input,
            pad: "waiting",
            pad_down: None,
            volume: 50.,
            fruit: None,
            fruits_open: false,
            bin: None,
            over: None,
            dropped: Vec::new(),
            remember: false,
            lazy: None,
            broken: Break::from_args(),
            focus,
            dark: false,
            _subscriptions: vec![heard],
        }
    }

    fn list(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.list_focus.is_focused(window);
        div()
            .id("list")
            .role(Role::List)
            .aria_label("Rows")
            .accessibility_id("rows")
            .key_context("List")
            .track_focus(&self.list_focus)
            .on_action(cx.listener(|this, _: &Next, _, cx| {
                this.selected = (this.selected + 1).min(ROWS - 1);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Previous, _, cx| {
                this.selected = this.selected.saturating_sub(1);
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| window.focus(&this.list_focus, cx)))
            .flex_1()
            .h_full()
            .overflow_y_scroll()
            .rounded(px(8.))
            .border_2()
            .border_color(if focused { rgb(0x1565c0) } else { rgb(self.line()) })
            .bg(rgb(self.field()))
            .children((0..ROWS).map(|row| {
                let selected = row == self.selected;
                div()
                    .id(("row", row))
                    .role(Role::ListItem)
                    .aria_label(format!("Row {}", row + 1))
                    .accessibility_id(format!("row-{}", row + 1))
                    .aria_selected(selected)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = row;
                        cx.notify();
                    }))
                    .px(px(12.))
                    .py(px(4.))
                    .when(selected && !(UNDRAWN_ROW && row == 2), |row| row.bg(rgb(0x1565c0)).text_color(rgb(0xffffff)))
                    .child(format!("Row {}", row + 1))
            }))
    }

    /// The pad, the fruit dropdown, the volume slider, the chip, its bins,
    /// the file drop zone and the checkbox.
    fn controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pad = format!("Pad: {}", self.pad);
        let fruit = format!("Fruit: {}", self.fruit.unwrap_or("none"));
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .text_size(px(13.))
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .h(px(28.))
                    .child(
                        div()
                            .id("pad")
                            .role(Role::Button)
                            .aria_label(pad.clone())
                            .accessibility_id("pad")
                            .tab_index(0)
                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                this.pad = if *hovered { "hovered" } else { "left" };
                                cx.notify();
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, _| this.pad_down = Some(Instant::now())),
                            )
                            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                                let held = this.pad_down.take().is_some_and(|down| down.elapsed() >= HOLD);
                                this.pad = match event.click_count() {
                                    _ if held => "held",
                                    1 => "clicked",
                                    2 => "double clicked",
                                    _ => "triple clicked",
                                };
                                cx.notify();
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(|this, _, _, cx| {
                                    this.pad = "right clicked";
                                    cx.notify();
                                }),
                            )
                            .flex_1()
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .rounded(px(6.))
                            .bg(rgb(0x37474f))
                            .text_color(rgb(0xffffff))
                            .child(pad),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .child(
                                div()
                                    .id("fruit")
                                    .role(Role::ComboBox)
                                    .aria_label(fruit.clone())
                                    .aria_expanded(self.fruits_open)
                                    .accessibility_id("fruit")
                                    .tab_index(0)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.fruits_open = !this.fruits_open;
                                        cx.notify();
                                    }))
                                    .size_full()
                                    .px(px(8.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(rgb(self.line()))
                                    .bg(rgb(self.field()))
                                    .child(format!("{fruit} {}", if self.fruits_open { "▴" } else { "▾" })),
                            )
                            .when(self.fruits_open, |dropdown| dropdown.child(deferred(self.fruits(cx)))),
                    ),
            )
            .child(self.slider(cx))
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .h(px(28.))
                    .child(
                        div()
                            .id("chip")
                            .role(Role::Button)
                            .aria_label("Chip")
                            .accessibility_id("chip")
                            .tab_index(0)
                            .on_drag(Chip, |_, _, _, cx| cx.new(|_| ChipGhost))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .rounded(px(6.))
                            .bg(rgb(0x6a1b9a))
                            .text_color(rgb(0xffffff))
                            .child("Chip"),
                    )
                    .child(self.bin("bin-a", "Bin A", cx))
                    .child(self.bin("bin-b", "Bin B", cx))
                    .child({
                        let label = if self.dropped.is_empty() {
                            "Drop files here".to_owned()
                        } else {
                            format!("Dropped: {}", self.dropped.join(", "))
                        };
                        div()
                            .id("files")
                            .role(Role::Group)
                            .aria_label(label.clone())
                            .accessibility_id("files")
                            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                                this.dropped = paths
                                    .paths()
                                    .iter()
                                    .map(|path| path.file_name().unwrap_or_default().to_string_lossy().into_owned())
                                    .collect();
                                cx.notify();
                            }))
                            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(rgb(0xfff3c4)))
                            .flex_1()
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .rounded(px(6.))
                            .border_1()
                            .border_dashed()
                            .border_color(rgb(0x8d6e63))
                            .child(label)
                    }),
            )
            .child(self.checkbox(cx))
    }

    /// "Remember me": a checkbox, so a tree has a node that's checked or not.
    fn checkbox(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let on = self.remember;
        div()
            .id("remember")
            .role(Role::CheckBox)
            .aria_label("Remember me")
            .aria_toggled(if on { accesskit::Toggled::True } else { accesskit::Toggled::False })
            .accessibility_id("remember")
            .tab_index(0)
            .on_click(cx.listener(|this, _, _, cx| {
                this.remember = !this.remember;
                cx.notify();
            }))
            .h(px(28.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .size(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgb(0x8d6e63))
                    .bg(if on { rgb(0x1565c0) } else { rgb(self.field()) })
                    .text_color(rgb(0xffffff))
                    .text_size(px(12.))
                    .when(on, |tick| tick.child("✓")),
            )
            .child("Remember me")
    }

    /// The fruit options, in a popup under the dropdown.
    fn fruits(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("fruits")
            .role(Role::Menu)
            .aria_label("Fruits")
            .accessibility_id("fruits")
            .occlude()
            .absolute()
            .top(px(30.))
            .left_0()
            .right_0()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(self.line()))
            .bg(rgb(self.field()))
            .children(FRUITS.into_iter().map(|name| {
                div()
                    .id(name)
                    .role(Role::MenuItem)
                    .aria_label(name)
                    .accessibility_id(format!("fruit-{}", name.to_lowercase()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.fruit = Some(name);
                        this.fruits_open = false;
                        cx.notify();
                    }))
                    .px(px(8.))
                    .py(px(4.))
                    .hover(|item| item.bg(rgb(0xe3f2fd)))
                    .child(name)
            }))
    }

    /// The volume slider: eleven steps from 0 to 100, set by a click on one
    /// or by its accessibility value.
    fn slider(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let volume = self.volume;
        let hello = cx.entity().downgrade();
        div()
            .id("volume")
            .role(Role::Slider)
            .aria_label("Volume")
            .accessibility_id("volume")
            .tab_index(0)
            .aria_numeric_value(volume)
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(100.)
            .aria_numeric_value_step(10.)
            .on_a11y_action(
                AccessibleAction::SetValue,
                move |data: Option<&accesskit::ActionData>, _: &mut Window, cx: &mut App| {
                    let value = match data {
                        Some(accesskit::ActionData::NumericValue(value)) => Some(*value),
                        Some(accesskit::ActionData::Value(text)) => text.trim().parse().ok(),
                        _ => None,
                    };
                    if let Some(value) = value.filter(|value: &f64| value.is_finite()) {
                        let _ = hello.update(cx, |this, cx| {
                            this.volume = value.clamp(0., 100.);
                            cx.notify();
                        });
                    }
                },
            )
            .h(px(if self.broken == Some(Break::Size) { 8. } else { 20. }))
            .flex()
            .rounded(px(6.))
            .overflow_hidden()
            .bg(rgb(0xe0dccf))
            .children((0..=10_u8).map(|step| {
                let value = f64::from(step) * 10.;
                div()
                    .id(("volume-step", usize::from(step)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.volume = value;
                        cx.notify();
                    }))
                    .flex_1()
                    .h_full()
                    .when(value <= volume, |step| step.bg(rgb(0x1565c0)))
            }))
    }

    /// A bin the chip can be dragged into.
    fn bin(&self, id: &'static str, name: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        let holds = self.bin == Some(name);
        let label = if holds {
            format!("{name}: chip")
        } else if self.over == Some(name) && cx.has_active_drag() {
            format!("{name}: chip over it")
        } else {
            format!("{name}: empty")
        };
        div()
            .id(id)
            .role(Role::Group)
            .aria_label(label.clone())
            .accessibility_id(id)
            .on_drop(cx.listener(move |this, _: &Chip, _, cx| {
                this.bin = Some(name);
                this.over = None;
                cx.notify();
            }))
            .on_drag_move(cx.listener(move |this, event: &DragMoveEvent<Chip>, _, cx| {
                let inside = event.bounds.contains(&event.event.position);
                if inside != (this.over == Some(name)) {
                    this.over = if inside { Some(name) } else { this.over.filter(|over| *over != name) };
                    cx.notify();
                }
            }))
            .drag_over::<Chip>(|style, _, _, _| style.bg(rgb(0xe1bee7)))
            .flex_1()
            .px(px(8.))
            .flex()
            .items_center()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(self.line()))
            .when(holds, |bin| bin.bg(rgb(0xf3e5f5)))
            .child(label)
    }
}

/// A card in the accessibility tree as a label, found by `id`.
fn card(id: &'static str, color: u32, label: impl Into<SharedString>) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .role(Role::Label)
        .aria_label(label.clone())
        .accessibility_id(id)
        .flex_1()
        .h(px(56.))
        .rounded(px(12.))
        .bg(rgb(color))
        .p(px(12.))
        .text_color(rgb(0xffffff))
        .text_size(px(16.))
        .child(label)
}

/// A view built during `Hello::render` once the app has loaded, which then
/// loads 60 ms later, the way a screen builds its view lazily and then fetches
/// its data. It's built on the first frame drawn after 300 ms and only loads
/// if the hidden window keeps drawing frames after that one.
struct Lazy {
    loaded: bool,
}

impl Lazy {
    fn new(cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            let _loading = slate::loading("the lazy card");
            cx.background_executor().timer(Duration::from_millis(60)).await;
            let _ = this.update(cx, |this, cx| {
                this.loaded = true;
                cx.notify();
            });
        })
        .detach();
        Self { loaded: false }
    }
}

/// The lazy card's colour once it has loaded, which the tests look for.
const LAZY_LOADED: u32 = 0x00838f;

impl Render for Lazy {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if self.loaded { card("lazy", LAZY_LOADED, "Built in render") } else { card("lazy", 0x9e9e9e, "Building…") }
    }
}

impl Render for Hello {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Built on the first render after loading, as a screen the app opens
        // later builds its view lazily.
        let lazy = if self.loaded {
            self.lazy.get_or_insert_with(|| cx.new(Lazy::new)).clone().into_any_element()
        } else {
            card("lazy", 0x9e9e9e, "Not built yet").into_any_element()
        };
        let status = if self.loaded {
            card("status", 0x2e7d32, "Loaded after open")
        } else {
            card("status", 0x9e9e9e, "Loading…")
        };
        let active = if window.is_window_active() { "yes" } else { "no" };
        let message_focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        // The window's appearance, which Slate sets when the launch has one.
        self.dark = matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark);
        let look = cx.try_global::<Look>().cloned().unwrap_or_default();
        let words = Words::of(look.locale.as_deref());
        let title = if self.palette { "Palette open (cmd-k)" } else { words.title };
        let stamp = words.stamp(slate::clock::now());
        div()
            .key_context("Hello")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &TogglePalette, _, cx| {
                this.palette = !this.palette;
                cx.notify();
            }))
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .on_action(|_: &OpenPopout, _, cx| open_popout(cx))
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(24.))
            .pt(px(44.))
            .bg(rgb(if self.dark { 0x1f1d19 } else { 0xf5f1e8 }))
            .text_color(rgb(if self.dark { 0xf0ece2 } else { 0x1d1b16 }))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_size(rems(1.5))
                            .when(self.palette, |title| title.text_color(rgb(0x6a1b9a)))
                            .child(title),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                div()
                                    .id("popout")
                                    .role(Role::Button)
                                    .aria_label("Pop out")
                                    .accessibility_id("popout")
                                    .tab_index(0)
                                    .on_click(|_, _, cx| open_popout(cx))
                                    .h(px(28.))
                                    .px(px(10.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(6.))
                                    .bg(rgb(0x37474f))
                                    .text_color(rgb(0xffffff))
                                    .text_size(rems(0.875))
                                    .child("Pop out"),
                            )
                            .child(
                                // The time the app shows, from Slate's clock, so a
                                // shot of it holds when the test fixes the time.
                                div()
                                    .id("clock")
                                    .role(Role::Label)
                                    .aria_label(stamp.clone())
                                    .accessibility_id("clock")
                                    .text_size(rems(0.875))
                                    .child(stamp),
                            ),
                    ),
            )
            .child(div().text_size(rems(0.875)).child(format!(
                "Ticks while hidden: {} · Window active: {active} · List focus events: {}",
                self.ticks, self.list_focus_events
            )))
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(
                        card("blue", 0x1565c0, "Blue")
                            .when(self.broken == Some(Break::Contrast), |card| card.text_color(rgb(0x5c8ee0))),
                    )
                    .child(card("red", 0xc62828, "Red"))
                    .child(status)
                    .child(lazy),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .gap(px(12.))
                    .min_h(px(0.))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(
                                // The frame is the text field in the
                                // accessibility tree: InputBase gives it the
                                // TextInput role, and the label, id, focus and
                                // value make it one a step can find and type in.
                                // Its border turns blue with the focus, as the
                                // list's does: the blinking caret alone would
                                // leave a shot taken in its off phase looking
                                // unfocused.
                                InputBase::new("message")
                                    .accessibility_label("Message")
                                    .accessibility_id("message")
                                    .aria_value(self.input.read(cx).value())
                                    .track_focus(&self.input.read(cx).focus_handle(cx))
                                    .h(px(36.))
                                    .px(px(10.))
                                    .rounded(px(8.))
                                    .border_1()
                                    .border_color(if message_focused { rgb(0x1565c0) } else { rgb(self.line()) })
                                    .bg(rgb(self.field()))
                                    .child(Input::new(&self.input)),
                            )
                            .child(
                                div()
                                    .id("button")
                                    .role(Role::Button)
                                    .when(self.broken != Some(Break::Label), |button| {
                                        button.aria_label(format!("Clicked {} times", self.clicks))
                                    })
                                    .accessibility_id("clicker")
                                    .map(|button| match self.broken {
                                        Some(Break::Tab) => button,
                                        Some(Break::Order) => button.tab_index(1),
                                        _ => button.tab_index(0),
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.clicks += 1;
                                        cx.notify();
                                    }))
                                    .rounded(px(8.))
                                    .bg(rgb(look.accent.unwrap_or(0x2e7d32)))
                                    .hover(|button| button.bg(rgb(0xef6c00)))
                                    .px(px(16.))
                                    .py(px(10.))
                                    .text_color(rgb(0xffffff))
                                    .child(format!("Clicked {} times", self.clicks)),
                            )
                            .child(self.controls(cx)),
                    )
                    .child(self.list(window, cx)),
            )
    }
}

/// Opens a "hello popout" window as an app opens a second window: GPUI's
/// default options, which show it and give it the focus, without
/// `slate::window_options` or `slate::attach`.
fn open_popout(cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(360.), px(200.)), cx))),
        titlebar: Some(TitlebarOptions { title: Some("hello popout".into()), ..Default::default() }),
        ..Default::default()
    };
    if let Err(error) = cx.open_window(options, |_, cx| cx.new(|_| Popout)) {
        eprintln!("hello: couldn't open the popout: {error}");
    }
}

/// The popout's view: one card.
struct Popout;

impl Render for Popout {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p(px(24.)).bg(rgb(0xf5f1e8)).child(card("popped-out", 0x37474f, "Popped out"))
    }
}

/// What the launch's handlers set: the accent and the language.
#[derive(Clone, Default)]
struct Look {
    accent: Option<u32>,
    locale: Option<String>,
}

impl Global for Look {}

/// The words that change with the language: English, German and French,
/// and English for the rest.
struct Words {
    title: &'static str,
    days: [&'static str; 7],
    months: [&'static str; 12],
    /// The day, month and year, in the order and form the language writes
    /// them.
    date: fn(&str, i8, &str, i16) -> String,
}

impl Words {
    fn of(locale: Option<&str>) -> Self {
        match locale.and_then(|tag| tag.split('-').next()) {
            Some("de") => Words {
                title: "Slate hallo",
                days: ["Mo.", "Di.", "Mi.", "Do.", "Fr.", "Sa.", "So."],
                months: [
                    "Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sept.", "Okt.", "Nov.", "Dez.",
                ],
                date: |day, date, month, year| format!("{day}, {date}. {month} {year}"),
            },
            Some("fr") => Words {
                title: "Slate bonjour",
                days: ["lun.", "mar.", "mer.", "jeu.", "ven.", "sam.", "dim."],
                months: [
                    "janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc.",
                ],
                date: |day, date, month, year| format!("{day} {date} {month} {year}"),
            },
            _ => Words {
                title: "Slate hello",
                days: ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
                months: ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"],
                date: |day, date, month, year| format!("{day} {date} {month} {year}"),
            },
        }
    }

    /// The date and time of `now` in the app's time zone (`TZ`, which slate
    /// sets to the launch's zone): `Sat 14 Mar 2026, 09:26`.
    fn stamp(&self, now: std::time::SystemTime) -> String {
        let Ok(now) = jiff::Timestamp::try_from(now) else {
            return String::new();
        };
        let now = now.to_zoned(jiff::tz::TimeZone::system());
        let day = self.days[usize::from(now.weekday().to_monday_zero_offset().unsigned_abs())];
        let month = self.months[usize::from(now.month().unsigned_abs()) - 1];
        let date = (self.date)(day, now.day(), month, now.year());
        format!("{date}, {:02}:{:02}", now.hour(), now.minute())
    }
}

fn main() {
    slate::application().run(|cx| {
        gpui_kit::base::init(cx);
        // The look a test launches the app with: the accent colours the
        // button, the text size scales the text, and the locale picks the
        // words. Registered before `slate::attach`, which calls them.
        slate::look::on_accent(cx, |accent, _, cx| cx.default_global::<Look>().accent = Some(accent));
        slate::look::on_text_size(cx, |scale, window, _| window.set_rem_size(window.rem_size() * scale));
        slate::look::on_locale(cx, |locale, _, cx| cx.default_global::<Look>().locale = Some(locale.to_owned()));
        cx.bind_keys([
            KeyBinding::new("cmd-k", TogglePalette, None),
            KeyBinding::new("tab", FocusNext, None),
            KeyBinding::new("shift-tab", FocusPrevious, None),
            KeyBinding::new("j", Next, Some("List")),
            KeyBinding::new("k", Previous, Some("List")),
            KeyBinding::new("cmd-n", OpenPopout, None),
        ]);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(720.), px(480.)), cx))),
            titlebar: Some(TitlebarOptions {
                title: Some("Slate hello".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(16.), px(16.))),
            }),
            ..Default::default()
        };
        let options = slate::window_options(options, cx);
        cx.open_window(options, |window, cx| {
            slate::attach(window, cx);
            cx.new(|cx| Hello::new(window, cx))
        })
        .expect("open the window");
        slate::activate(cx);
    });
}
