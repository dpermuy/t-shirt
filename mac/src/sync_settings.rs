/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */


//! The Sync tab of the settings: logging in step by step, and what there is to do once it is on.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use linktree::sync::items::{Category, Choices};
use linktree::sync::keys::KeyError;
use linktree::sync::merge::Stop;
use linktree::sync::secrets::{
    password_problem, read_recovery_code, show_recovery_code, suggest_password,
};
use linktree::sync::server::ServerError;
use objc2::MainThreadOnly;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSButton, NSButtonType, NSControlStateValueOff, NSControlStateValueOn, NSLineBreakMode,
    NSModalResponseOK, NSSavePanel, NSSecureTextField, NSTextField,
};
use objc2_foundation::{NSDate, NSDateFormatter, NSDateFormatterStyle, NSPoint, NSSize};

use zeroize::Zeroizing;
use crate::app::App;
use crate::auth::authenticate;
use crate::run_loop::defer;
use crate::settings::{self, INNER, LEFT, Page, SYNC, name};
use crate::sync::network::{LoginError, clean_code, clean_email};
use crate::sync::{self, LoggedIn, Problem, Status};
use crate::ui::{self, LayoutView, rect};

/// How long to wait before another code can be sent. The server allows no more than that either.
const BETWEEN_CODES: Duration = Duration::from_secs(60);
const WEEK: i64 = 7 * 24 * 60 * 60 * 1000;
const FIELD: f64 = 300.0;
const WITHOUT_CODE: &str = "Without it, a forgotten sync password can only be changed on a Mac \
                            that is already synced.";

/// What the tab shows.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Step {
    Email,
    Code,
    /// A password for a new account.
    Create,
    /// A new recovery code, and whether what to sync is still to be chosen.
    Recovery([u8; 16], bool),
    Unlock,
    Forgot,
    /// Unlock with a recovery code.
    Recover,
    /// A new password, after that.
    Replace([u8; 16]),
    Choose,
    /// Sync is on.
    Overview,
    ChangePassword,
    LogOutOthers,
}

/// The parts of a step that change while it shows.
struct Parts {
    fields: Vec<Retained<NSTextField>>,
    problem: Retained<NSTextField>,
    /// The button that goes on, and its title.
    go: Option<(Retained<NSButton>, &'static str)>,
    status: Option<Retained<NSTextField>>,
}

struct State {
    step: Step,
    /// The address that is being logged in with.
    email: String,
    choices: Choices,
    code_sent: Option<Instant>,
    /// Whether joining can still be undone.
    has_joined: bool,
    /// Goes up with every step, so that late answers are ignored.
    visit: u64,
    is_busy: bool,
    parts: Option<Parts>,
    /// Goes up whenever the overview is made, so that only the last one counts the minutes.
    overview: u64,
    /// What the overview was made for, to notice when it has to be made again.
    shown: Option<(Option<i64>, usize)>,
}

thread_local! {
    static STATE: RefCell<State> = const {
        RefCell::new(State {
            step: Step::Overview,
            email: String::new(),
            choices: Choices {
                settings: true,
                themes: true,
                shortcuts: true,
                sites: true,
                passwords: false,
                tees: false,
                bookmarks: false,
            },
            code_sent: None,
            has_joined: false,
            visit: 0,
            is_busy: false,
            parts: None,
            overview: 0,
            shown: None,
        })
    };
}

fn with<T>(action: impl FnOnce(&mut State) -> T) -> T {
    STATE.with_borrow_mut(action)
}

/// The step to show. Without a login there is nothing to look at but the first one.
fn step(app: &App) -> Step {
    let is_on = sync::email(app).is_some();
    let code = sync::unseen_code(app);
    with(|state| {
        if let (Step::Overview, Some(code)) = (state.step, code) {
            state.step = Step::Recovery(code, false);
        }
        if !is_on && matches!(state.step, Step::Overview | Step::ChangePassword | Step::LogOutOthers) {
            state.step = Step::Email;
        }
        state.step
    })
}

/// Show another step.
fn go(app: &App, step: Step) {
    with(|state| {
        // Whoever logs in next chooses for themselves, above all about passwords.
        if matches!(step, Step::Email | Step::Overview) {
            state.choices = Choices::default();
        }
        state.step = step;
        state.visit += 1;
        state.is_busy = false;
        clear(state);
    });
    settings::refresh_tab(app, SYNC);
    focus(app);
}

/// Take passwords out of the fields, and let go of them.
fn clear(state: &mut State) {
    if let Some(parts) = state.parts.take() {
        for field in parts.fields {
            field.setStringValue(&ui::string(""));
        }
    }
}

/// Put the keyboard in the first field.
pub fn focus(app: &App) {
    let field = with(|state| {
        let parts = state.parts.as_ref()?;
        parts.fields.iter().find(|field| field.stringValue().is_empty()).cloned()
    });
    if let Some(field) = field &&
        let Some(window) = field.window().or_else(|| Some(app.front_window()?.ns.clone().into()))
    {
        window.makeFirstResponder(Some(&field));
    }
}

/// The settings were closed. Whoever did not start syncing is logged out, and joining can no
/// longer be undone.
pub fn closed() {
    let has_joined = with(|state| {
        clear(state);
        state.step = Step::Overview;
        state.visit += 1;
        state.is_busy = false;
        state.shown = None;
        state.email.clear();
        state.choices = Choices::default();
        std::mem::take(&mut state.has_joined)
    });
    sync::cancel();
    if has_joined {
        defer(|app| app.library.borrow_mut().accept_join());
    }
}

/// Go back a step, for Escape. Returns whether there was one.
pub fn go_back(app: &App) -> bool {
    if !settings::is_showing(SYNC) {
        return false;
    }
    let previous = match step(app) {
        Step::Email if sync::email(app).is_some() => Step::Overview,
        Step::Email | Step::Overview => return false,
        Step::Recovery(_, true) => Step::Create,
        Step::Recovery(_, false) => {
            sync::code_was_seen();
            Step::Overview
        },
        Step::ChangePassword | Step::LogOutOthers => Step::Overview,
        Step::Forgot => Step::Unlock,
        Step::Recover => Step::Forgot,
        Step::Replace(_) => Step::Recover,
        Step::Code | Step::Create | Step::Unlock | Step::Choose => {
            sync::cancel();
            Step::Email
        },
    };
    go(app, previous);
    true
}

fn show_problem(problem: &str) {
    with(|state| {
        state.is_busy = false;
        if let Some(parts) = &state.parts {
            parts.problem.setStringValue(&ui::string(problem));
            if let Some((button, title)) = &parts.go {
                button.setTitle(&ui::string(title));
                button.setEnabled(true);
            }
        }
    });
    settings::place_again();
}

/// Turn the button off while something is asked. Returns nothing if something is already, and
/// otherwise what to wrap the answer's closure in.
fn wait() -> Option<Waiting> {
    with(|state| {
        if state.is_busy {
            return None;
        }
        state.is_busy = true;
        if let Some(parts) = &state.parts {
            parts.problem.setStringValue(&ui::string(""));
            if let Some((button, _)) = &parts.go {
                button.setTitle(&ui::string("Checking…"));
                button.setEnabled(false);
            }
        }
        Some(Waiting(state.visit))
    })
}

struct Waiting(u64);

impl Waiting {
    /// Go on with an answer, or show the problem, unless somebody left the step meanwhile.
    fn then<T>(
        self,
        next: impl FnOnce(&App, T) + 'static,
    ) -> impl FnOnce(&App, Result<T, Problem>) + 'static {
        move |app, result| {
            if with(|state| state.visit) != self.0 {
                // There may be a new recovery code all the same.
                refresh(app);
                return;
            }
            match result {
                Ok(value) => {
                    with(|state| state.is_busy = false);
                    next(app, value);
                },
                Err(Problem::Stop(Stop::Server(ServerError::Exists))) => {
                    go(app, Step::Unlock);
                    show_problem("Another Mac just made this account. Type its sync password.");
                },
                Err(problem) => show_problem(describe(problem, step(app))),
            }
        }
    }
}

fn describe(problem: Problem, step: Step) -> &'static str {
    match problem {
        Problem::Login(LoginError::Offline) |
        Problem::Stop(Stop::Server(ServerError::Offline)) => "There is no internet connection.",
        Problem::Login(LoginError::NotSent) => "The code could not be sent. Try again in a while.",
        Problem::Login(LoginError::WrongCode) => "This code is wrong or too old.",
        Problem::Login(LoginError::TooManyCodes) |
        Problem::Stop(Stop::Server(ServerError::TooMany)) => {
            "Too many tries. Wait a few minutes, then try again."
        },
        Problem::Login(LoginError::LoggedOut) |
        Problem::Stop(Stop::Server(ServerError::LoggedOut | ServerError::NoAccount)) |
        Problem::Cancelled => "You were logged out. Go back and log in again.",
        Problem::Secret(KeyError::WrongSecret) => match step {
            Step::Recover | Step::Replace(_) => "This is not the recovery code of this account.",
            _ => "This is not the sync password.",
        },
        Problem::Secret(KeyError::RefusedSettings) => {
            "The server asked for something unsafe, so nothing was unlocked."
        },
        Problem::Secret(KeyError::Unreadable) => "This account needs a newer T-Shirt.",
        Problem::Stop(Stop::NewKeys) |
        Problem::Stop(Stop::Server(ServerError::WrongKey | ServerError::OldGeneration)) => {
            "The account has a new sync password. Log in again."
        },
        Problem::Stop(Stop::Server(ServerError::TooEarly)) => "The week is not over yet.",
        Problem::Stop(Stop::OlderServer) => "The server has an older copy.",
        Problem::Keychain => "macOS did not let T-Shirt use its keychain.",
        Problem::Stop(Stop::Server(ServerError::Full | ServerError::TooLarge)) => "Sync is full.",
        Problem::Login(LoginError::Unavailable) |
        Problem::Stop(Stop::Server(
            ServerError::Unavailable |
            ServerError::Unexpected |
            ServerError::Changed |
            ServerError::Exists,
        )) => "Can't reach sync. Try again in a while.",
    }
}

fn typed(index: usize) -> String {
    with(|state| {
        let field = state.parts.as_ref().and_then(|parts| parts.fields.get(index));
        field.map(|field| field.stringValue().to_string()).unwrap_or_default()
    })
}

/// The new password in the two fields, or a line about what is wrong with it.
fn new_password(app: &App) -> Option<Zeroizing<String>> {
    let (password, again) = (Zeroizing::new(typed(0)), Zeroizing::new(typed(1)));
    let email = match sync::email(app) {
        Some(email) => email,
        None => with(|state| state.email.clone()),
    };
    let problem = match password_problem(&password, &email) {
        Some(problem) => problem,
        None if password != again => "The two passwords are different.",
        None => return Some(password),
    };
    show_problem(problem);
    None
}

/// What the main button of each step does.
fn go_on(app: &App) {
    match step(app) {
        Step::Email => match clean_email(&typed(0)) {
            Some(email) => {
                with(|state| state.email = email);
                send_code(app);
            },
            None => show_problem("This is not an email address."),
        },
        Step::Code => {
            let Some(code) = clean_code(&typed(0)) else {
                show_problem("The code has 6 digits.");
                return;
            };
            if let Some(waiting) = wait() {
                let done = waiting.then(|app, found| {
                    let next = match found {
                        LoggedIn::New => Step::Create,
                        LoggedIn::Existing => Step::Unlock,
                    };
                    go(app, next);
                });
                sync::log_in(with(|state| state.email.clone()), code, done);
            }
        },
        Step::Create => {
            if let Some(password) = new_password(app) &&
                let Some(waiting) = wait()
            {
                let done = waiting.then(|app, code| go(app, Step::Recovery(code, true)));
                sync::create(password, done);
            }
        },
        Step::Recovery(_, true) => go(app, Step::Choose),
        Step::Recovery(_, false) => {
            sync::code_was_seen();
            go(app, Step::Overview);
        },
        Step::Unlock => {
            let password = Zeroizing::new(typed(0));
            if password.is_empty() {
                show_problem("Type your sync password.");
            } else if let Some(waiting) = wait() {
                sync::unlock(password, waiting.then(|app, ()| unlocked(app)));
            }
        },
        Step::Recover => match read_recovery_code(&typed(0)) {
            Some(code) => go(app, Step::Replace(code)),
            None => show_problem("This is not a whole recovery code."),
        },
        Step::Replace(code) => {
            if let Some(password) = new_password(app) &&
                let Some(waiting) = wait()
            {
                let done = waiting.then(|app, ()| unlocked(app));
                sync::unlock_with_recovery(code, password, done);
            }
        },
        Step::Choose => begin(app, with(|state| state.choices)),
        Step::ChangePassword => {
            if let Some(password) = new_password(app) &&
                let Some(waiting) = wait()
            {
                let done = waiting.then(|app, ()| {
                    go(app, Step::Overview);
                    show_problem("Your sync password was changed.");
                });
                sync::change_password(app, password, done);
            }
        },
        Step::LogOutOthers => {
            if let Some(password) = new_password(app) &&
                let Some(waiting) = wait()
            {
                let done = waiting.then(|app, code| go(app, Step::Recovery(code, false)));
                sync::log_out_others(app, password, done);
            }
        },
        Step::Forgot | Step::Overview => {},
    }
}

fn send_code(app: &App) {
    let email = with(|state| state.email.clone());
    let is_too_early = with(|state| {
        state.code_sent.is_some_and(|sent| sent.elapsed() < BETWEEN_CODES) &&
            state.step == Step::Code
    });
    if is_too_early {
        show_problem("Wait a minute before you ask for another code.");
        return;
    }
    let is_again = step(app) == Step::Code;
    if let Some(waiting) = wait() {
        let done = waiting.then(move |app, ()| {
            with(|state| state.code_sent = Some(Instant::now()));
            go(app, Step::Code);
            if is_again {
                show_problem("Another code is on its way.");
            }
        });
        sync::send_code(email, done);
    }
}

/// The account is unlocked. A Mac that already synced with it goes on as before.
fn unlocked(app: &App) {
    match sync::is_known(app) {
        true => begin(app, sync::choices(app)),
        false => go(app, Step::Choose),
    }
}

fn begin(app: &App, choices: Choices) {
    let is_known = sync::is_known(app);
    let is_new = sync::is_new_account();
    if let Some(waiting) = wait() {
        let done = waiting.then(move |app, ()| {
            with(|state| state.has_joined = !is_known && !is_new);
            go(app, Step::Overview);
        });
        sync::begin(app, choices, done);
    }
}

// What each step looks like.

/// Puts the parts of a step below each other.
struct Builder {
    view: Retained<LayoutView>,
    top: f64,
    fields: Vec<Retained<NSTextField>>,
}

impl Builder {
    fn title(&mut self, title: &str) {
        name(&self.view, title, self.top);
        self.top += 24.0;
    }

    /// Some words, on as many lines as they need.
    fn line(&mut self, line: &str) {
        let label = NSTextField::wrappingLabelWithString(&ui::string(line), self.view.mtm());
        label.setFont(Some(&ui::font(12.0, 0.0)));
        label.setTextColor(Some(&crate::theme::secondary()));
        label.setSelectable(false);
        let width = INNER - 2.0 * LEFT;
        let height = label.sizeThatFits(NSSize::new(width, 1000.0)).height.ceil();
        label.setFrame(rect(LEFT, self.top, width, height));
        self.view.addSubview(&label);
        self.top += height + 2.0;
    }

    /// A field after its name.
    fn field(&mut self, title: &str, is_secret: bool, value: &str) {
        let mtm = self.view.mtm();
        let label = ui::label(title, 13.0, mtm);
        label.setTextColor(Some(&crate::theme::foreground()));
        label.setFrame(rect(LEFT, self.top + 4.0, 110.0, 18.0));
        self.view.addSubview(&label);
        let field: Retained<NSTextField> = match is_secret {
            true => Retained::into_super(NSSecureTextField::new(mtm)),
            false => NSTextField::new(mtm),
        };
        field.setStringValue(&ui::string(value));
        field.setFont(Some(&ui::font(13.0, 0.0)));
        field.setFrame(rect(LEFT + 118.0, self.top, FIELD, 26.0));
        // Return goes on, and leaving the field does not.
        ui::on_action(&field, |_| defer(go_on));
        if let Some(cell) = field.cell() {
            cell.setSendsActionOnEndEditing(false);
        }
        // SAFETY: Every view has this property.
        let _: () = unsafe { objc2::msg_send![&*field, setAccessibilityLabel: &*ui::string(title)] };
        self.view.addSubview(&field);
        if let (Some(first), Some(last)) = (self.fields.first(), self.fields.last()) {
            // SAFETY: The fields are in the same view, and go away together.
            unsafe {
                last.setNextKeyView(Some(&field));
                field.setNextKeyView(Some(first));
            }
        }
        self.fields.push(field);
        self.top += 36.0;
    }

    fn button(&self, title: &str, left: f64, width: f64, action: fn(&App)) -> Retained<NSButton> {
        let button = ui::text_button(title, self.view.mtm(), move |_| defer(action));
        button.setFrame(rect(left, self.top, width, 28.0));
        self.view.addSubview(&button);
        button
    }

    /// A button beside the last field.
    fn beside(&self, title: &str, action: fn(&App)) {
        let left = LEFT + 118.0 + FIELD + 8.0;
        self.button(title, left, 110.0, action)
            .setFrameOrigin(NSPoint::new(left, self.top - 37.0));
    }

    /// The switches with what they are about.
    fn switches(&mut self, choices: Choices, change: fn(&App, Category, bool)) {
        for category in Category::ALL {
            let (title, about) = match category {
                Category::Settings => ("Settings", "Search engine, ad blocker, window options"),
                Category::Themes => ("Themes", "Chosen theme, your saved themes, transparency"),
                Category::Shortcuts => ("Shortcuts", "Keyboard shortcuts you changed"),
                Category::Sites => ("Site lists", "Sites with their own link or ad blocker rules"),
                Category::Passwords => ("Passwords", "Saved logins, and how they are saved"),
                Category::Tees => ("Tees", "Pages, folders, projects and notes"),
                Category::Bookmarks => ("Bookmarks", "Bookmarks and their folders"),
            };
            let button = ui::text_button(title, self.view.mtm(), move |sender| {
                let is_on = sender
                    .downcast_ref::<NSButton>()
                    .is_some_and(|button| button.state() == NSControlStateValueOn);
                defer(move |app| switch(app, category, is_on, change));
            });
            button.setButtonType(NSButtonType::Switch);
            button.setFont(Some(&ui::font(13.0, 0.0)));
            button.setState(match choices.has(category) {
                true => NSControlStateValueOn,
                false => NSControlStateValueOff,
            });
            button.setFrame(rect(LEFT, self.top, 120.0, 20.0));
            self.view.addSubview(&button);
            let label = ui::label(about, 12.0, self.view.mtm());
            label.setTextColor(Some(&crate::theme::secondary()));
            label.setFrame(rect(LEFT + 126.0, self.top + 2.0, INNER - 2.0 * LEFT - 126.0, 18.0));
            self.view.addSubview(&label);
            self.top += 28.0;
        }
    }

    /// The line for problems, and then the button that goes on with one to go back beside it.
    fn end(mut self, title: &'static str, back: Option<&str>) -> Page {
        let problem = self.problem();
        let go = self.button(title, LEFT, 150.0, go_on);
        go.setKeyEquivalent(&ui::string("\r"));
        if let Some(back) = back {
            self.button(back, LEFT + 158.0, 90.0, |app| {
                go_back(app);
            });
        }
        self.top += 40.0;
        self.finish(problem, Some((go, title)), None)
    }

    fn problem(&mut self) -> Retained<NSTextField> {
        let problem = ui::label("", 12.0, self.view.mtm());
        problem.setTextColor(Some(&crate::theme::foreground()));
        problem.setFrame(rect(LEFT, self.top + 2.0, INNER - 2.0 * LEFT, 16.0));
        self.view.addSubview(&problem);
        self.top += 28.0;
        problem
    }

    fn finish(
        self,
        problem: Retained<NSTextField>,
        go: Option<(Retained<NSButton>, &'static str)>,
        status: Option<Retained<NSTextField>>,
    ) -> Page {
        with(|state| {
            // The tab can be made again while something is asked, for example for a new theme.
            if let Some((button, _)) = go.as_ref().filter(|_| state.is_busy) {
                button.setTitle(&ui::string("Checking…"));
                button.setEnabled(false);
            }
            state.parts = Some(Parts {
                fields: self.fields,
                problem,
                go,
                status,
            });
        });
        settings::tray(&self.view, 0.0, self.top + 6.0);
        Page {
            view: self.view,
            height: self.top.max(settings::HEIGHT),
        }
    }
}

/// Switch something on or off. Whoever knows the sync password gets the passwords of this Mac when
/// they are switched on, so that takes its owner.
fn switch(app: &App, category: Category, is_on: bool, change: fn(&App, Category, bool)) {
    if category != Category::Passwords || !is_on {
        change(app, category, is_on);
        return;
    }
    let visit = with(|state| state.visit);
    authenticate("sync your saved passwords", move |is_owner| {
        defer(move |app| {
            if with(|state| state.visit) != visit {
                return;
            }
            match is_owner {
                true => change(app, category, true),
                // The switch goes back.
                false => settings::refresh_tab(app, SYNC),
            }
        });
    });
}

/// Open a page of the website, such as the privacy policy.
fn read(app: &App, page: &str) {
    if let Some(window) = app.front_window() {
        window.open_new(app, &crate::updater::site(page));
    }
}

/// What the Sync tab shows.
pub fn page(app: &App) -> Page {
    let mut page = Builder {
        view: LayoutView::new(app.mtm),
        top: 16.0,
        fields: Vec::new(),
    };
    let email = with(|state| state.email.clone());
    match step(app) {
        Step::Email => {
            page.title("Keep settings and themes the same on all your Macs");
            page.line("Encrypted on this Mac before they are sent. We can't read them.");
            page.line("You choose what to sync. Tees, bookmarks and passwords are off at first.");
            page.line("Sync is a beta.");
            page.top += 14.0;
            let known = sync::email(app);
            page.field("Email", false, known.as_deref().unwrap_or(&email));
            page.line("By continuing, you agree to the terms and the privacy policy.");
            page.top += 6.0;
            page.button("Terms", LEFT, 90.0, |app| read(app, "terms"));
            page.button("Privacy Policy", LEFT + 98.0, 150.0, |app| read(app, "privacy"));
            page.top += 44.0;
            page.end("Continue", known.map(|_| "Back"))
        },
        Step::Code => {
            page.title("Check your email");
            page.line(&format!("We sent a code to {email}."));
            page.top += 14.0;
            page.field("Code", false, "");
            page.beside("Send Again", send_code);
            page.end("Continue", Some("Back"))
        },
        Step::Create => {
            page.title("Create a sync password");
            page.line("It unlocks your data on your other Macs. We never see it, so we can't reset it.");
            page.top += 14.0;
            two_passwords(&mut page);
            page.end("Turn On Sync", Some("Back"))
        },
        Step::Recovery(code, is_new) => {
            page.title("Keep your recovery code");
            page.line(
                "It gets you back in if you forget your sync password. Write it down, or save it \
                 somewhere safe. T-Shirt shows it only now.",
            );
            page.top += 14.0;
            let shown = ui::label(&show_recovery_code(&code), 17.0, app.mtm);
            shown.setFont(Some(&objc2_app_kit::NSFont::monospacedSystemFontOfSize_weight(
                17.0, 0.23,
            )));
            shown.setTextColor(Some(&crate::theme::foreground()));
            shown.setSelectable(true);
            shown.setFrame(rect(LEFT, page.top, INNER - 2.0 * LEFT, 24.0));
            page.view.addSubview(&shown);
            page.top += 38.0;
            page.button("Copy", LEFT, 90.0, |app| {
                if let Step::Recovery(code, _) = step(app) {
                    ui::copy_secret(&show_recovery_code(&code));
                    show_problem("Copied. It leaves the clipboard after a minute.");
                }
            });
            page.button("Save…", LEFT + 98.0, 90.0, save_code);
            if is_new {
                page.button("Skip", LEFT + 196.0, 90.0, |app| {
                    sync::use_recovery_code(false);
                    go(app, Step::Choose);
                });
            }
            page.top += 38.0;
            page.line(WITHOUT_CODE);
            page.top += 6.0;
            match is_new {
                true => page.end("Continue", Some("Back")),
                false => page.end("Done", None),
            }
        },
        Step::Unlock => {
            page.title("Type your sync password");
            page.line("It unlocks what your other Macs have synced.");
            page.top += 14.0;
            page.field("Password", true, "");
            page.beside("Forgot It?", |app| go(app, Step::Forgot));
            page.end("Unlock", Some("Back"))
        },
        Step::Forgot => forgot(page),
        Step::Recover => {
            page.title("Type your recovery code");
            page.line("You got it when you turned sync on. Then you choose a new sync password.");
            page.top += 14.0;
            page.field("Recovery code", false, "");
            page.end("Continue", Some("Back"))
        },
        Step::Replace(_) => {
            page.title("Create a new sync password");
            page.line("Macs that already sync go on without it.");
            page.top += 14.0;
            two_passwords(&mut page);
            page.end("Change Password", Some("Back"))
        },
        Step::Choose => {
            page.title("What do you want to sync on this Mac?");
            page.top += 6.0;
            let choices = with(|state| state.choices);
            page.switches(choices, |_, category, is_on| {
                with(|state| {
                    state.choices.set(category, is_on);
                    let go = state.parts.as_ref().and_then(|parts| parts.go.as_ref());
                    if let Some((button, _)) = go.filter(|_| !state.is_busy) {
                        button.setEnabled(state.choices.any());
                    }
                });
            });
            page.top += 6.0;
            page.line("You can change this in Settings at any time.");
            let page = page.end("Start Syncing", Some("Cancel"));
            with(|state| {
                let go = state.parts.as_ref().and_then(|parts| parts.go.as_ref());
                if let Some((button, _)) = go.filter(|_| !choices.any()) {
                    button.setEnabled(false);
                }
            });
            page
        },
        Step::ChangePassword => {
            page.title("Change your sync password");
            page.line("Macs that already sync go on without the new one.");
            page.top += 14.0;
            two_passwords(&mut page);
            page.end("Change Password", Some("Back"))
        },
        Step::LogOutOthers => {
            page.title("Log out other Macs");
            page.line(
                "Your data gets a new sync password and a new recovery code. Your other Macs keep \
                 what they have, and ask for the new password. What a lost Mac already has stays \
                 on it.",
            );
            page.top += 14.0;
            two_passwords(&mut page);
            page.end("Log Out Other Macs", Some("Back"))
        },
        Step::Overview => overview(app, page),
    }
}

fn two_passwords(page: &mut Builder) {
    page.field("Password", true, "");
    page.beside("Suggest One", |_| suggest());
    page.field("Again", true, "");
}

/// Fill in a password that was made up, and show it, as it has to be remembered.
fn suggest() {
    let password = suggest_password(&mut sync::random);
    with(|state| {
        for field in state.parts.iter().flat_map(|parts| &parts.fields) {
            field.setStringValue(&ui::string(&password));
        }
    });
    show_problem(&format!("Remember this, or write it down:  {password}"));
}

/// Keep the recovery code in a file that only this person can read.
fn save_code(app: &App) {
    let Step::Recovery(code, _) = step(app) else {
        return;
    };
    let panel = NSSavePanel::savePanel(app.mtm);
    panel.setNameFieldStringValue(&ui::string("T-Shirt recovery code.txt"));
    if panel.runModal() != NSModalResponseOK {
        return;
    }
    let Some(path) = panel.URL().and_then(|url| url.path()) else {
        return;
    };
    let text = format!(
        "The recovery code of your T-Shirt sync:\n\n{}\n\nWhoever has it and can read your email \
         can read what you sync.\n",
        show_recovery_code(&code)
    );
    show_problem(match write_private(&path.to_string(), &text) {
        Ok(()) => "Saved.",
        Err(_) => "The file could not be saved.",
    });
}

fn write_private(path: &str, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    // It may have been there already.
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(text.as_bytes())
}

pub fn date(time: i64) -> String {
    let date = NSDate::dateWithTimeIntervalSince1970(time as f64 / 1000.0);
    NSDateFormatter::localizedStringFromDate_dateStyle_timeStyle(
        &date,
        NSDateFormatterStyle::LongStyle,
        NSDateFormatterStyle::ShortStyle,
    )
    .to_string()
}

/// The ways out for somebody who does not know the password.
fn forgot(mut page: Builder) -> Page {
    page.title("Forgot your sync password?");
    page.top += 6.0;
    page.line("On a Mac that already syncs, open Settings, Sync, and choose Change Sync Password.");
    page.top += 14.0;
    if sync::has_recovery_code() {
        page.line("If you kept your recovery code, it unlocks your data.");
        page.top += 4.0;
        page.button("Use Recovery Code", LEFT, 160.0, |app| go(app, Step::Recover));
        page.top += 44.0;
    }
    let asked = sync::start_over_at();
    let is_over = asked.is_some_and(|time| sync::now() > time + WEEK);
    match asked {
        None => {
            page.line(
                "Without either, you can delete the synced copy and start over. This takes a week, \
                 so that nobody else can do it unnoticed. Your Macs keep what they have.",
            );
            page.top += 4.0;
            page.button("Start Over…", LEFT, 160.0, |app| {
                confirm(
                    app,
                    "Delete the synced copy in a week?",
                    "Come back here in 7 days to finish it. Until then, a Mac that still syncs can \
                     stop it.",
                    "Start Over",
                    |_| start_over(false),
                );
            });
        },
        Some(time) if is_over => {
            page.line(&format!("You asked to start over on {}.", date(time)));
            page.top += 4.0;
            page.button("Delete Synced Copy…", LEFT, 180.0, |app| {
                confirm(
                    app,
                    "Delete the synced copy now?",
                    "This can't be undone. Your Macs keep what they have.",
                    "Delete",
                    |_| start_over(true),
                );
            });
        },
        Some(time) => {
            page.line(&format!("You can finish starting over on {}.", date(time + WEEK)));
            page.top += 4.0;
        },
    }
    if asked.is_none() || is_over {
        page.top += 38.0;
    }
    let problem = page.problem();
    page.button("Back", LEFT, 90.0, |app| {
        go_back(app);
    });
    page.top += 40.0;
    page.finish(problem, None, None)
}

fn start_over(is_finishing: bool) {
    if let Some(waiting) = wait() {
        let done = waiting.then(move |app, ()| {
            go(app, if is_finishing { Step::Create } else { Step::Forgot });
        });
        sync::start_over(is_finishing, done);
    }
}

/// Ask once more before something that is hard to take back.
fn confirm(app: &App, title: &str, message: &str, button: &str, action: fn(&App)) {
    let window = app.front_window();
    ui::alert(
        window.as_ref().map(|window| &*window.ns),
        title,
        message,
        &[button, "Cancel"],
        None,
        app.mtm,
        move |chosen| {
            if chosen == 0 {
                defer(action);
            }
        },
    );
}

/// Do something only for whoever owns this Mac.
fn owner_only(reason: &str, action: fn(&App)) {
    authenticate(reason, move |is_owner| {
        if is_owner {
            defer(action);
        }
    });
}

/// How the sync is doing, and what the button beside that says.
fn status_line(status: Status) -> (String, Option<&'static str>) {
    let (line, button) = match status {
        Status::Off => ("Sync is off", None),
        Status::Paused => ("Sync is paused. Nothing is switched on.", None),
        Status::Syncing => ("Syncing…", Some("Sync Now")),
        Status::Synced(None) => ("Not synced yet", Some("Sync Now")),
        Status::Synced(Some(time)) => {
            let ago = match (sync::now() - time) / 60_000 {
                ..1 => "just now".to_owned(),
                1 => "1 minute ago".to_owned(),
                minutes @ 2..60 => format!("{minutes} minutes ago"),
                minutes @ 60..120 => format!("{} hour ago", minutes / 60),
                minutes @ 120..1440 => format!("{} hours ago", minutes / 60),
                _ => format!("on {}", date(time)),
            };
            return (format!("Synced {ago}"), Some("Sync Now"));
        },
        Status::Waiting => ("Waiting for the internet", Some("Try Again")),
        Status::Unreachable => ("Can't reach sync", Some("Try Again")),
        Status::Full => ("Sync is full", Some("Try Again")),
        Status::LogInAgain => ("Log in again. Your changes wait on this Mac.", Some("Log In")),
        Status::Locked => ("macOS did not give T-Shirt its keys.", Some("Unlock Sync")),
        Status::NewPassword => (
            "Enter your new sync password. Your changes wait on this Mac.",
            Some("Log In"),
        ),
        Status::OlderServer => (
            "The server has an older copy, so sync has stopped.",
            Some("Send This Mac's"),
        ),
        Status::Unreadable => (
            "Sync can't read its data. Log out, then log in again.",
            None,
        ),
    };
    (line.to_owned(), button)
}

fn status_button(app: &App) {
    match sync::status() {
        Status::LogInAgain | Status::NewPassword => go(app, Step::Email),
        Status::OlderServer => confirm(
            app,
            "Send what this Mac has?",
            "The server lost some of the latest changes. This Mac sends what it has again, and \
             your other Macs get it.",
            "Send",
            sync::send_this_macs_data,
        ),
        _ => sync::sync_now(app),
    }
}

/// What makes the overview need other rows.
fn rows(app: &App) -> (Option<i64>, usize) {
    (sync::start_over_at(), sync::damaged(app))
}

/// Show how the sync is doing now, if the tab is open.
pub fn refresh(app: &App) {
    if !settings::is_showing(SYNC) || with(|state| state.step) != Step::Overview {
        return;
    }
    if sync::email(app).is_none() ||
        sync::unseen_code(app).is_some() ||
        with(|state| state.shown) != Some(rows(app)) {
        settings::refresh_tab(app, SYNC);
        return;
    }
    show_status();
}

fn show_status() {
    let status = sync::status();
    let (line, title) = status_line(status);
    with(|state| {
        let Some(parts) = &state.parts else {
            return;
        };
        if let Some(label) = &parts.status {
            label.setStringValue(&ui::string(&line));
        }
        if let Some((button, _)) = &parts.go {
            button.setHidden(title.is_none());
            button.setTitle(&ui::string(title.unwrap_or_default()));
            button.setEnabled(status != Status::Syncing);
        }
    });
    settings::place_again();
}

/// Count the minutes since the last sync for as long as the overview shows.
fn count_minutes(overview: u64) {
    ui::after(30.0, move || {
        if with(|state| state.overview) == overview && settings::is_showing(SYNC) {
            defer(refresh);
            count_minutes(overview);
        }
    });
}

fn overview(app: &App, mut page: Builder) -> Page {
    let rows = rows(app);
    // This is no other step, so what was asked in it still gets its answer.
    let overview = with(|state| {
        state.shown = Some(rows);
        state.overview += 1;
        state.overview
    });
    let (asked, damaged) = rows;
    page.title(&sync::email(app).unwrap_or_default());
    let status = ui::label("", 12.0, app.mtm);
    status.setTextColor(Some(&crate::theme::secondary()));
    status.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    status.setFrame(rect(LEFT, page.top, INNER - 2.0 * LEFT - 150.0, 16.0));
    page.view.addSubview(&status);
    page.top -= 16.0;
    let go_button = page.button("Sync Now", INNER - LEFT - 140.0, 140.0, status_button);
    page.top += 34.0;
    if damaged > 0 {
        page.line("Some synced data is damaged. It is skipped, and the rest syncs.");
    }
    if with(|state| state.has_joined) {
        page.top += 12.0;
        page.line("This Mac now has the settings of your account. It can go back to its own.");
        let choices = sync::choices(app);
        if choices.passwords || choices.tees || choices.bookmarks {
            page.line("Tees, bookmarks and saved passwords stay as they are now.");
        }
        page.top += 2.0;
        page.button("Undo", LEFT, 90.0, |app| {
            with(|state| state.has_joined = false);
            sync::undo_join(app);
            go(app, Step::Email);
        });
        page.top += 32.0;
    }
    if let Some(time) = asked {
        page.top += 12.0;
        page.line(&format!(
            "Somebody asked to delete the synced copy. They can do it from {}.",
            date(time + WEEK)
        ));
        page.top += 2.0;
        page.button("Keep My Data", LEFT, 130.0, |app| {
            if let Some(waiting) = wait() {
                sync::keep_data(app, waiting.then(|app, ()| go(app, Step::Overview)));
            }
        });
        page.top += 32.0;
    }
    page.top += 18.0;
    page.title("Sync on this Mac");
    page.switches(sync::choices(app), |app, category, is_on| {
        let mut choices = sync::choices(app);
        choices.set(category, is_on);
        if let Err(problem) = sync::choose(app, choices) {
            settings::refresh_tab(app, SYNC);
            show_problem(describe(problem, Step::Overview));
        }
    });
    page.top += 14.0;
    let right = LEFT + 208.0;
    page.button("Change Sync Password…", LEFT, 200.0, |_| {
        owner_only("change your sync password", |app| go(app, Step::ChangePassword));
    });
    page.button("New Recovery Code…", right, 200.0, |_| {
        owner_only("make a new recovery code", |app| {
            if let Some(waiting) = wait() {
                let done = waiting.then(|app, code| go(app, Step::Recovery(code, false)));
                sync::change_recovery_code(app, done);
            }
        });
    });
    page.top += 34.0;
    page.button("Log Out", LEFT, 200.0, |app| {
        with(|state| state.has_joined = false);
        app.library.borrow_mut().accept_join();
        sync::log_out(app);
        go(app, Step::Email);
    });
    page.button("Log Out Other Macs…", right, 200.0, |_| {
        owner_only("log out your other Macs", |app| go(app, Step::LogOutOthers));
    });
    page.top += 34.0;
    page.button("Delete Account…", LEFT, 200.0, |app| {
        confirm(
            app,
            "Delete your sync account?",
            "Everything on the server is deleted at once, and this can't be undone. Your Macs keep \
             what they have, and stop syncing.",
            "Delete Account",
            |_| {
                owner_only("delete your sync account", |app| {
                    if let Some(waiting) = wait() {
                        sync::delete_account(app, waiting.then(|app, ()| go(app, Step::Email)));
                    }
                });
            },
        );
    });
    page.top += 34.0;
    let problem = page.problem();
    let page = page.finish(problem, Some((go_button, "Sync Now")), Some(status));
    show_status();
    count_minutes(overview);
    page
}
