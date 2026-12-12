use gpui::{
    App, Application, Bounds, Context, FocusHandle, KeyDownEvent, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, rgb, size,
};
use std::{net::SocketAddr, path::PathBuf, sync::mpsc, thread, time::Instant};
use torflix_player::{Action, Edge, Snapshot, Source, play, shortcut};
use torflix_torrent::{Cache, Engine};

#[cfg(target_os = "macos")]
mod mac;

struct Panel {
    focus: FocusHandle,
    actions: mpsc::Sender<Action>,
    state: Snapshot,
}

impl Panel {
    fn send(&self, action: Action) {
        let _ = self.actions.send(action);
    }

    fn button(
        &self,
        label: &str,
        action: Action,
        active: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
            .id(gpui::SharedString::from(format!("{action:?}")))
            .rounded_md()
            .px_3()
            .py_2()
            .cursor_pointer()
            .bg(rgb(if active { 0xff602d } else { 0x282837 }))
            .text_color(rgb(if active { 0x100e17 } else { 0xf4f3ff }))
            .hover(|s| s.bg(rgb(0xd7471a)).text_color(rgb(0xffffff)))
            .on_click(cx.listener(move |this, _, _, _| this.send(action)))
            .child(label.to_owned())
    }
}

fn row() -> gpui::Div {
    div().flex().items_center().gap_2()
}

fn label(text: &str) -> gpui::Div {
    div().text_color(rgb(0xb2b1c6)).child(text.to_owned())
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = &self.state;
        let f = s.framing;
        let button = |name, action| self.button(name, action, false, cx);
        let mut edges = row();
        for (edge, value) in [Edge::Left, Edge::Top, Edge::Right, Edge::Bottom]
            .into_iter()
            .zip(f.edges)
        {
            edges = edges.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(label(&format!("{edge:?}   {value} px")))
                    .child(
                        row()
                            .child(button("−", Action::Crop(edge, -4)))
                            .child(button("+", Action::Crop(edge, 4))),
                    ),
            );
        }
        div()
            .size_full()
            .bg(rgb(0x100f1c))
            .text_color(rgb(0xf6f5ff))
            .text_sm()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, _| {
                if let Some(action) = shortcut(&event.keystroke.key) {
                    this.send(action);
                }
            }))
            .child(
                div()
                    .id("controls")
                    .size_full()
                    .overflow_y_scroll()
                    .p_5()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        row()
                            .justify_between()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(rgb(0xff6738))
                                    .child("Torflix"),
                            )
                            .child(label(&s.position)),
                    )
                    .child(
                        row()
                            .child(self.button(
                                if s.paused { "Play" } else { "Pause" },
                                Action::Pause,
                                true,
                                cx,
                            ))
                            .child(button("−10 s", Action::Seek(-10)))
                            .child(button("+10 s", Action::Seek(10)))
                            .child(button("Fullscreen", Action::Fullscreen))
                            .child(button("Stop", Action::Quit)),
                    )
                    .child(div().h_px().bg(rgb(0x333142)))
                    .child(
                        row()
                            .justify_between()
                            .child("Framing")
                            .child(label("Crop in source pixels")),
                    )
                    .child(
                        row()
                            .child(self.button("Fit", Action::Fit, !f.fill, cx))
                            .child(self.button("Fill", Action::Fill, f.fill, cx))
                            .child(button("Crop 276 px bars", Action::Bars))
                            .child(button("Reset", Action::Reset)),
                    )
                    .child(edges.justify_between())
                    .child(
                        row()
                            .child(label(&format!("Zoom  {:.2}×", f.scale())))
                            .child(button("−", Action::Zoom(-1)))
                            .child(button("+", Action::Zoom(1)))
                            .child(label("Pan"))
                            .child(button("←", Action::Pan(-1, 0)))
                            .child(button("↑", Action::Pan(0, -1)))
                            .child(button("↓", Action::Pan(0, 1)))
                            .child(button("→", Action::Pan(1, 0))),
                    )
                    .child(
                        row()
                            .child(label(&format!("Subtitle lift   {}%", f.subtitle_lift)))
                            .child(button("Up", Action::Subtitle(5)))
                            .child(button("Down", Action::Subtitle(-5))),
                    )
                    .child(div().h_px().bg(rgb(0x333142)))
                    .child(s.transfer.clone())
                    .child(row().child(label("Source")).child(s.source.clone()))
                    .child(row().child(label("Renderer")).child(s.renderer.clone()))
                    .child(s.timing.clone())
                    .child(s.mapping)
                    .child(label(&s.display))
                    .child(div().text_color(rgb(0xff956b)).child(s.notice.clone())),
            )
    }
}

const USAGE: &str = "Usage: torflix-desktop <local.mkv|local.mp4|file.torrent|magnet:...> \
                     [--peer ADDR]... [--cache DIR] [--cache-limit MIB]";

struct Args {
    input: String,
    peers: Vec<SocketAddr>,
    cache: PathBuf,
    limit: u64,
}

fn args() -> Result<Args, String> {
    let mut args = std::env::args().skip(1);
    let mut input = None;
    let mut peers = Vec::new();
    let mut cache = torflix_torrent::default_folder();
    let mut limit = 1024;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--peer" => peers.push(
                args.next()
                    .and_then(|a| a.parse().ok())
                    .ok_or("--peer takes an IP address and port")?,
            ),
            "--cache" => cache = args.next().ok_or("--cache takes a folder")?.into(),
            "--cache-limit" => {
                limit = args
                    .next()
                    .and_then(|a| a.parse().ok())
                    .ok_or("--cache-limit takes a size in MiB")?
            }
            _ if input.is_none() => input = Some(arg),
            _ => return Err(format!("Unexpected argument {arg}")),
        }
    }
    Ok(Args {
        input: input.ok_or("Choose a file, torrent or magnet link")?,
        peers,
        cache,
        limit,
    })
}

fn is_torrent(input: &str) -> bool {
    input.starts_with("magnet:") || input.to_ascii_lowercase().ends_with(".torrent")
}

/// The engine must outlive the player, which owns the stream until it closes.
fn open(args: &Args) -> Result<(Source, Option<(Engine, Cache)>), String> {
    if !is_torrent(&args.input) {
        let path = std::path::Path::new(&args.input);
        if !path.is_file() {
            return Err("Cannot find a regular media file".into());
        }
        return Ok((Source::file(path).map_err(|e| e.to_string())?, None));
    }
    let error = |e: anyhow::Error| format!("{e:#}");
    // Trims what earlier sessions left, including after a crash.
    let target = args
        .limit
        .checked_mul(1 << 20)
        .ok_or("--cache-limit is too large")?;
    let cache = Cache::open(&args.cache, target).map_err(|e| e.to_string())?;
    let engine = Engine::new(&args.cache, None, None).map_err(error)?;
    let stream = engine
        .open(&args.input, args.peers.clone(), &cache)
        .map_err(error)?;
    let source = Source {
        name: stream.name.clone(),
        size: stream.size,
        status: Box::new(stream.status()),
        interrupt: Box::new(stream.interrupt()),
        reader: Box::new(stream.into_reader()),
    };
    Ok((source, Some((engine, cache))))
}

fn main() {
    let args = args().unwrap_or_else(|error| {
        eprintln!("{error}\n{USAGE}");
        std::process::exit(2);
    });
    let started = Instant::now();
    Application::new().run(move |cx: &mut App| {
        let mut bounds = Bounds::centered(None, size(px(480.), px(620.)), cx);
        bounds.origin.x *= 0.1;
        let (actions, receive) = mpsc::channel();
        let (send, updates) = async_channel::bounded::<Snapshot>(2);
        let stop = actions.clone();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(460.), px(380.))),
                ..Default::default()
            },
            move |window, cx| {
                window.set_window_title("Torflix • Controls");
                // Keep the event loop alive through native surface teardown.
                // The update channel closes after the worker drops libmpv.
                window.on_window_should_close(cx, move |_, _| stop.send(Action::Quit).is_err());
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    focus.focus(window);
                    cx.spawn(async move |this, cx| {
                        while let Ok(state) = updates.recv().await {
                            #[cfg(target_os = "macos")]
                            let state = Snapshot {
                                display: mac::display()
                                    .unwrap_or_else(|| "Metal output unknown".into()),
                                ..state
                            };
                            println!(
                                "{:.1} | {} | {} | {} | {} | {} | {:?} {} | {} | {}",
                                started.elapsed().as_secs_f64(),
                                state.position,
                                state.transfer,
                                state.source,
                                state.renderer,
                                state.timing,
                                state.framing,
                                state.notice,
                                state.mapping,
                                state.display.replace('\n', "  ")
                            );
                            let _ = this.update(cx, |panel: &mut Panel, cx| {
                                panel.state = state;
                                cx.notify();
                            });
                        }
                        let _ = cx.update(|cx| cx.quit());
                    })
                    .detach();
                    Panel {
                        actions,
                        focus,
                        state: Snapshot::default(),
                    }
                })
            },
        )
        .expect("open controls");
        cx.activate(false);
        thread::spawn(move || {
            if is_torrent(&args.input) {
                let _ = send.try_send(Snapshot {
                    notice: "Opening the torrent and checking cached pieces".into(),
                    ..Default::default()
                });
            }
            let result = open(&args).and_then(|(source, engine)| {
                let result = play(source, receive, |state| {
                    let _ = send.try_send(state);
                });
                if let Some((engine, cache)) = engine {
                    // Release the entry, then return idle usage to the target.
                    drop(engine);
                    match cache.trim() {
                        Ok(kept) => println!("Cache trimmed to {} MiB", kept >> 20),
                        Err(e) => eprintln!("Cache trim failed: {e}"),
                    }
                }
                result
            });
            if let Err(error) = result {
                eprintln!("Playback failed: {error}");
                // The playback handle has already been destroyed. Signal failure
                // to callers even on platforms where the app event loop never returns.
                std::process::exit(1);
            }
        });
    });
}
