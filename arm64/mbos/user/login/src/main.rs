//! login: the desktop's login window (ADR-0027). The compositor starts it with a login
//! channel to the model service; a successful login (or the first account, on a journal
//! without persons) tells the compositor, which binds the person's apps, and the window
//! closes. The password never leaves this process except in the login request.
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

struct LoginApp {
    login: Option<Login>,
    /// No account yet: this creates the first, the administrator.
    first: bool,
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
        let first = matches!(state, Some(Ok(LoginReply::State { accounts: false })));
        let mut a = LoginApp {
            login,
            first,
            name: WidgetId::NONE,
            password: WidgetId::NONE,
            repeat: WidgetId::NONE,
            status: WidgetId::NONE,
            secret: Secret::default(),
            again: Secret::default(),
        };
        let (title, hint, button) = if first {
            (
                "Create the first account",
                "This person administers the computer: adds others, never reads their documents.",
                "Create account",
            )
        } else {
            ("Log in", "Your name and password.", "Log in")
        };
        ui.build(|b| {
            b.column().fill().padding(24).spacing(12).children(|b| {
                b.row().spacing(16).children(|b| {
                    b.icon(Icon::User, 40).tone(Tone::Accent);
                    b.column().spacing(2).fill().children(|b| {
                        b.title(title);
                        b.caption(hint).wrap();
                    });
                });
                b.label("Name").small().dim();
                b.text_field("").placeholder("Name").bind(&mut a.name);
                b.label("Password").small().dim();
                b.text_field("")
                    .placeholder("At least 8 characters")
                    .on_change(Msg::Password)
                    .on_submit(Msg::Submit)
                    .bind(&mut a.password);
                if first {
                    b.label("Repeat the password").small().dim();
                    b.text_field("")
                        .on_change(Msg::Repeat)
                        .on_submit(Msg::Submit)
                        .bind(&mut a.repeat);
                }
                b.label("").dim().wrap().bind(&mut a.status);
                b.spacer();
                b.row().spacing(8).children(|b| {
                    b.spacer().fill();
                    b.button(button)
                        .primary()
                        .default_button()
                        .on_click(Msg::Submit);
                });
            });
        });
        ui.focus(a.name);
        if a.login.is_none() || state.is_some_and(|s| s.is_err()) {
            ui.set_text(a.status, "The document service is not available.");
        }
        a
    }

    fn submit(&mut self, ui: &mut Ui<Msg>) {
        let Some(l) = self.login.as_mut() else { return };
        let name = String::from(ui.text(self.name).trim());
        let password = core::mem::take(&mut self.secret.0);
        let req = if self.first {
            if password != self.again.0 {
                self.secret.clear(ui, self.password);
                self.again.clear(ui, self.repeat);
                ui.set_text(self.status, "The two passwords differ.");
                return;
            }
            LoginRequest::FirstAccount { name, password }
        } else {
            LoginRequest::Login { name, password }
        };
        ui.set_text(self.status, "Checking\u{2026}");
        let reply = l.call(&req);
        self.secret.clear(ui, self.password);
        if self.first {
            self.again.clear(ui, self.repeat);
        }
        let text = match reply {
            Ok(LoginReply::Ok) => return ui.close(),
            Ok(LoginReply::Refused { wait_s: 0 }) => String::from("Wrong name or password."),
            Ok(LoginReply::Refused { wait_s }) => {
                format!("Too many attempts: try again in {wait_s} s.")
            }
            Ok(LoginReply::Failed(E::Malformed)) => {
                String::from("A name of 1 to 32 bytes, and a password of 8 to 128 bytes.")
            }
            Ok(LoginReply::Failed(E::Denied)) => String::from("An account already exists."),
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
