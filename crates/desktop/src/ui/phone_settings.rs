//! Settings › Phones: this computer finds, torrents and sends films to the
//! phones paired with it. A phone pairs by scanning the picture shown here,
//! once. The work itself is in `torflix_app::phones`.

use std::rc::Rc;
use std::sync::mpsc;

use gpui::{Context, KeyDownEvent, Role, SharedString, Window, div, prelude::*, px, rgb, size};
use qrcodegen::{QrCode, QrCodeEcc};
use torflix_app::films::Join;
use torflix_app::phones::{self, News, RELAY, Start};
use torflix_companion::{Phone, Server};
use torflix_core::ProfileId;
use torflix_core::settings::{PairedPhone, PhoneReach};
use torflix_sync_client::{Client, Error};

use crate::sync::{Command, credential_name};
use crate::ui::card::MUTED;
use crate::ui::field::{Field, Outcome};
use crate::ui::home::Shell;
use crate::ui::settings::{Category, chip, choices, label, note, section, setting};
use crate::ui::style::tab_button_style as button_style;
use crate::ui::sync_settings::DEFAULT_SERVER;

/// While the page shows which phones are connected, it looks this often.
const LOOK: std::time::Duration = std::time::Duration::from_secs(2);
/// The side of the picture a phone scans, with its white edge.
const PICTURE: f32 = 280.;
/// White modules around the code, as its standard asks.
const EDGE: i32 = 4;

pub struct PhonePanel {
    pub(crate) server: Option<Server>,
    starting: bool,
    /// Counts the starts, so that a late one never replaces a newer.
    starts: u64,
    pub(crate) problem: Option<SharedString>,
    /// An invitation, while it is shown.
    pub(crate) code: Option<Code>,
    pub(crate) status: SharedString,
    pub relay: Field,
    pub token: Field,
    token_saved: bool,
    looking: bool,
}

pub(crate) struct Code {
    pub text: String,
    picture: Option<Rc<QrCode>>,
}

impl Code {
    pub fn new(text: String) -> Self {
        // Capitals make a much smaller picture, and the code reads the same.
        let picture = QrCode::encode_text(&text.to_uppercase(), QrCodeEcc::Low);
        Self {
            text,
            picture: picture.ok().map(Rc::new),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PhoneField {
    Relay,
    Token,
}

impl PhonePanel {
    pub fn new(cx: &mut gpui::App) -> Self {
        Self {
            server: None,
            starting: false,
            starts: 0,
            problem: None,
            code: None,
            status: SharedString::default(),
            relay: Field::new(cx.focus_handle(), 200, false),
            token: Field::new(cx.focus_handle(), 200, true),
            token_saved: false,
            looking: false,
        }
    }

    pub(crate) fn field(&mut self, which: PhoneField) -> &mut Field {
        match which {
            PhoneField::Relay => &mut self.relay,
            PhoneField::Token => &mut self.token,
        }
    }

    /// Take the server out, for whoever ends it. That takes a moment.
    pub(crate) fn take(&mut self) -> Option<Server> {
        self.starts += 1;
        self.starting = false;
        self.code = None;
        self.server.take()
    }
}

/// Ends a server away from the window's thread: it says goodbye to phones.
fn end(server: Option<Server>) {
    if let Some(server) = server {
        std::thread::spawn(move || drop(server));
    }
}

/// How the server does, for the line under its switch.
fn state(reach: PhoneReach, anywhere: bool) -> &'static str {
    match (reach, anywhere) {
        (PhoneReach::Nearby, _) => "On, for phones on the same network",
        (_, true) => "On, for phones anywhere",
        (PhoneReach::OwnRelay, false) => {
            "On, for phones on the same network. Your relay does not answer, or refuses the token."
        }
        (PhoneReach::Anywhere, false) => {
            "On, for phones on the same network. No relay answers yet."
        }
    }
}

fn paint(code: &QrCode, bounds: gpui::Bounds<gpui::Pixels>, window: &mut Window) {
    window.paint_quad(gpui::fill(bounds, rgb(0xffffff)));
    let modules = code.size() + 2 * EDGE;
    let side = bounds.size.width / modules as f32;
    let at = |module: i32| side * (module + EDGE) as f32;
    for y in 0..code.size() {
        let mut x = 0;
        while x < code.size() {
            let from = x;
            while code.get_module(x, y) {
                x += 1;
            }
            if x > from {
                // Rows overlap a little: no white line between them.
                let place = bounds.origin + gpui::point(at(from), at(y));
                let run = size(side * (x - from) as f32, side * 1.04);
                window.paint_quad(gpui::fill(gpui::Bounds::new(place, run), rgb(0x000000)));
            }
            x += 1;
        }
    }
}

impl Shell {
    /// Serve phones if the viewer turned that on, with the settings as they
    /// are now. What served before stops first.
    pub(crate) fn serve_phones(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = &mut self.settings_page.phones;
        let before = panel.take();
        panel.problem = None;
        panel.token_saved = self.credentials.has(RELAY);
        if panel.relay.text.is_empty() {
            panel.relay.text = self.device.phones.relay.clone();
        }
        let Some(live) = self.live.clone().filter(|_| self.device.phones.on) else {
            end(before);
            cx.notify();
            return;
        };
        let reach = match phones::reach(&self.device.phones, &self.credentials) {
            Ok(reach) => reach,
            Err(why) => {
                end(before);
                self.settings_page.phones.problem = Some(why.into());
                cx.notify();
                return;
            }
        };
        let start = Start {
            key: phones::key(&mut self.credentials),
            reach,
            phones: self.device.phones.clone(),
            store: self.store.clone(),
            live,
            config: self.config.clone(),
            background: self.background.clone(),
        };
        let panel = &mut self.settings_page.phones;
        panel.starting = true;
        let turn = panel.starts;
        let (send, started) = async_channel::bounded(1);
        std::thread::spawn(move || {
            drop(before);
            let _ = send.send_blocking(phones::start(start));
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(started) = started.recv().await else {
                return;
            };
            let news = this.update_in(cx, |shell, window, cx| {
                let panel = &mut shell.settings_page.phones;
                if panel.starts != turn {
                    std::thread::spawn(move || drop(started));
                    return None;
                }
                panel.starting = false;
                cx.notify();
                match started {
                    Ok((server, news)) => {
                        let port = server.port();
                        panel.server = Some(server);
                        shell.change_device(|d| d.phones.port = port, window, cx);
                        Some(news)
                    }
                    Err(why) => {
                        log::warn!("Cannot serve phones: {why}");
                        panel.problem = Some(why.into());
                        None
                    }
                }
            });
            let Ok(Some(news)) = news else {
                return;
            };
            while let Ok(news) = news.recv().await {
                let handled =
                    this.update_in(cx, |shell, window, cx| shell.phone_news(news, window, cx));
                if handled.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn phone_news(&mut self, news: News, window: &mut Window, cx: &mut Context<Self>) {
        match news {
            News::Paired(Phone { id, name }) => {
                self.settings_page.phones.code = None;
                self.settings_page.phones.status = format!("{name} is paired").into();
                let paired = PairedPhone { id, name };
                self.change_device(
                    |d| {
                        d.phones.paired.retain(|phone| phone.id != paired.id);
                        d.phones.paired.push(paired);
                    },
                    window,
                    cx,
                );
                cx.notify();
            }
            News::Join { profile, answer } => {
                self.invite_phone_to_sync(ProfileId(profile), answer, window, cx)
            }
        }
    }

    /// Get a phone the code to join a profile's watch sync, which is turned
    /// on if it was off.
    fn invite_phone_to_sync(
        &mut self,
        profile: ProfileId,
        answer: mpsc::Sender<Result<Join, String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let link = self.store.run(move |r| r.sync_link(profile));
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let link = match link.await {
                Ok(link) => link,
                Err(e) => {
                    let _ = answer.send(Err(format!("{e:#}")));
                    return;
                }
            };
            let known = link.as_ref().map(|link| (link.space.clone(), link.device));
            let credential = known.and_then(|(space, device)| {
                let name = credential_name(&space, device);
                this.update(cx, |shell, _| shell.credentials.get(&name))
                    .ok()
                    .flatten()
            });
            let (send, done) = async_channel::bounded(1);
            std::thread::spawn(move || {
                let server = link
                    .as_ref()
                    .map_or(DEFAULT_SERVER.to_owned(), |link| link.server.clone());
                let mut new = None;
                let invite = || -> Result<Join, Error> {
                    let credential = match (credential, &link) {
                        (Some(credential), _) => credential,
                        (None, Some(_)) => {
                            let why = "This computer's sync key is missing. Turn sync off and on.";
                            return Err(Error::Local(why.into()));
                        }
                        (None, None) => {
                            let client = Client::new(&server, None)?;
                            let paired = client.new_space(&phones::computer_name())?;
                            let (at, space) = (server.clone(), paired.space.clone());
                            let device = paired.device;
                            store
                                .run_blocking(move |r| r.link_sync(profile, &at, &space, device))
                                .map_err(|e| Error::Local(format!("{e:#}")))?;
                            let credential = paired.credential.clone();
                            new = Some(paired);
                            credential
                        }
                    };
                    let code = Client::new(&server, Some(credential))?.invite()?.code;
                    let name = store
                        .run_blocking(|r| r.profiles())
                        .map_err(|e| Error::Local(format!("{e:#}")))?
                        .into_iter()
                        .find(|p| p.id == profile)
                        .map(|p| p.name)
                        .unwrap_or_default();
                    Ok(Join {
                        server: server.clone(),
                        code,
                        name,
                    })
                };
                let joined = invite().map_err(|e| e.to_string());
                let _ = answer.send(joined);
                let _ = send.send_blocking(new);
            });
            if let Ok(Some(paired)) = done.recv().await {
                let _ = this.update_in(cx, |shell, window, cx| {
                    let name = credential_name(&paired.space, paired.device);
                    shell.credentials.set(&name, &paired.credential);
                    shell.sync_command(Command::Credential(profile, Some(paired.credential)));
                    shell.sync_command(Command::Now(profile));
                    if shell.active_profile() == Some(profile) {
                        shell.reload_sync(window, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn turn_phones(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_page.phones.status = SharedString::default();
        self.change_device(|d| d.phones.on = on, window, cx);
        self.serve_phones(window, cx);
    }

    fn reach_phones(&mut self, reach: PhoneReach, window: &mut Window, cx: &mut Context<Self>) {
        self.change_device(|d| d.phones.reach = reach, window, cx);
        self.settings_page.phones.status = SharedString::default();
        if reach == PhoneReach::OwnRelay && self.device.phones.relay.is_empty() {
            // Its address is asked for first.
            self.settings_page.phones.relay.focus.focus(window, cx);
            let before = self.settings_page.phones.take();
            end(before);
            cx.notify();
            return;
        }
        self.serve_phones(window, cx);
        if !self.device.phones.paired.is_empty() {
            self.settings_page.phones.status = PAIR_AGAIN.into();
        }
    }

    fn save_relay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = &mut self.settings_page.phones;
        let relay = panel.relay.text.trim().to_owned();
        let token = std::mem::take(&mut panel.token.text);
        if let Err(why) = torflix_companion::Reach::relay(&relay, None) {
            panel.token.text = token;
            panel.problem = Some(why.into());
            cx.notify();
            return;
        }
        if !token.trim().is_empty() {
            self.credentials.set(RELAY, token.trim());
        } else if relay != self.device.phones.relay
            && let Err(e) = self.credentials.delete(RELAY)
        {
            // The token of one relay is nobody else's business.
            self.settings_page.phones.problem =
                Some(format!("The old relay's token could not be removed: {e}").into());
            cx.notify();
            return;
        }
        self.change_device(|d| d.phones.relay = relay, window, cx);
        self.reach_phones(PhoneReach::OwnRelay, window, cx);
    }

    fn invite_phone(&mut self, cx: &mut Context<Self>) {
        let panel = &mut self.settings_page.phones;
        if let Some(server) = &panel.server {
            panel.code = Some(Code::new(server.invite().to_string()));
            panel.status = SharedString::default();
        }
        cx.notify();
    }

    fn forget_phone(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(server) = &self.settings_page.phones.server {
            server.forget(id);
        }
        self.settings_page.phones.status = "Removed. That phone gets nothing from here.".into();
        self.change_device(|d| d.phones.paired.retain(|p| p.id != id), window, cx);
        if self.settings_page.phones.starting {
            // That one still knows the phone.
            self.serve_phones(window, cx);
        }
    }

    pub(crate) fn phone_typed(
        &mut self,
        which: PhoneField,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_page.phones.field(which).defers(event) {
            self.deferred = true;
            return;
        }
        cx.stop_propagation();
        match self.settings_page.phones.field(which).key(event, cx) {
            Outcome::Submit => match which {
                PhoneField::Relay => self.settings_page.phones.token.focus.focus(window, cx),
                PhoneField::Token => self.save_relay(window, cx),
            },
            Outcome::Cancel => self.settings_page.focus.focus(window, cx),
            Outcome::Changed => self.settings_page.phones.problem = None,
            Outcome::Ignored => {}
        }
        cx.notify();
    }

    /// Look again soon at who is connected, for as long as the page shows it.
    fn look_at_phones(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = &mut self.settings_page.phones;
        if cfg!(test) || panel.looking || (panel.server.is_none() && !panel.starting) {
            return;
        }
        panel.looking = true;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(LOOK).await;
            let _ = this.update(cx, |shell, cx| {
                shell.settings_page.phones.looking = false;
                if shell.page == crate::ui::home::Page::Settings
                    && shell.settings_page.category == Category::Phones
                {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn phones_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        self.look_at_phones(window, cx);
        let phones = self.device.phones.clone();
        let panel = &self.settings_page.phones;
        let button = |id: &'static str, text: &'static str, main: bool| {
            button_style(main)
                .debug_selector(move || id.to_string())
                .id(id)
                .role(Role::Button)
                .aria_label(text)
                .child(text)
        };
        let said: SharedString = match &panel.server {
            _ if panel.starting => "Starting…".into(),
            Some(server) => state(phones.reach, server.is_anywhere()).into(),
            None => SharedString::default(),
        };
        let said = match (panel.status.is_empty(), said.is_empty()) {
            (true, _) => said,
            (false, true) => panel.status.clone(),
            (false, false) => format!("{}. {said}", panel.status.trim_end_matches('.')).into(),
        };
        let mut part = section("Phones")
            .child(note(
                "phones-note",
                "Watch on your iPhone through this computer. It searches your sources, downloads \
                 the film and sends it to the phone, which only plays it. Torflix has to be running \
                 here, in the tray or with a window, and the computer awake: it stays awake while a \
                 phone plays.",
            ))
            .child(note(
                "phones-gets-note",
                "A paired phone gets this computer's films, sources and keys, with your \
                 OpenSubtitles login, so that it can go on when the computer is off. It can watch \
                 as any profile here, which turns on watch sync for that profile. Removing the \
                 phone here ends what it gets from this computer. Remove it under Sync as well to \
                 end the shared history.",
            ))
            .child(
                choices().child(
                    chip(
                        "phones-on".into(),
                        "Send films to my phones".into(),
                        Role::CheckBox,
                        phones.on,
                    )
                    .on_click(
                        cx.listener(move |this, _, w, cx| this.turn_phones(!phones.on, w, cx)),
                    ),
                ),
            )
            .child(
                div()
                    .id("phones-status")
                    .debug_selector(|| "phones-status".into())
                    .role(Role::Status)
                    .aria_label(said.clone())
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(said),
            );
        if let Some(problem) = panel.problem.clone() {
            part = part.child(
                div()
                    .id("phones-problem")
                    .role(Role::Alert)
                    .aria_label(problem.clone())
                    .text_color(rgb(crate::ui::style::CAUTION))
                    .child(problem),
            );
        }
        if !phones.on {
            return part;
        }
        if let Some(code) = &panel.code {
            let picture = code.picture.clone();
            part = part
                .child(note(
                    "phones-code-note",
                    "In Torflix on the phone, choose Pair with a computer and point the camera at \
                     this picture, or copy the code to the phone and paste it. It works once, \
                     within 15 minutes. Do not show it to others: whoever uses it first is paired.",
                ))
                .children(picture.map(|picture| {
                    div()
                        .id("phones-picture")
                        .debug_selector(|| "phones-picture".into())
                        .role(Role::Image)
                        .aria_label("A code for the phone's camera")
                        .size(px(PICTURE))
                        .child(
                            gpui::canvas(
                                |_, _, _| {},
                                move |bounds, _, window, _| paint(&picture, bounds, window),
                            )
                            .size_full(),
                        )
                }))
                .child(
                    choices()
                        .child(
                            button("phones-copy", "Copy code", false).on_click(cx.listener(
                                |this, _, _, cx| {
                                    if let Some(code) = &this.settings_page.phones.code {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            code.text.clone(),
                                        ));
                                        this.settings_page.phones.status = "Code copied".into();
                                        cx.notify();
                                    }
                                },
                            )),
                        )
                        .child(button("phones-hide", "Cancel", false).on_click(cx.listener(
                            |this, _, _, cx| {
                                let panel = &mut this.settings_page.phones;
                                panel.code = None;
                                if let Some(server) = &panel.server {
                                    server.stop_inviting();
                                }
                                cx.notify();
                            },
                        ))),
                );
        } else if panel.server.is_some() {
            part = part.child(
                choices().child(
                    button("phones-add", "Add a phone", phones.paired.is_empty())
                        .on_click(cx.listener(|this, _, _, cx| this.invite_phone(cx))),
                ),
            );
        }
        if !phones.paired.is_empty() {
            let connected = panel.server.as_ref().map(Server::connected);
            let connected = connected.unwrap_or_default();
            let mut list = div().flex().flex_col().gap_2();
            for (i, phone) in phones.paired.iter().enumerate() {
                let now = match connected.contains(&phone.id) {
                    true => "connected",
                    false => "not connected",
                };
                let id = phone.id.clone();
                list = list.child(
                    choices()
                        .items_center()
                        .child(phone.name.clone())
                        .child(label(now))
                        .child(
                            button_style(false)
                                .id(SharedString::from(format!("phones-remove-{i}")))
                                .debug_selector(move || format!("phones-remove-{i}"))
                                .role(Role::Button)
                                .aria_label(SharedString::from(format!("Remove {}", phone.name)))
                                .child("Remove")
                                .on_click(
                                    cx.listener(move |this, _, w, cx| {
                                        this.forget_phone(&id, w, cx)
                                    }),
                                ),
                        ),
                );
            }
            let films = panel.server.as_ref().map(Server::films).unwrap_or_default();
            part = part
                .child(setting("Paired phones", list))
                .children((!films.is_empty()).then(|| {
                    let films = format!("Open on a phone: {}", films.join(", "));
                    label(films).debug_selector(|| "phones-films".into())
                }));
        }
        let mut reaches = choices();
        for (reach, id, name) in [
            (PhoneReach::Anywhere, "phones-anywhere", "Anywhere"),
            (PhoneReach::OwnRelay, "phones-own", "Anywhere, my own relay"),
            (PhoneReach::Nearby, "phones-nearby", "This network only"),
        ] {
            reaches = reaches.child(
                chip(
                    id.into(),
                    name.into(),
                    Role::RadioButton,
                    phones.reach == reach,
                )
                .on_click(cx.listener(move |this, _, w, cx| this.reach_phones(reach, w, cx))),
            );
        }
        let explained = match phones.reach {
            PhoneReach::Anywhere => {
                "The phone and this computer connect directly where they can, encrypted. Public \
                 relays of the iroh project help them find each other, and pass the film on, \
                 slowly, where no direct way is found. They see both network addresses, and \
                 nothing of what is sent."
            }
            PhoneReach::OwnRelay => {
                "The phone and this computer connect directly where they can, and through your \
                 relay where they cannot. Nobody else is involved. The phone gets the relay's \
                 address and token when it pairs."
            }
            PhoneReach::Nearby => {
                "No relay is involved. The phone finds this computer only where it can connect to \
                 it directly, which most routers allow on the same network alone."
            }
        };
        part = part
            .child(setting("From where", reaches))
            .child(note("phones-reach-note", explained));
        if phones.reach == PhoneReach::OwnRelay {
            let field = |which: PhoneField, id: &'static str, name: &str, hint: &str| {
                let field = match which {
                    PhoneField::Relay => &panel.relay,
                    PhoneField::Token => &panel.token,
                };
                field
                    .render(id, name, hint, window)
                    .debug_selector(move || id.to_string())
                    .on_key_down(cx.listener(move |this, event, window, cx| {
                        this.phone_typed(which, event, window, cx)
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.settings_page
                            .phones
                            .field(which)
                            .focus
                            .focus(window, cx);
                        cx.notify();
                    }))
            };
            let token = match panel.token_saved {
                true => "Saved. Paste another to replace it",
                false => "If it asks for one",
            };
            part = part
                .child(setting(
                    "Relay address",
                    field(
                        PhoneField::Relay,
                        "phones-relay",
                        "Relay address",
                        "https://relay.example.org:7843",
                    ),
                ))
                .child(setting(
                    "Relay token",
                    choices()
                        .child(field(
                            PhoneField::Token,
                            "phones-token",
                            "Relay token",
                            token,
                        ))
                        .child(
                            button("phones-save", "Save", true)
                                .on_click(cx.listener(|this, _, w, cx| this.save_relay(w, cx))),
                        ),
                ));
        }
        part
    }
}

/// A phone keeps the way it was given when it paired.
const PAIR_AGAIN: &str = "Phones paired before may have to pair again to find it from elsewhere";
