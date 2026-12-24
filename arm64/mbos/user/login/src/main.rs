//! login: the desktop's login window (ADR-0027). The compositor starts it with a login
//! channel to the model service; a successful login (or the first account, on a journal
//! without persons) tells the compositor, which binds the person's apps, and the window
//! closes. The password never leaves this process except in the login request.
//!
//! The first account (or the administrator's first login on a disk from before) seals the
//! documents (ADR-0034): the window shows the recovery key and nothing is done until the
//! person says it is written down. With that key it also sets a new password.
//!
//! `login people` (a `model` app, the launcher's People): the accounts, adding a person
//! (administrators) and changing one's own password.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;

use mbos_client::model::Error as E;
use mbos_client::model::proto::{LoginReply, LoginRequest};
use mbos_client::{Client, Failure, Login};
use vibe_app::{Context, WindowOptions};
use vibe_ui::*;

vibe_rt::entry!(main);

const DOT: char = '\u{2022}';

#[derive(Clone)]
enum Msg {
    Password,
    Repeat,
    Submit,
    /// The recovery key is written down.
    Kept,
    /// Show the page that takes the recovery key.
    Lost,
    /// People: the new person's password, the old and the new own password.
    NewPassword,
    Old,
    Changed,
    Add,
    Change,
}

/// A password typed into a field that shows only dots.
// ponytail: an edit in the middle of the dots takes or adds characters at the end; a
// masked text field in vibe-ui when that matters.
#[derive(Default)]
struct Secret(String);

impl Secret {
    /// Takes what the field now holds (dots kept, other characters typed), shows dots again.
    fn update(&mut self, ui: &mut Ui<Msg>, field: WidgetId) {
        let shown = String::from(ui.text(field));
        let kept = shown.chars().filter(|c| *c == DOT).count();
        let mut s: String = self.0.chars().take(kept).collect();
        s.extend(shown.chars().filter(|c| *c != DOT));
        self.0 = s;
        let dots: String = core::iter::repeat_n(DOT, self.0.chars().count()).collect();
        if dots != shown {
            ui.set_text(field, &dots);
        }
    }

    fn clear(&mut self, ui: &mut Ui<Msg>, field: WidgetId) {
        self.0.clear();
        ui.set_text(field, "");
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    /// No account yet: this creates the first, the administrator.
    First,
    Login {
        locked: bool,
    },
    /// The recovery key and a new password.
    Lost,
}

struct LoginApp {
    login: Option<Login>,
    page: Page,
    body: WidgetId,
    /// The person's name, or the recovery key.
    name: WidgetId,
    password: WidgetId,
    repeat: WidgetId,
    status: WidgetId,
    secret: Secret,
    again: Secret,
}

impl LoginApp {
    fn new(ui: &mut Ui<Msg>, _cx: &Context<Msg>) -> LoginApp {
        let mut login = Login::from_startup();
        let state = login.as_mut().map(|l| l.call(&LoginRequest::State));
        let page = match state {
            Some(Ok(LoginReply::State {
                accounts: false, ..
            })) => Page::First,
            Some(Ok(LoginReply::State { locked, .. })) => Page::Login { locked },
            _ => Page::Login { locked: false },
        };
        let mut a = LoginApp {
            login,
            page,
            body: WidgetId::NONE,
            name: WidgetId::NONE,
            password: WidgetId::NONE,
            repeat: WidgetId::NONE,
            status: WidgetId::NONE,
            secret: Secret::default(),
            again: Secret::default(),
        };
        ui.build(|b| {
            b.column()
                .fill()
                .padding(24)
                .spacing(12)
                .bind(&mut a.body)
                .children(|_| {});
        });
        a.show(ui, page);
        if a.login.is_none() || !matches!(state, Some(Ok(LoginReply::State { .. }))) {
            ui.set_text(a.status, "The document service is not available.");
        }
        a
    }

    fn show(&mut self, ui: &mut Ui<Msg>, page: Page) {
        self.page = page;
        (self.secret, self.again) = (Secret::default(), Secret::default());
        let (title, hint, what, button) = match page {
            Page::First => (
                "Create the first account",
                "This person administers the computer and adds others.",
                "Name",
                "Create account",
            ),
            Page::Login { locked: true } => (
                "Log in",
                "The documents are locked until someone logs in.",
                "Name",
                "Log in",
            ),
            Page::Login { locked: false } => {
                ("Log in", "Your name and password.", "Name", "Log in")
            }
            Page::Lost => (
                "Use the recovery key",
                "Sets a new password for the administrator.",
                "Recovery key",
                "Set password",
            ),
        };
        let new = !matches!(page, Page::Login { .. });
        ui.rebuild(self.body, |b| {
            b.row().spacing(16).children(|b| {
                b.icon(Icon::User, 40).tone(Tone::Accent);
                b.column().spacing(2).fill().children(|b| {
                    b.title(title);
                    b.caption(hint).wrap();
                });
            });
            b.label(what).small().dim();
            b.text_field("").placeholder(what).bind(&mut self.name);
            b.label(if page == Page::Lost {
                "New password"
            } else {
                "Password"
            })
            .small()
            .dim();
            b.text_field("")
                .placeholder("At least 8 characters")
                .on_change(Msg::Password)
                .on_submit(Msg::Submit)
                .bind(&mut self.password);
            if new {
                b.label("Repeat the password").small().dim();
                b.text_field("")
                    .on_change(Msg::Repeat)
                    .on_submit(Msg::Submit)
                    .bind(&mut self.repeat);
            }
            b.label("").dim().wrap().bind(&mut self.status);
            b.spacer();
            b.row().spacing(8).children(|b| {
                if !new {
                    b.button("Password lost\u{2026}").on_click(Msg::Lost);
                }
                b.spacer().fill();
                b.button(button)
                    .primary()
                    .default_button()
                    .on_click(Msg::Submit);
            });
        });
        ui.focus(self.name);
    }

    /// The recovery key, once.
    fn show_key(&mut self, ui: &mut Ui<Msg>, key: &str, before: bool) {
        // Two lines of four groups.
        let (one, two) = key.split_at_checked(20).unwrap_or((key, ""));
        ui.rebuild(self.body, |b| {
            b.title("Write down the recovery key");
            b.heading(one).align(Align::Center);
            b.heading(two).align(Align::Center);
            b.label(
                "From now on your documents are encrypted on the disk (files in Home are not). If every password is lost, only this key opens them. It is shown this once.",
            )
            .wrap();
            if before {
                b.label("Backups made before are not encrypted: delete them from Backups in Home.")
                    .wrap();
            }
            b.label("Keep it on paper, away from this computer: who has it and the disk can read everything.")
                .dim()
                .wrap();
            b.label("").dim().wrap().bind(&mut self.status);
            b.spacer();
            b.row().spacing(8).children(|b| {
                b.spacer().fill();
                b.button("I have written it down")
                    .primary()
                    .on_click(Msg::Kept);
            });
        });
        vibe_rt::println!("login: recovery key shown");
    }

    fn submit(&mut self, ui: &mut Ui<Msg>) {
        let name = String::from(ui.text(self.name).trim());
        let password = core::mem::take(&mut self.secret.0);
        if !matches!(self.page, Page::Login { .. }) {
            let again = core::mem::take(&mut self.again.0);
            self.again.clear(ui, self.repeat);
            if password != again {
                self.secret.clear(ui, self.password);
                ui.set_text(self.status, "The two passwords differ.");
                return;
            }
        }
        self.secret.clear(ui, self.password);
        self.send(
            ui,
            match self.page {
                Page::First => LoginRequest::FirstAccount { name, password },
                Page::Login { .. } => LoginRequest::Login { name, password },
                Page::Lost => LoginRequest::Recover {
                    key: name,
                    password,
                },
            },
        );
    }

    fn send(&mut self, ui: &mut Ui<Msg>, req: LoginRequest) {
        let Some(l) = self.login.as_mut() else { return };
        ui.set_text(self.status, "Checking\u{2026}");
        let kept = req == LoginRequest::Kept;
        let text = match l.call(&req) {
            Ok(LoginReply::Ok) => return ui.close(),
            Ok(LoginReply::Recovery { key, before }) => return self.show_key(ui, &key, before),
            Ok(LoginReply::Refused { wait_s: 0 }) if self.page == Page::Lost => {
                String::from("Not the recovery key.")
            }
            Ok(LoginReply::Refused { wait_s: 0 }) => String::from("Wrong name or password."),
            Ok(LoginReply::Refused { wait_s }) => {
                format!("Too many attempts: try again in {wait_s} s.")
            }
            Ok(LoginReply::Unsealed) => String::from(
                "You are logged in, but there is no room to encrypt the documents: they stay readable to who has the disk. Delete large files in Home, then log in again.",
            ),
            Ok(_) | Err(_) if kept => {
                // Nothing was done, and the key shown opens nothing.
                self.show(ui, self.page);
                String::from("Nothing was encrypted or created: that key is not valid. Try again.")
            }
            Ok(LoginReply::Failed(E::Malformed)) if self.page == Page::Lost => {
                String::from("A password of 8 to 128 bytes.")
            }
            Ok(LoginReply::Failed(E::Malformed)) => {
                String::from("A name of 1 to 32 bytes, and a password of 8 to 128 bytes.")
            }
            Ok(LoginReply::Failed(E::Denied)) => String::from("An account already exists."),
            Ok(LoginReply::Failed(E::Unavailable)) => {
                String::from("The documents cannot be opened: see the system console.")
            }
            Ok(_) | Err(Failure::Service(_)) => String::from("The login was refused."),
            Err(_) => String::from("The document service did not answer."),
        };
        ui.set_text(self.status, &text);
    }
}

impl App for LoginApp {
    type Msg = Msg;
    fn update(&mut self, ui: &mut Ui<Msg>, msg: Msg) {
        match msg {
            Msg::Password => self.secret.update(ui, self.password),
            Msg::Repeat => self.again.update(ui, self.repeat),
            Msg::Submit => self.submit(ui),
            Msg::Kept => self.send(ui, LoginRequest::Kept),
            Msg::Lost => self.show(ui, Page::Lost),
            _ => {}
        }
    }
}

struct People {
    client: Option<Client>,
    list: WidgetId,
    name: WidgetId,
    password: WidgetId,
    old: WidgetId,
    new: WidgetId,
    status: WidgetId,
    secret: Secret,
    old_secret: Secret,
    new_secret: Secret,
}

fn failure(f: Failure) -> &'static str {
    match f {
        Failure::Service(E::Denied) => "Not allowed.",
        Failure::Service(E::Malformed) => {
            "A new name (1 to 32 bytes, not in use) and a password of 8 to 128 bytes."
        }
        Failure::Service(E::Exhausted) => "The document store is full.",
        _ => "The document service did not answer.",
    }
}

impl People {
    fn new(ui: &mut Ui<Msg>, _cx: &Context<Msg>) -> People {
        let mut p = People {
            client: Client::from_startup(),
            list: WidgetId::NONE,
            name: WidgetId::NONE,
            password: WidgetId::NONE,
            old: WidgetId::NONE,
            new: WidgetId::NONE,
            status: WidgetId::NONE,
            secret: Secret::default(),
            old_secret: Secret::default(),
            new_secret: Secret::default(),
        };
        let me = p.client.as_mut().and_then(|c| c.who_am_i().ok());
        let admin = me.as_ref().is_some_and(|m| m.2);
        ui.build(|b| {
            b.column().fill().padding(24).spacing(10).children(|b| {
                b.title("People");
                b.caption(&match &me {
                    Some((p, name, _)) if *p != 0 => format!("You are {name}."),
                    _ => String::from("No one is logged in."),
                });
                b.label("").wrap().bind(&mut p.list);
                if admin {
                    b.separator();
                    b.heading("Add a person");
                    b.text_field("").placeholder("Name").bind(&mut p.name);
                    b.text_field("")
                        .placeholder("Password, at least 8 characters")
                        .on_change(Msg::NewPassword)
                        .on_submit(Msg::Add)
                        .bind(&mut p.password);
                    b.button("Add person").icon(Icon::Plus).on_click(Msg::Add);
                }
                b.separator();
                b.heading("Change your password");
                b.text_field("")
                    .placeholder("Current password")
                    .on_change(Msg::Old)
                    .bind(&mut p.old);
                b.text_field("")
                    .placeholder("New password")
                    .on_change(Msg::Changed)
                    .on_submit(Msg::Change)
                    .bind(&mut p.new);
                b.button("Change password").on_click(Msg::Change);
                b.label("").dim().wrap().bind(&mut p.status);
            });
        });
        p.refresh(ui);
        if admin {
            ui.focus(p.name);
        }
        vibe_rt::println!(
            "login: people window for {}",
            me.as_ref().map_or("", |m| m.1.as_str())
        );
        p
    }

    fn refresh(&mut self, ui: &mut Ui<Msg>) {
        let Some(Ok(v)) = self.client.as_mut().map(|c| c.accounts()) else {
            return ui.set_text(self.list, "The document service is not available.");
        };
        let names: alloc::vec::Vec<String> = v
            .iter()
            .map(|(_, n, admin)| {
                if *admin {
                    format!("{n} (administrator)")
                } else {
                    n.clone()
                }
            })
            .collect();
        ui.set_text(self.list, &format!("Accounts: {}", names.join(", ")));
    }

    fn add(&mut self, ui: &mut Ui<Msg>) {
        let Some(c) = self.client.as_mut() else {
            return;
        };
        let name = String::from(ui.text(self.name).trim());
        let password = core::mem::take(&mut self.secret.0);
        let r = c.add_account(&name, &password);
        self.secret.clear(ui, self.password);
        match r {
            Ok(_) => {
                vibe_rt::println!("login: added {name}");
                ui.set_text(self.name, "");
                ui.set_text(self.status, &format!("{name} can now log in."));
                self.refresh(ui);
            }
            Err(f) => ui.set_text(self.status, failure(f)),
        }
    }

    fn change(&mut self, ui: &mut Ui<Msg>) {
        let Some(c) = self.client.as_mut() else {
            return;
        };
        let old = core::mem::take(&mut self.old_secret.0);
        let new = core::mem::take(&mut self.new_secret.0);
        let r = c.change_password(&old, &new);
        self.old_secret.clear(ui, self.old);
        self.new_secret.clear(ui, self.new);
        ui.set_text(
            self.status,
            match r {
                Ok(()) => "Password changed.",
                Err(Failure::Service(E::Denied)) => "The current password is not right.",
                Err(Failure::Service(E::Exhausted)) => {
                    "Too many wrong passwords: wait before trying again (30 seconds, then longer)."
                }
                Err(f) => failure(f),
            },
        );
    }
}

impl App for People {
    type Msg = Msg;
    fn update(&mut self, ui: &mut Ui<Msg>, msg: Msg) {
        match msg {
            Msg::NewPassword => self.secret.update(ui, self.password),
            Msg::Old => self.old_secret.update(ui, self.old),
            Msg::Changed => self.new_secret.update(ui, self.new),
            Msg::Add => self.add(ui),
            Msg::Change => self.change(ui),
            _ => {}
        }
    }
}

fn main() -> i32 {
    if vibe_rt::process::args().nth(1) == Some("people") {
        return vibe_app::run(
            WindowOptions::new("People", 440, 520)
                .app("People", Icon::User)
                .min_size(380, 460)
                .centered(),
            People::new,
        );
    }
    vibe_app::run(
        WindowOptions::new("Log in", 420, 400)
            .app("Log in", Icon::User)
            .min_size(360, 360)
            .centered(),
        LoginApp::new,
    )
}
