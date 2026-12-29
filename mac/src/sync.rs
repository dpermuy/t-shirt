/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */


//! Keeping settings and themes the same on all of a person's Macs.
//!
//! The library stays on the main thread. A worker thread waits for the server and for passwords,
//! which are slow to check on purpose, and hands back plain results. See `linktree::sync` for
//! what is sent and how changes from several Macs come together.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::NonNull;
use std::sync::mpsc::{Sender, channel};

use block2::RcBlock;
use linktree::sync::items::Choices;
use linktree::LibraryError;
use linktree::sync::keys::{KeyError, Owner, SyncKey};
use linktree::sync::logins::Unlocked;
use linktree::sync::merge::{Change, Fetched, SentChanges, Stop, SyncState, fetch, replace_keys, send};
use linktree::sync::secrets::new_recovery_code;
use linktree::sync::server::{Account, NewKeys, Server, ServerError};
use objc2_app_kit::{NSWorkspace, NSWorkspaceDidWakeNotification};
use objc2_foundation::NSNotification;
use security_framework::random::SecRandom;
use zeroize::Zeroizing;

use self::network::{LoginError, Project, Session, Supabase};
use crate::app::App;
use crate::key_store;
use crate::run_loop::defer_from_any_thread;
use crate::ui;

pub mod network;

/// How long to wait after the last change in the sidebar, in seconds. Pages can go through some
/// addresses before they are where they should be.
const AFTER_TEES: f64 = 4.0;
/// How long to wait after a change, in seconds, as more may follow.
const AFTER_CHANGE: f64 = 2.0;
/// How long to wait between syncs that nothing else causes.
const BETWEEN: f64 = 5.0 * 60.0;
/// How long to wait at most after failures.
const AFTER_FAILURES: f64 = 30.0 * 60.0;
/// How often a sync sends again what the server refused.
const ROUNDS: usize = 3;

/// How the sync is doing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Off,
    /// Nothing is chosen to be synced.
    Paused,
    Syncing,
    /// When everything was synced last, if ever, in milliseconds since 1970.
    Synced(Option<i64>),
    /// There is no internet.
    Waiting,
    Unreachable,
    Full,
    // The rest wait for the person.
    LogInAgain,
    /// macOS did not give out the sync key.
    Locked,
    /// The account has a new password with a new key.
    NewPassword,
    OlderServer,
    /// What this Mac knows about the synced items cannot be read.
    Unreadable,
}

/// What logging in found.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoggedIn {
    /// Nobody synced with this address yet.
    New,
    Existing,
}

/// Why something that the person asked for did not work.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Problem {
    Login(LoginError),
    Secret(KeyError),
    Stop(Stop),
    /// The sync key could not be kept in the keychain.
    Keychain,
    /// The login was cancelled meanwhile.
    Cancelled,
}

impl From<LoginError> for Problem {
    fn from(error: LoginError) -> Self {
        Problem::Login(error)
    }
}

impl From<KeyError> for Problem {
    fn from(error: KeyError) -> Self {
        Problem::Secret(error)
    }
}

impl From<Stop> for Problem {
    fn from(stop: Stop) -> Self {
        Problem::Stop(stop)
    }
}

impl From<ServerError> for Problem {
    fn from(error: ServerError) -> Self {
        Problem::Stop(error.into())
    }
}

/// Somebody who is logging in. All of this is forgotten if they do not go through with it.
#[derive(Default)]
struct Login {
    session: Option<Session>,
    account: Option<Account>,
    key: Option<SyncKey>,
    /// The ways into a new key, for a new account.
    new_keys: Option<NewKeys>,
    /// The account could not be read after the code was accepted.
    is_unread: bool,
    /// The account was made just now, so that nothing here can be in it yet.
    is_created: bool,
}

struct Sync {
    status: Status,
    key: Option<SyncKey>,
    /// macOS did not give out the key, and is not asked again until the person wants to.
    is_refused: bool,
    session: Option<Session>,
    login: Option<Login>,
    /// Goes up when somebody logs in or out, so that what was asked before is ignored.
    epoch: u64,
    is_running: bool,
    /// Whether to sync once more after this one.
    is_wanted: bool,
    failures: i32,
    /// The number of the last timer. Earlier ones do nothing.
    timer: u64,
    /// The same for changes in the sidebar.
    tees_timer: u64,
    start_over_at: Option<i64>,
    /// The recovery code that the account has now, and whose it is, until the person saw it.
    new_code: Option<(String, [u8; 16])>,
}

impl Sync {
    /// Ignore what was asked before, also by a sync that is going on.
    fn begin_epoch(&mut self) -> u64 {
        self.epoch += 1;
        self.is_running = false;
        self.epoch
    }
}

type Done = Box<dyn FnOnce(&App, Box<dyn Any>)>;
type Job = Box<dyn FnOnce() + Send>;

thread_local! {
    static SYNC: RefCell<Sync> = const {
        RefCell::new(Sync {
            status: Status::Off,
            key: None,
            is_refused: false,
            session: None,
            login: None,
            epoch: 0,
            is_running: false,
            is_wanted: false,
            failures: 0,
            timer: 0,
            tees_timer: 0,
            start_over_at: None,
            new_code: None,
        })
    };
    static WORKER: RefCell<Option<Sender<Job>>> = const { RefCell::new(None) };
    /// What to do with the results of jobs. This stays here, as it may hold views.
    static WAITING: RefCell<(u64, HashMap<u64, Done>)> = RefCell::default();
}

fn with<T>(action: impl FnOnce(&mut Sync) -> T) -> T {
    SYNC.with_borrow_mut(action)
}

/// Do something on the worker thread, one after the other, and then go on on the main thread.
fn work<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(&App, T) + 'static,
) {
    let id = WAITING.with_borrow_mut(|(next, waiting)| {
        *next += 1;
        let done: Done = Box::new(move |app, result| {
            if let Ok(result) = result.downcast::<T>() {
                done(app, *result);
            }
        });
        waiting.insert(*next, done);
        *next
    });
    let job: Job = Box::new(move || {
        let result = job();
        defer_from_any_thread(move |app| {
            let done = WAITING.with_borrow_mut(|(_, waiting)| waiting.remove(&id));
            if let Some(done) = done {
                done(app, Box::new(result));
            }
        });
    });
    WORKER.with_borrow_mut(|worker| {
        let sender = worker.get_or_insert_with(|| {
            let (sender, receiver) = channel::<Job>();
            std::thread::spawn(move || {
                for job in receiver {
                    job();
                }
            });
            sender
        });
        let _ = sender.send(job);
    });
}

/// Fill a slice from the system's source of randomness.
pub fn random(bytes: &mut [u8]) {
    SecRandom::default()
        .copy_bytes(bytes)
        .expect("macOS always has random bytes");
}

fn copy_of(key: &SyncKey) -> SyncKey {
    SyncKey::from_bytes(*key.bytes())
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as i64)
}

/// Whether people can see that there is a sync. During the preview, only its own server's team
/// can get a code to log in, so everyone else would only be confused.
pub fn is_available() -> bool {
    let is_shown = cfg!(feature = "automation") ||
        objc2_foundation::NSUserDefaults::standardUserDefaults()
            .boolForKey(objc2_foundation::ns_string!("SyncPreview"));
    is_shown && network::project().is_some()
}

pub fn status() -> Status {
    with(|sync| sync.status)
}

fn set_status(_: &App, status: Status) {
    let is_new = with(|sync| std::mem::replace(&mut sync.status, status) != status);
    if is_new {
        log::info!("Sync: {status:?}");
        crate::run_loop::defer(crate::sync_settings::refresh);
    }
}

fn state(app: &App) -> Option<SyncState> {
    app.library.borrow().sync_state()
}

/// The address of the account that this Mac syncs with.
pub fn email(app: &App) -> Option<String> {
    state(app).map(|state| state.email)
}

pub fn choices(app: &App) -> Choices {
    state(app).map(|state| state.choices).unwrap_or_default()
}

/// How many items could not be decrypted.
pub fn damaged(app: &App) -> usize {
    state(app).map_or(0, |state| state.damaged)
}

/// Whether the login is for an account that does not exist yet.
pub fn is_new_account() -> bool {
    with(|sync| sync.login.as_ref().is_some_and(|login| login.new_keys.is_some()))
}

/// Whether the account that is being logged in to can be unlocked with a recovery code.
pub fn has_recovery_code() -> bool {
    with(|sync| {
        let login = sync.login.as_ref();
        login.and_then(|login| login.account.as_ref()?.key_by_recovery.as_ref()).is_some()
    })
}

/// When somebody asked to delete the synced copy without the password, if they did.
pub fn start_over_at() -> Option<i64> {
    with(|sync| {
        let in_login = sync.login.as_ref().and_then(|login| login.account.as_ref());
        in_login.map_or(sync.start_over_at, |account| account.start_over_at)
    })
}

// The key.

/// Have the sync key ready, or say why there is none.
fn load_key(app: &App) -> Result<SyncKey, Status> {
    if let Some(key) = with(|sync| sync.key.as_ref().map(copy_of)) {
        return Ok(key);
    }
    if with(|sync| sync.is_refused) {
        return Err(Status::Locked);
    }
    let key = match key_store::read(app, key_store::SYNC) {
        Ok(Some(bytes)) => <[u8; 32]>::try_from(bytes).map_err(|_| Status::LogInAgain)?,
        Ok(None) => return Err(Status::LogInAgain),
        Err(()) => {
            with(|sync| sync.is_refused = true);
            return Err(Status::Locked);
        },
    };
    let key = SyncKey::from_bytes(key);
    with(|sync| sync.key = Some(copy_of(&key)));
    Ok(key)
}

// Syncing.

/// Start syncing, if somebody turned that on.
pub fn start(app: &App) {
    if network::project().is_none() {
        return;
    }
    if state(app).is_some() {
        set_status(app, Status::Synced(state(app).and_then(|state| state.last_synced)));
        sync(app);
    }
    let woken = RcBlock::new(|_: NonNull<NSNotification>| {
        // The network takes a moment too.
        schedule(5.0);
    });
    // SAFETY: Without a queue, the block runs on the thread that posts, which is the main one.
    let observer = unsafe {
        NSWorkspace::sharedWorkspace()
            .notificationCenter()
            .addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidWakeNotification),
                None,
                None,
                &woken,
            )
    };
    // It is there for as long as the app.
    std::mem::forget(observer);
    reachability::watch(|| {
        if matches!(status(), Status::Waiting | Status::Unreachable) {
            schedule(1.0);
        }
    });
}

/// Settings were changed on this Mac.
pub fn changed(app: &App) {
    let is_working = matches!(
        status(),
        Status::Syncing | Status::Synced(_) | Status::Waiting | Status::Unreachable | Status::Full
    );
    if is_working && state(app).is_some() {
        schedule(AFTER_CHANGE);
    }
}

/// The sidebar was changed on this Mac. This waits for a pause, and then only syncs if other Macs
/// have to know.
pub fn tees_changed(app: &App) {
    let choices = choices(app);
    if !choices.tees && !choices.bookmarks {
        return;
    }
    let timer = with(|sync| {
        sync.tees_timer += 1;
        sync.tees_timer
    });
    ui::after(AFTER_TEES, move || {
        if with(|sync| sync.tees_timer) == timer {
            crate::run_loop::defer(|app| {
                if app.library.borrow_mut().track_tees() {
                    changed(app);
                }
            });
        }
    });
}

/// Sync because the person asked, which also asks for the key again.
pub fn sync_now(app: &App) {
    with(|sync| {
        sync.is_refused = false;
        sync.failures = 0;
    });
    crate::passwords::ask_again();
    sync(app);
}

/// The saved passwords, if they are synced.
fn unlocked(app: &App, choices: Choices) -> Result<Option<Unlocked<'static>>, Status> {
    if !choices.passwords {
        return Ok(None);
    }
    crate::passwords::unlocked(app).map(Some).map_err(|error| {
        log::warn!("Could not unlock the saved passwords: {error}");
        Status::Locked
    })
}

/// Sync after some seconds, instead of when that was planned before.
fn schedule(seconds: f64) {
    let timer = with(|sync| {
        sync.timer += 1;
        sync.timer
    });
    ui::after(seconds, move || {
        if with(|sync| sync.timer) == timer {
            crate::run_loop::defer(sync);
        }
    });
}

/// A sync that is going on.
#[derive(Clone, Copy)]
struct Run {
    epoch: u64,
    generation: u32,
    has_renewed: bool,
}

impl Run {
    /// Whether somebody logged in or out since this started.
    fn is_over(&self) -> bool {
        with(|sync| sync.epoch != self.epoch)
    }
}

fn sync(app: &App) {
    let Some(state) = state(app) else {
        set_status(app, Status::Off);
        return;
    };
    if !state.choices.any() {
        set_status(app, Status::Paused);
        return;
    }
    if with(|sync| sync.is_running) {
        with(|sync| sync.is_wanted = true);
        return;
    }
    // Without the passwords nothing of theirs could be taken in, so nothing is fetched either.
    let is_ready = load_key(app).and_then(|_| unlocked(app, state.choices));
    if let Err(status) = is_ready {
        set_status(app, status);
        return;
    }
    let run = with(|sync| {
        sync.is_running = true;
        sync.is_wanted = false;
        // This is the sync that the timer was for.
        sync.timer += 1;
        Run {
            epoch: sync.epoch,
            generation: state.generation,
            has_renewed: false,
        }
    });
    set_status(app, Status::Syncing);
    begin_run(app, run);
}

fn begin_run(app: &App, run: Run) {
    let done = move |app: &App, result: Result<Fetched, Problem>| {
        if run.is_over() {
            return;
        }
        match result {
            Ok(fetched) => received(app, run, fetched),
            Err(problem) => failed(app, run, problem),
        }
    };
    ask(app, |server, key, state| fetch(server, key, state), done);
}

fn received(app: &App, run: Run, fetched: Fetched) {
    with(|sync| sync.start_over_at = fetched.start_over_at);
    crate::run_loop::defer(crate::sync_settings::refresh);
    match take_in(app, |library, unlocked| library.receive(fetched, unlocked)) {
        Ok(changes) => send_round(app, run, changes, ROUNDS),
        Err(status) => stop(app, status),
    }
}

/// Let the library take something in, and show it if that changed anything.
fn take_in<T>(
    app: &App,
    action: impl FnOnce(&mut linktree::Library, Option<Unlocked>) -> Result<T, LibraryError>,
) -> Result<T, Status> {
    let before = app.settings();
    let choices = choices(app);
    let unlocked = unlocked(app, choices)?;
    let has_tees = choices.tees || choices.bookmarks;
    if has_tees {
        // What is being typed counts too.
        for window in app.windows() {
            window.save_note(app);
        }
    }
    let addresses = if has_tees { app.awake_addresses() } else { Vec::new() };
    let result = app.edit(|library| action(library, unlocked));
    // Pages in the background that went elsewhere on another Mac load again when they are shown.
    for (id, address) in addresses {
        let is_other = app
            .library
            .borrow()
            .tree()
            .get(id)
            .is_some_and(|node| node.url != address);
        if is_other {
            app.put_to_sleep(id);
        }
    }
    if app.settings() != before {
        app.settings_changed();
    }
    if choices.passwords {
        crate::passwords::synced(app);
    }
    result.map_err(|error| {
        log::error!("Could not read what is synced: {error}");
        Status::Unreadable
    })
}

fn send_round(app: &App, run: Run, changes: Vec<Change>, rounds: usize) {
    if changes.is_empty() || rounds == 0 {
        finished(app);
        return;
    }
    let done = move |app: &App, result: Result<SentChanges, Problem>| {
        if run.is_over() {
            return;
        }
        match result {
            Ok(sent) => match take_in(app, |library, unlocked| library.sent(sent, unlocked)) {
                Ok(changes) => send_round(app, run, changes, rounds - 1),
                Err(status) => stop(app, status),
            },
            Err(problem) => failed(app, run, problem),
        }
    };
    let job = move |server: &Supabase, key: &SyncKey, state: &SyncState| {
        send(server, key, &state.owner(), &changes, &mut random)
    };
    ask(app, job, done);
}

/// Stop until the person does something, as going on could delete what is on this Mac.
fn stop(app: &App, status: Status) {
    with(|sync| sync.is_running = false);
    set_status(app, status);
}

fn finished(app: &App) {
    let time = now();
    app.library
        .borrow_mut()
        .change_sync_state(|state| state.last_synced = Some(time));
    let is_wanted = with(|sync| {
        sync.is_running = false;
        sync.failures = 0;
        sync.is_wanted
    });
    set_status(app, Status::Synced(Some(time)));
    schedule(if is_wanted { 0.1 } else { BETWEEN });
}

fn failed(app: &App, mut run: Run, problem: Problem) {
    // The access may have ended early, or this Mac's clock be wrong. Try once with a new one.
    if problem == Problem::Stop(Stop::Server(ServerError::LoggedOut)) && !run.has_renewed {
        with(|sync| {
            if let Some(session) = &mut sync.session {
                session.expires = 0;
            }
        });
        run.has_renewed = true;
        begin_run(app, run);
        return;
    }
    with(|sync| sync.is_running = false);
    let is_rekeyed = state(app).is_some_and(|state| state.generation != run.generation);
    if is_rekeyed && problem == Problem::Stop(Stop::NewKeys) {
        // That was this Mac itself, meanwhile.
        schedule(0.1);
        return;
    }
    let status = match problem {
        Problem::Login(LoginError::Offline) |
        Problem::Stop(Stop::Server(ServerError::Offline)) => Status::Waiting,
        Problem::Login(LoginError::LoggedOut) |
        Problem::Stop(Stop::Server(ServerError::LoggedOut | ServerError::NoAccount)) => {
            Status::LogInAgain
        },
        Problem::Stop(Stop::NewKeys) => Status::NewPassword,
        Problem::Stop(Stop::OlderServer) => Status::OlderServer,
        Problem::Stop(Stop::Server(ServerError::Full | ServerError::TooLarge)) => Status::Full,
        _ => Status::Unreachable,
    };
    set_status(app, status);
    if matches!(status, Status::Waiting | Status::Unreachable | Status::Full) {
        let failures = with(|sync| {
            sync.failures += 1;
            sync.failures
        });
        schedule((60.0 * 2f64.powi((failures - 1).min(10))).min(AFTER_FAILURES));
    }
}

/// Ask the server for something as the person whose sync this is, with a session that lasts.
fn ask<T: Send + 'static, E: Into<Problem> + Send + 'static>(
    app: &App,
    job: impl FnOnce(&Supabase, &SyncKey, &SyncState) -> Result<T, E> + Send + 'static,
    done: impl FnOnce(&App, Result<T, Problem>) + 'static,
) {
    let (Some(project), Some(state)) = (network::project(), state(app)) else {
        done(app, Err(Problem::Cancelled));
        return;
    };
    let key = match load_key(app) {
        Ok(key) => key,
        Err(_) => {
            done(app, Err(Problem::Keychain));
            return;
        },
    };
    with_access(app, &project, &key, &state, move |app, access| {
        let access = match access {
            Ok(access) => access,
            Err(error) => {
                done(app, Err(error.into()));
                return;
            },
        };
        // Something may have changed while the session was renewed.
        let (Some(project), Some(state)) = (network::project(), self::state(app)) else {
            done(app, Err(Problem::Cancelled));
            return;
        };
        let Ok(key) = load_key(app) else {
            done(app, Err(Problem::Keychain));
            return;
        };
        work(
            move || job(&Supabase::new(project, access), &key, &state).map_err(Into::into),
            done,
        );
    });
}

/// The access token, if it works for another minute at least.
fn fresh_access() -> Option<String> {
    with(|sync| {
        let session = sync.session.as_ref()?;
        (session.expires > now() + 60_000).then(|| session.access.clone())
    })
}

/// Get an access token that works for a while. A new session is saved before it is used, as the
/// refresh token of the last one no longer works then.
fn with_access(
    app: &App,
    project: &Project,
    key: &SyncKey,
    state: &SyncState,
    done: impl FnOnce(&App, Result<String, LoginError>) + 'static,
) {
    if let Some(access) = fresh_access() {
        done(app, Ok(access));
        return;
    }
    let Ok(refresh) = key.open_session(&state.session) else {
        done(app, Err(LoginError::LoggedOut));
        return;
    };
    let project = project.clone();
    let epoch = with(|sync| sync.epoch);
    work(
        move || network::renew(&project, &refresh),
        move |app, session| {
            let access = match session {
                // Keep it also if somebody began to log in meanwhile. They may cancel that, and
                // the last session no longer works.
                Ok(session) if self::state(app).is_some_and(|state| state.user == session.user) => {
                    let access = session.access.clone();
                    keep_session(app, session);
                    Ok(access)
                },
                Ok(session) => {
                    end_session(session);
                    return;
                },
                // Something else may have renewed the session just before.
                Err(LoginError::LoggedOut) => fresh_access().ok_or(LoginError::LoggedOut),
                Err(error) => Err(error),
            };
            if with(|sync| sync.epoch) == epoch {
                done(app, access);
            }
        },
    );
}

/// Use a session from now on, and keep what gets the next one.
fn keep_session(app: &App, session: Session) {
    if let Some(key) = with(|sync| sync.key.as_ref().map(copy_of)) {
        let sealed = key.seal_session(&session.refresh, &mut random);
        app.library
            .borrow_mut()
            .change_sync_state(|state| state.session = sealed);
    }
    with(|sync| sync.session = Some(session));
}

// Logging in.

/// Have a code sent.
pub fn send_code(email: String, done: impl FnOnce(&App, Result<(), Problem>) + 'static) {
    let project = network::project();
    work(
        move || {
            let project = project.ok_or(LoginError::Unavailable)?;
            network::send_code(&project, &email)
        },
        move |app, sent| done(app, sent.map_err(Into::into)),
    );
}

/// Log in with the code, and see whether there is something to unlock.
pub fn log_in(
    email: String,
    code: String,
    done: impl FnOnce(&App, Result<LoggedIn, Problem>) + 'static,
) {
    let project = network::project();
    // The code works only once, so if just the account could not be read last time, the login
    // goes on from there.
    let earlier = with(|sync| {
        let login = sync.login.as_mut().filter(|login| login.is_unread)?;
        login.session.take_if(|session| session.email == email && session.expires > now())
    });
    let epoch = start_login();
    work(
        move || {
            let project = project.ok_or(LoginError::Unavailable)?;
            let session = match earlier {
                Some(session) => session,
                None => network::log_in(&project, &email, &code)?,
            };
            let account = Supabase::new(project, session.access.clone()).account();
            Ok::<_, Problem>((session, account))
        },
        move |app, result| {
            let (session, account) = match result {
                Ok(result) => result,
                Err(problem) => {
                    done(app, Err(problem));
                    return;
                },
            };
            let found = match &account {
                Ok(Some(_)) => Ok(LoggedIn::Existing),
                Ok(None) => Ok(LoggedIn::New),
                Err(error) => Err((*error).into()),
            };
            let session = with(|sync| match &mut sync.login {
                Some(login) if sync.epoch == epoch => {
                    login.session = Some(session);
                    login.is_unread = account.is_err();
                    login.account = account.ok().flatten();
                    None
                },
                _ => Some(session),
            });
            match session {
                Some(session) => {
                    end_session(session);
                    done(app, Err(Problem::Cancelled));
                },
                None => done(app, found),
            }
        },
    );
}

/// Forget an earlier login, and begin another.
fn start_login() -> u64 {
    cancel();
    with(|sync| {
        sync.login = Some(Login::default());
        sync.begin_epoch()
    })
}

/// End a session on the server, without waiting for it.
fn end_session(session: Session) {
    if let Some(project) = network::project() {
        work(
            move || network::log_out(&project, &session.access, false),
            |_, _| {},
        );
    }
}

/// End the session that this Mac had until now, as another takes its place.
fn end_last_session(app: &App) {
    let last = with(|sync| sync.session.take());
    if let Some(session) = last.filter(|session| session.expires > now()) {
        end_session(session);
        return;
    }
    let (Some(project), Some(state)) = (network::project(), state(app)) else {
        return;
    };
    let refresh = with(|sync| sync.key.as_ref()?.open_session(&state.session).ok());
    if let Some(refresh) = refresh {
        work(
            move || {
                let session = network::renew(&project, &refresh).ok()?;
                network::log_out(&project, &session.access, false).ok()
            },
            |_, _| {},
        );
    }
}

/// Stop logging in, and leave no trace of it.
pub fn cancel() {
    let login = with(|sync| {
        let login = sync.login.take();
        if login.is_some() {
            sync.begin_epoch();
        }
        login
    });
    if let Some(login) = login {
        if let Some(session) = login.session {
            end_session(session);
        }
        // A sync that this interrupted starts again.
        schedule(0.1);
    }
}

/// Do something with a secret on the worker thread, and then, if the login is still going on,
/// with the login.
fn during_login<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, Problem> + Send + 'static,
    then: impl FnOnce(&mut Login, T) + 'static,
    done: impl FnOnce(&App, Result<(), Problem>) + 'static,
) {
    let epoch = with(|sync| sync.epoch);
    work(job, move |app, result| {
        let result = result.and_then(|result| {
            with(|sync| match &mut sync.login {
                Some(login) if sync.epoch == epoch => {
                    then(login, result);
                    Ok(())
                },
                _ => Err(Problem::Cancelled),
            })
        });
        done(app, result);
    });
}

/// What is known about somebody who is logged in but has not unlocked anything yet.
fn login_details() -> Option<(String, String, Option<Account>)> {
    with(|sync| {
        let login = sync.login.as_ref()?;
        let session = login.session.as_ref()?;
        let access = session.access.clone();
        Some((session.user.clone(), access, login.account.clone()))
    })
}

/// Make the keys of a new account. The server hears of them in [`begin`].
pub fn create(password: Zeroizing<String>, done: impl FnOnce(&App, Result<[u8; 16], Problem>) + 'static) {
    let details = login_details();
    let code = new_recovery_code(&mut random);
    during_login(
        move || {
            let (user, ..) = details.ok_or(Problem::Cancelled)?;
            let owner = Owner {
                user,
                generation: 1,
            };
            let key = SyncKey::new(&mut random);
            let keys = NewKeys {
                write_key: key.write_key(),
                wrap: key.wrap_with_password(&password, &owner, &mut random),
                key_by_recovery: Some(key.wrap_with_recovery(&code, &owner, &mut random)),
            };
            Ok((key, keys))
        },
        |login, (key, keys)| {
            login.key = Some(key);
            login.new_keys = Some(keys);
        },
        move |app, result| done(app, result.map(|()| code)),
    );
}

/// Whether to keep the recovery code of a new account.
pub fn use_recovery_code(is_used: bool) {
    with(|sync| {
        let keys = sync.login.as_mut().and_then(|login| login.new_keys.as_mut());
        if let Some(keys) = keys.filter(|_| !is_used) {
            keys.key_by_recovery = None;
        }
    });
}

/// Unlock an account with its password.
pub fn unlock(password: Zeroizing<String>, done: impl FnOnce(&App, Result<(), Problem>) + 'static) {
    let details = login_details();
    during_login(
        move || {
            let account = details.and_then(|(.., account)| account);
            let account = account.ok_or(Problem::Cancelled)?;
            Ok(SyncKey::from_password(&password, &account.owner, &account.wrap)?)
        },
        |login, key| login.key = Some(key),
        done,
    );
}

/// Unlock an account with its recovery code, and give it a new password.
pub fn unlock_with_recovery(
    code: [u8; 16],
    password: Zeroizing<String>,
    done: impl FnOnce(&App, Result<(), Problem>) + 'static,
) {
    let details = login_details();
    let project = network::project();
    during_login(
        move || {
            let (_, access, account) = details.ok_or(Problem::Cancelled)?;
            let account = account.ok_or(Problem::Cancelled)?;
            let project = project.ok_or(Problem::Cancelled)?;
            let wrapped = account
                .key_by_recovery
                .ok_or(Problem::Secret(KeyError::WrongSecret))?;
            let key = SyncKey::from_recovery(&code, &account.owner, &wrapped)?;
            let wrap = key.wrap_with_password(&password, &account.owner, &mut random);
            let server = Supabase::new(project, access);
            server.change_keys(&key.write_key(), Some(&wrap), None)?;
            Ok(key)
        },
        |login, key| login.key = Some(key),
        done,
    );
}

/// Whether this Mac already syncs with the account that is being logged in to, so that there is
/// nothing to choose. If somebody started over since, the account has the same user, but nothing
/// that this Mac knows about it is true any more.
pub fn is_known(app: &App) -> bool {
    let Some(state) = state(app) else {
        return false;
    };
    with(|sync| {
        let Some((login, account)) = sync
            .login
            .as_ref()
            .and_then(|login| Some((login, login.account.as_ref()?)))
        else {
            return false;
        };
        // The session of this Mac is encrypted with the key it knew.
        let is_same_key = login.key.as_ref().is_none_or(|key| {
            state.session.is_empty() || key.open_session(&state.session).is_ok()
        });
        // A new key after logging out other Macs has a higher number, and goes on counting.
        let is_later = account.owner.generation > state.generation &&
            account.revision >= state.highest;
        account.owner.user == state.user && (is_same_key || is_later)
    })
}

/// Start syncing with the account that was unlocked. If another Mac made the account meanwhile,
/// this fails with [`ServerError::Exists`], and the login goes on with unlocking it.
pub fn begin(app: &App, choices: Choices, done: impl FnOnce(&App, Result<(), Problem>) + 'static) {
    let new_keys = with(|sync| sync.login.as_ref().and_then(|login| login.new_keys.clone()));
    let Some(keys) = new_keys else {
        done(app, go_through(app, choices));
        return;
    };
    let details = login_details();
    let project = network::project();
    during_login(
        move || {
            let (_, access, _) = details.ok_or(Problem::Cancelled)?;
            let server = Supabase::new(project.ok_or(Problem::Cancelled)?, access);
            let created = server.create(&keys);
            let account = server.account()?;
            // An answer can get lost, so what counts is whose keys the account has.
            let is_ours = account.as_ref().is_some_and(|account| account.wrap == keys.wrap);
            match (account, created) {
                (None, created) => Err(created.err().unwrap_or(ServerError::NoAccount).into()),
                (account, _) => Ok((is_ours, account)),
            }
        },
        |login, (is_ours, account)| {
            login.account = account;
            login.new_keys = None;
            login.is_created = is_ours;
            if !is_ours {
                login.key = None;
            }
        },
        move |app, result| {
            let is_ours = with(|sync| {
                sync.login
                    .as_ref()
                    .is_some_and(|login| login.key.is_some())
            });
            let result = match result {
                Ok(()) if !is_ours => Err(ServerError::Exists.into()),
                Ok(()) => go_through(app, choices),
                Err(problem) => Err(problem),
            };
            done(app, result);
        },
    );
}

/// Keep what logging in found out, and sync for the first time.
fn go_through(app: &App, choices: Choices) -> Result<(), Problem> {
    let is_created = with(|sync| sync.login.as_ref().is_some_and(|login| login.is_created));
    let is_known = is_known(app) && !is_created;
    let unlocked = match is_known {
        true => None,
        false => {
            crate::passwords::ask_again();
            unlocked(app, choices).map_err(|_| Problem::Keychain)?
        },
    };
    let is_ready = with(|sync| {
        sync.login.as_ref().is_some_and(|login| {
            login.session.is_some() && login.account.is_some() && login.key.is_some()
        })
    });
    let login = with(|sync| sync.login.take_if(|_| is_ready)).ok_or(Problem::Cancelled)?;
    let (Some(session), Some(account), Some(key)) = (login.session, login.account, login.key)
    else {
        return Err(Problem::Cancelled);
    };
    if key_store::write(app, key_store::SYNC, key.bytes()).is_err() {
        with(|sync| {
            sync.login = Some(Login {
                session: Some(session),
                account: Some(account),
                key: Some(key),
                new_keys: None,
                is_unread: false,
                is_created,
            });
        });
        return Err(Problem::Keychain);
    }
    end_last_session(app);
    {
        let mut library = app.library.borrow_mut();
        match is_known {
            true => library.rekeyed(account.owner.generation),
            false => {
                library.leave();
                let mut device = [0; 8];
                random(&mut device);
                let state = SyncState {
                    user: account.owner.user,
                    email: session.email.clone(),
                    device: device.map(|byte| format!("{byte:02x}")).concat(),
                    generation: account.owner.generation,
                    choices,
                    ..Default::default()
                };
                library.join(state, unlocked);
            },
        }
    }
    with(|sync| {
        sync.begin_epoch();
        sync.is_refused = false;
        sync.failures = 0;
        sync.key = Some(key);
    });
    keep_session(app, session);
    sync(app);
    Ok(())
}

// Once it is on.

/// Sync only what is chosen on this Mac. Fails if that is passwords, and macOS does not give out
/// their key.
pub fn choose(app: &App, choices: Choices) -> Result<(), Problem> {
    crate::passwords::ask_again();
    let unlocked = match unlocked(app, choices) {
        Ok(unlocked) => unlocked,
        Err(_) => return Err(Problem::Keychain),
    };
    app.library.borrow_mut().choose(choices, unlocked);
    sync(app);
    Ok(())
}

/// Unlock the account with another password from now on. Macs that sync already go on.
pub fn change_password(
    app: &App,
    password: Zeroizing<String>,
    done: impl FnOnce(&App, Result<(), Problem>) + 'static,
) {
    let job = move |server: &Supabase, key: &SyncKey, state: &SyncState| {
        let wrap = key.wrap_with_password(&password, &state.owner(), &mut random);
        server.change_keys(&key.write_key(), Some(&wrap), None)
    };
    ask(app, job, done);
}

/// Keep a recovery code that the server has already, whatever happens to the page meanwhile.
fn keep_code(user: &str, code: [u8; 16]) {
    with(|sync| sync.new_code = Some((user.to_owned(), code)));
}

/// The recovery code that the person has not seen yet.
pub fn unseen_code(app: &App) -> Option<[u8; 16]> {
    let user = state(app)?.user;
    with(|sync| sync.new_code.as_ref().filter(|(owner, _)| *owner == user).map(|(_, code)| *code))
}

/// The person has seen the new recovery code.
pub fn code_was_seen() {
    with(|sync| sync.new_code = None);
}

/// Make a recovery code. An earlier one no longer works.
pub fn change_recovery_code(
    app: &App,
    done: impl FnOnce(&App, Result<[u8; 16], Problem>) + 'static,
) {
    let job = move |server: &Supabase, key: &SyncKey, state: &SyncState| {
        let code = new_recovery_code(&mut random);
        let wrapped = key.wrap_with_recovery(&code, &state.owner(), &mut random);
        server.change_keys(&key.write_key(), None, Some(&wrapped))?;
        Ok::<_, ServerError>((state.user.clone(), code))
    };
    ask(app, job, |app, result| {
        let result = result.map(|(user, code)| {
            keep_code(&user, code);
            code
        });
        done(app, result);
    });
}

/// Shut out every other Mac with a new sync key, password and recovery code.
pub fn log_out_others(
    app: &App,
    password: Zeroizing<String>,
    done: impl FnOnce(&App, Result<[u8; 16], Problem>) + 'static,
) {
    let job = move |server: &Supabase, key: &SyncKey, state: &SyncState| {
        let code = new_recovery_code(&mut random);
        let new = replace_keys(server, key, state, &password, Some(&code), &mut random)?;
        // They cannot read or change anything any more in any case.
        if let Err(error) = server.end_other_sessions() {
            log::warn!("Could not end the other sessions: {error:?}");
        }
        Ok::<_, Stop>((new, code))
    };
    let epoch = with(|sync| sync.epoch);
    ask(app, job, move |app, result| {
        let result = result.and_then(|(new, code)| {
            keep_code(&new.owner.user, code);
            if with(|sync| sync.epoch) != epoch {
                return Err(Problem::Cancelled);
            }
            let is_kept = key_store::write(app, key_store::SYNC, new.key.bytes()).is_ok();
            app.library.borrow_mut().rekeyed(new.owner.generation);
            // The session is encrypted with the key, so it has to be saved again.
            let session = with(|sync| {
                sync.key = Some(new.key);
                sync.session.take()
            });
            if let Some(session) = session {
                keep_session(app, session);
            }
            schedule(0.1);
            if is_kept { Ok(code) } else { Err(Problem::Keychain) }
        });
        done(app, result);
    });
}

/// Stop syncing on this Mac. Settings and themes stay, here and in the account.
pub fn log_out(app: &App) {
    app.library.borrow_mut().leave();
    forget(app);
}

/// Go back to how this Mac was before it joined, and stop syncing.
pub fn undo_join(app: &App) {
    let before = app.settings();
    app.edit(linktree::Library::undo_join);
    if app.settings() != before {
        app.settings_changed();
    }
    forget(app);
}

/// Forget the key and the session.
fn forget(app: &App) {
    key_store::delete(app, key_store::SYNC);
    let session = with(|sync| {
        sync.begin_epoch();
        sync.timer += 1;
        sync.key = None;
        sync.start_over_at = None;
        sync.session.take()
    });
    if let Some(session) = session {
        end_session(session);
    }
    set_status(app, Status::Off);
}

/// Delete the account and everything on the server. Settings and themes stay on every Mac.
pub fn delete_account(app: &App, done: impl FnOnce(&App, Result<(), Problem>) + 'static) {
    let job = |server: &Supabase, key: &SyncKey, _: &SyncState| {
        server.delete_account(&key.write_key())
    };
    ask(app, job, |app, result| {
        if result.is_ok() {
            // The login is gone already.
            with(|sync| sync.session = None);
            log_out(app);
        }
        done(app, result);
    });
}

/// Ask to delete the synced copy without the password, or do it if a week went by since.
/// Afterwards the login goes on as for a new account if that is done.
pub fn start_over(
    is_finishing: bool,
    done: impl FnOnce(&App, Result<(), Problem>) + 'static,
) {
    let details = login_details();
    let project = network::project();
    during_login(
        move || {
            let (_, access, _) = details.ok_or(Problem::Cancelled)?;
            let server = Supabase::new(project.ok_or(Problem::Cancelled)?, access);
            match is_finishing {
                true => server.finish_start_over()?,
                false => server.request_start_over()?,
            }
            Ok(server.account()?)
        },
        |login, account| login.account = account,
        done,
    );
}

/// Keep the synced copy although somebody asked to delete it.
pub fn keep_data(app: &App, done: impl FnOnce(&App, Result<(), Problem>) + 'static) {
    let job = |server: &Supabase, key: &SyncKey, _: &SyncState| {
        server.cancel_start_over(&key.write_key())
    };
    ask(app, job, |app, result| {
        if result.is_ok() {
            with(|sync| sync.start_over_at = None);
        }
        done(app, result);
    });
}

/// Go on with a server that has an older copy, by sending it what this Mac has.
pub fn send_this_macs_data(app: &App) {
    match unlocked(app, choices(app)) {
        Ok(unlocked) => {
            app.library.borrow_mut().accept_older_server(unlocked);
            sync(app);
        },
        Err(status) => set_status(app, status),
    }
}

/// Noticing when there is internet again.
mod reachability {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};

    use block2::RcBlock;

    #[link(name = "Network", kind = "framework")]
    unsafe extern "C" {
        static _dispatch_main_q: c_void;
        fn nw_path_monitor_create() -> *mut c_void;
        fn nw_path_monitor_set_queue(monitor: *mut c_void, queue: *const c_void);
        fn nw_path_monitor_set_update_handler(
            monitor: *mut c_void,
            handler: &block2::DynBlock<dyn Fn(*mut c_void)>,
        );
        fn nw_path_monitor_start(monitor: *mut c_void);
        fn nw_path_get_status(path: *mut c_void) -> i32;
    }

    /// `nw_path_status_satisfied`.
    const SATISFIED: i32 = 1;

    /// Call `action` on the main thread whenever the Mac gets a connection, for as long as the app
    /// runs.
    pub fn watch(action: impl Fn() + 'static) {
        static WAS_THERE: AtomicBool = AtomicBool::new(true);
        let handler = RcBlock::new(move |path: *mut c_void| {
            // SAFETY: The path is valid while the block runs.
            let is_there = unsafe { nw_path_get_status(path) } == SATISFIED;
            if !WAS_THERE.swap(is_there, Ordering::Relaxed) && is_there {
                action();
            }
        });
        // SAFETY: These are used as Apple documents them. The monitor copies the block, calls it
        // on the main queue, and is never released.
        unsafe {
            let monitor = nw_path_monitor_create();
            if monitor.is_null() {
                return;
            }
            nw_path_monitor_set_queue(monitor, &raw const _dispatch_main_q);
            nw_path_monitor_set_update_handler(monitor, &handler);
            nw_path_monitor_start(monitor);
        }
    }
}
