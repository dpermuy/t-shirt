/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Requests to the sync server, which is a project on Supabase.
//!
//! They go through `NSURLSession` and not through curl, because other programs on the Mac can see
//! the arguments of a command. Every function here waits for the answer, so none of them may be
//! called on the main thread.

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::mpsc;
use std::time::Duration;

use block2::{DynBlock, RcBlock};
use linktree::sync::keys::{Owner, PasswordSettings, PasswordWrap};
use linktree::sync::server::{Account, NewKeys, Outgoing, Sealed, Sent, Server, ServerError};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, define_class, msg_send};
use objc2_foundation::{
    NSData, NSError, NSHTTPURLResponse, NSMutableURLRequest, NSString, NSURL, NSURLRequest,
    NSURLRequestCachePolicy, NSURLResponse, NSURLSession, NSURLSessionConfiguration,
    NSURLSessionDelegate, NSURLSessionTask, NSURLSessionTaskDelegate,
};
use serde_json::{Value, json};
use zeroize::Zeroize;

/// The project that everyone's data is in. The key says which project it is and is no secret:
/// what people may do is decided by the server's rules and their login.
const URL: &str = "https://dsbldkkjwdhmndyasszo.supabase.co";
const KEY: &str = "sb_publishable_JL4Ru6hmC0UOkbO-Dbypfw_ibkvj7g5";

/// How many records to ask for at once.
const PAGE: usize = 500;
/// How long to wait for an answer, in seconds.
const PATIENCE: f64 = 30.0;

/// Where the sync server is.
#[derive(Clone)]
pub struct Project {
    pub url: String,
    pub key: String,
}

/// The sync server, if this build has one.
pub fn project() -> Option<Project> {
    #[cfg(feature = "automation")]
    if let Ok(url) = std::env::var("T_SHIRT_SYNC_URL") {
        // An empty one stands for a build without a server.
        let key = std::env::var("T_SHIRT_SYNC_KEY").unwrap_or_else(|_| "test".to_owned());
        return (!url.is_empty()).then_some(Project { url, key });
    }
    (!URL.is_empty()).then(|| Project {
        url: URL.to_owned(),
        key: KEY.to_owned(),
    })
}

/// What shows the server who is asking.
pub struct Session {
    pub user: String,
    pub email: String,
    pub access: String,
    /// Gets the next session, once.
    pub refresh: String,
    /// When the access ends, in milliseconds since 1970 by this Mac's clock.
    pub expires: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoginError {
    Offline,
    Unavailable,
    /// The server is there but could not send the code, as when its email service refuses.
    NotSent,
    WrongCode,
    TooManyCodes,
    LoggedOut,
}

/// An email address as it was typed or pasted, if it looks like one.
pub fn clean_email(typed: &str) -> Option<String> {
    let email = typed.trim().to_lowercase();
    let (name, host) = email.split_once('@')?;
    let is_plain = !email.contains(|char: char| char.is_whitespace() || char.is_control());
    let has_host = host.contains('.') && !host.starts_with('.') && !host.ends_with('.');
    (is_plain && has_host && !name.is_empty() && !host.contains('@')).then_some(email)
}

/// A code as it was typed or pasted, if it can be one.
pub fn clean_code(typed: &str) -> Option<String> {
    let code: String = typed
        .chars()
        .filter(|char| !char.is_whitespace() && *char != '-')
        .collect();
    (code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit())).then_some(code)
}

/// What the server answered.
struct Answer {
    status: u16,
    /// The server's time, in milliseconds since 1970.
    time: Option<i64>,
    body: Vec<u8>,
}

/// Whether to send anything to an address. Tests may use a server on this Mac.
fn is_safe(url: &str, is_test: bool) -> bool {
    let Ok(url) = url::Url::parse(url) else {
        return false;
    };
    url.scheme() == "https" ||
        is_test && url.scheme() == "http" && url.host_str() == Some("127.0.0.1")
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this does not implement `Drop`.
    #[unsafe(super = NSObject)]
    #[name = "TSSyncSessionDelegate"]
    struct SessionDelegate;

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for SessionDelegate {}

    // SAFETY: There are no requirements.
    unsafe impl NSURLSessionDelegate for SessionDelegate {}

    // SAFETY: The method has the right signature.
    unsafe impl NSURLSessionTaskDelegate for SessionDelegate {
        /// The server never sends requests elsewhere, and what is in them must not end up there.
        #[unsafe(method(URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:))]
        fn redirect(
            &self,
            _: &NSURLSession,
            _: &NSURLSessionTask,
            _: &NSHTTPURLResponse,
            _: &NSURLRequest,
            done: &DynBlock<dyn Fn(*mut NSURLRequest)>,
        ) {
            done.call((std::ptr::null_mut(),));
        }
    }
);

// SAFETY: It has no state.
unsafe impl Send for SessionDelegate {}
// SAFETY: It has no state.
unsafe impl Sync for SessionDelegate {}

/// The session of all requests, which keeps no cookies and nothing on disk.
fn url_session() -> &'static NSURLSession {
    static SESSION: OnceLock<Retained<NSURLSession>> = OnceLock::new();
    SESSION.get_or_init(|| {
        let configuration = NSURLSessionConfiguration::ephemeralSessionConfiguration();
        configuration.setHTTPCookieStorage(None);
        configuration.setURLCache(None);
        configuration.setTimeoutIntervalForRequest(PATIENCE);
        configuration.setTimeoutIntervalForResource(2.0 * PATIENCE);
        let delegate = SessionDelegate::alloc().set_ivars(());
        // SAFETY: This is the right signature for `init`.
        let delegate: Retained<SessionDelegate> = unsafe { msg_send![super(delegate), init] };
        // SAFETY: Without a queue, the session makes one of its own.
        unsafe {
            NSURLSession::sessionWithConfiguration_delegate_delegateQueue(
                &configuration,
                Some(ProtocolObject::from_ref(&*delegate)),
                None,
            )
        }
    })
}

/// Send a request and wait for the answer, or for nothing if there is none.
fn request(
    project: &Project,
    method: &str,
    path: &str,
    access: Option<&str>,
    body: Option<&Value>,
) -> Option<Answer> {
    debug_assert!(objc2::MainThreadMarker::new().is_none() || cfg!(test));
    if !is_safe(&project.url, cfg!(any(test, feature = "automation"))) {
        log::error!("The address of the sync server is not safe");
        return None;
    }
    let url = NSURL::URLWithString(&NSString::from_str(&format!("{}{path}", project.url)))?;
    let request = NSMutableURLRequest::requestWithURL(&url);
    request.setHTTPMethod(&NSString::from_str(method));
    request.setCachePolicy(NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData);
    let set = |name: &str, value: &str| {
        let (name, value) = (NSString::from_str(name), NSString::from_str(value));
        request.setValue_forHTTPHeaderField(Some(&value), &name);
    };
    set("apikey", &project.key);
    if let Some(access) = access {
        set("Authorization", &format!("Bearer {access}"));
    }
    if let Some(body) = body {
        set("Content-Type", "application/json");
        request.setHTTPBody(Some(&NSData::with_bytes(body.to_string().as_bytes())));
    }
    let (sender, receiver) = mpsc::channel();
    let done = RcBlock::new(
        move |data: *mut NSData, response: *mut NSURLResponse, error: *mut NSError| {
            // SAFETY: These are valid or null while the block runs.
            let (data, response, error) =
                unsafe { (data.as_ref(), response.as_ref(), error.as_ref()) };
            if let Some(error) = error {
                // The address in the description has no secrets.
                log::info!("The sync server did not answer: {}", error.code());
            }
            let response =
                response.and_then(|response| response.downcast_ref::<NSHTTPURLResponse>());
            let answer = response.filter(|_| error.is_none()).map(|response| {
                let date = response.valueForHTTPHeaderField(&NSString::from_str("Date"));
                Answer {
                    status: u16::try_from(response.statusCode()).unwrap_or(0),
                    time: date.and_then(|date| read_date(&date.to_string())),
                    body: data.map(NSData::to_vec).unwrap_or_default(),
                }
            });
            let _ = sender.send(answer);
        },
    );
    // SAFETY: The block only holds one end of a channel, which may be used on any thread.
    let task = unsafe { url_session().dataTaskWithRequest_completionHandler(&request, &done) };
    task.resume();
    receiver
        .recv_timeout(Duration::from_secs_f64(3.0 * PATIENCE))
        .ok()
        .flatten()
}

/// What an answer says.
fn read(answer: &Answer) -> Result<Value, ServerError> {
    let body = || serde_json::from_slice::<Value>(&answer.body);
    match answer.status {
        200..=299 if answer.body.is_empty() => Ok(Value::Null),
        200..=299 => body().map_err(|_| ServerError::Unexpected),
        401 => Err(ServerError::LoggedOut),
        429 => Err(ServerError::TooMany),
        500.. => Err(ServerError::Unavailable),
        _ => {
            let body = body().unwrap_or_default();
            Err(match body["message"].as_str().unwrap_or_default() {
                "no_account" => ServerError::NoAccount,
                "exists" => ServerError::Exists,
                "wrong_key" => ServerError::WrongKey,
                "old_generation" => ServerError::OldGeneration,
                "changed" => ServerError::Changed,
                "too_large" => ServerError::TooLarge,
                "full" => ServerError::Full,
                "too_many" => ServerError::TooMany,
                "too_early" => ServerError::TooEarly,
                _ => {
                    log::warn!("The sync server refused with {}", answer.status);
                    ServerError::Unexpected
                },
            })
        },
    }
}

/// Read a date as it is written in HTTP headers, such as `Sun, 06 Nov 1994 08:49:37 GMT`, in
/// milliseconds since 1970.
fn read_date(text: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = text.split_once(", ")?.1.split([' ', ':']);
    let mut number = || parts.next()?.parse::<i64>().ok();
    let day = number()?;
    let month = {
        let name = parts.next()?;
        MONTHS.iter().position(|month| *month == name)? as i64 + 1
    };
    let mut number = || parts.next()?.parse::<i64>().ok();
    let (year, hour, minute, second) = (number()?, number()?, number()?, number()?);
    // Count years from March, so that a leap day comes last.
    let (year, month) = match month > 2 {
        true => (year, month - 3),
        false => (year - 1, month + 9),
    };
    let leap_days = year / 4 - year / 100 + year / 400;
    let days = 365 * year + leap_days + (153 * month + 2) / 5 + day - 1 - 719_468;
    Some((((days * 24 + hour) * 60 + minute) * 60 + second) * 1000)
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as i64)
}

/// Ask for something about logging in.
fn auth(project: &Project, path: &str, body: &Value) -> Result<Value, LoginError> {
    let path = format!("/auth/v1/{path}");
    let answer = request(project, "POST", &path, None, Some(body)).ok_or(LoginError::Offline)?;
    match answer.status {
        429 => Err(LoginError::TooManyCodes),
        400..=499 => Err(LoginError::WrongCode),
        _ => read(&answer).map_err(|_| LoginError::Unavailable),
    }
}

/// Have a code sent to an email address.
pub fn send_code(project: &Project, email: &str) -> Result<(), LoginError> {
    let body = json!({"email": email, "create_user": true});
    auth(project, "otp", &body)
        .map(|_| ())
        .map_err(|error| match error {
            LoginError::WrongCode | LoginError::Unavailable => LoginError::NotSent,
            error => error,
        })
}

/// Log in with the code that was sent.
pub fn log_in(project: &Project, email: &str, code: &str) -> Result<Session, LoginError> {
    let body = json!({"type": "email", "email": email, "token": code});
    read_session(&auth(project, "verify", &body)?)
}

/// Get a new session for the last one's refresh token, which no longer works after that.
pub fn renew(project: &Project, refresh: &str) -> Result<Session, LoginError> {
    let body = json!({"refresh_token": refresh});
    let session = auth(project, "token?grant_type=refresh_token", &body);
    read_session(&session.map_err(|error| match error {
        LoginError::WrongCode => LoginError::LoggedOut,
        LoginError::TooManyCodes => LoginError::Unavailable,
        error => error,
    })?)
}

fn read_session(answer: &Value) -> Result<Session, LoginError> {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let lasts = answer["expires_in"].as_i64().unwrap_or(3600);
    let session = || {
        Some(Session {
            user: text(&answer["user"]["id"])?,
            email: text(&answer["user"]["email"])?,
            access: text(&answer["access_token"])?,
            refresh: text(&answer["refresh_token"])?,
            expires: now() + lasts * 1000,
        })
    };
    session().ok_or(LoginError::Unavailable)
}

/// End this session, or all others of the person.
pub fn log_out(project: &Project, access: &str, others_only: bool) -> Result<(), ServerError> {
    let scope = if others_only { "others" } else { "local" };
    let path = format!("/auth/v1/logout?scope={scope}");
    let answer = request(project, "POST", &path, Some(access), None);
    read(&answer.ok_or(ServerError::Offline)?).map(|_| ())
}

/// The sync server, for somebody who is logged in.
pub struct Supabase {
    project: Project,
    access: String,
    time: Cell<Option<i64>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.access.zeroize();
        self.refresh.zeroize();
    }
}

impl Drop for Supabase {
    fn drop(&mut self) {
        self.access.zeroize();
    }
}

impl Supabase {
    pub fn new(project: Project, access: String) -> Self {
        Self {
            project,
            access,
            time: Cell::new(None),
        }
    }

    fn ask(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, ServerError> {
        let answer = request(&self.project, method, path, Some(&self.access), body)
            .ok_or(ServerError::Offline)?;
        self.time.set(answer.time.or(self.time.get()));
        read(&answer)
    }

    /// Log out every other Mac.
    pub fn end_other_sessions(&self) -> Result<(), ServerError> {
        log_out(&self.project, &self.access, true)
    }

    fn call(&self, name: &str, arguments: &Value) -> Result<Value, ServerError> {
        self.ask("POST", &format!("/rest/v1/rpc/{name}"), Some(arguments))
    }
}

/// Ask for pages of records until one is not full.
fn all_pages(
    mut after: i64,
    page: impl Fn(i64, usize) -> Result<Vec<Sealed>, ServerError>,
) -> Result<Vec<Sealed>, ServerError> {
    let mut all = Vec::new();
    loop {
        let records = page(after, PAGE)?;
        let is_last = records.len() < PAGE;
        after = records.last().map_or(after, |record| record.revision);
        all.extend(records);
        if is_last {
            return Ok(all);
        }
    }
}

fn read_record(record: &Value) -> Option<Sealed> {
    let revision = record["revision"].as_i64()?;
    // The server has no such record any more if the revision is 0.
    let generation = record["key_generation"].as_u64().unwrap_or_default();
    Some(Sealed {
        name: record["name"].as_str()?.to_owned(),
        revision,
        generation: u32::try_from(generation).ok()?,
        sealed: record["sealed"].as_str().unwrap_or_default().to_owned(),
    })
}

/// Read a list, all of it or nothing.
fn read_all<T>(list: &Value, read: impl Fn(&Value) -> Option<T>) -> Result<Vec<T>, ServerError> {
    list.as_array()
        .and_then(|list| list.iter().map(read).collect())
        .ok_or(ServerError::Unexpected)
}

fn read_account(account: &Value) -> Option<Account> {
    let text = |name: &str| account[name].as_str().map(str::to_owned);
    let settings = &account["password_settings"];
    let number = |value: &Value| u32::try_from(value.as_u64()?).ok();
    Some(Account {
        owner: Owner {
            user: text("user_id")?,
            generation: number(&account["key_generation"])?,
        },
        revision: account["revision"].as_i64()?,
        wrap: PasswordWrap {
            salt: text("password_salt")?,
            settings: PasswordSettings {
                memory_kib: number(&settings["memory_kib"])?,
                passes: number(&settings["passes"])?,
                lanes: number(&settings["lanes"])?,
            },
            key: text("key_by_password")?,
        },
        key_by_recovery: text("key_by_recovery"),
        start_over_at: account["start_over_at"].as_i64(),
    })
}

/// Arguments that several functions of the server take.
fn key_arguments(wrap: Option<&PasswordWrap>, key_by_recovery: Option<&str>) -> Value {
    json!({
        "password_salt": wrap.map(|wrap| &wrap.salt),
        "password_settings": wrap.map(|wrap| json!(wrap.settings)),
        "key_by_password": wrap.map(|wrap| &wrap.key),
        "key_by_recovery": key_by_recovery,
    })
}

impl Server for Supabase {
    fn now(&self) -> i64 {
        self.time.get().unwrap_or_else(now)
    }

    fn account(&self) -> Result<Option<Account>, ServerError> {
        // The server shows people only their own.
        let path = "/rest/v1/accounts?select=user_id,key_generation,revision,password_salt,\
                    password_settings,key_by_password,key_by_recovery,start_over_at";
        let accounts = read_all(&self.ask("GET", path, None)?, read_account)?;
        Ok(accounts.into_iter().next())
    }

    fn records_after(&self, revision: i64) -> Result<Vec<Sealed>, ServerError> {
        all_pages(revision, |after, limit| {
            let path = format!(
                "/rest/v1/records?select=name,revision,key_generation,sealed&revision=gt.{after}\
                 &order=revision.asc&limit={limit}"
            );
            read_all(&self.ask("GET", &path, None)?, read_record)
        })
    }

    fn create(&self, keys: &NewKeys) -> Result<(), ServerError> {
        let mut arguments = key_arguments(Some(&keys.wrap), keys.key_by_recovery.as_deref());
        arguments["write_key"] = json!(keys.write_key);
        self.call("create_account", &arguments).map(|_| ())
    }

    fn put(
        &self,
        write_key: &str,
        generation: u32,
        records: &[Outgoing],
    ) -> Result<Sent, ServerError> {
        let records: Vec<_> = records
            .iter()
            .map(|record| {
                json!({
                    "name": record.name,
                    "based_on": record.based_on,
                    "sealed": record.sealed,
                })
            })
            .collect();
        let arguments = json!({
            "write_key": write_key,
            "key_generation": generation,
            "records": records,
        });
        let sent = self.call("put_records", &arguments)?;
        Ok(Sent {
            stored: read_all(&sent["stored"], |record| {
                Some((record["name"].as_str()?.to_owned(), record["revision"].as_i64()?))
            })?,
            refused: read_all(&sent["refused"], read_record)?,
        })
    }

    fn change_keys(
        &self,
        write_key: &str,
        wrap: Option<&PasswordWrap>,
        key_by_recovery: Option<&str>,
    ) -> Result<(), ServerError> {
        let mut arguments = key_arguments(wrap, key_by_recovery);
        arguments["write_key"] = json!(write_key);
        self.call("change_keys", &arguments).map(|_| ())
    }

    fn replace(
        &self,
        write_key: &str,
        keys: &NewKeys,
        based_on: i64,
        records: &[(String, String)],
    ) -> Result<i64, ServerError> {
        let mut arguments = key_arguments(Some(&keys.wrap), keys.key_by_recovery.as_deref());
        let records: Vec<_> = records
            .iter()
            .map(|(name, sealed)| json!({"name": name, "sealed": sealed}))
            .collect();
        arguments["write_key"] = json!(write_key);
        arguments["new_write_key"] = json!(keys.write_key);
        arguments["based_on"] = json!(based_on);
        arguments["records"] = json!(records);
        let replaced = self.call("replace_everything", &arguments)?;
        replaced["revision"].as_i64().ok_or(ServerError::Unexpected)
    }

    fn request_start_over(&self) -> Result<(), ServerError> {
        self.call("request_start_over", &json!({})).map(|_| ())
    }

    fn cancel_start_over(&self, write_key: &str) -> Result<(), ServerError> {
        self.call("cancel_start_over", &json!({"write_key": write_key}))
            .map(|_| ())
    }

    fn finish_start_over(&self) -> Result<(), ServerError> {
        self.call("finish_start_over", &json!({})).map(|_| ())
    }

    fn delete_account(&self, write_key: &str) -> Result<(), ServerError> {
        let arguments = json!({"write_key": write_key});
        self.ask("POST", "/functions/v1/delete-account", Some(&arguments))
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use linktree::sync::keys::{PASSWORD_SETTINGS, SyncKey};
    use serde_json::json;

    use super::*;

    #[test]
    fn cleans_what_people_type() {
        let ana = Some("ana@example.com".to_owned());
        assert_eq!(clean_email(" Ana@Example.COM "), ana);
        assert_eq!(clean_email("ana@example.com\n"), ana);
        for wrong in [
            "",
            "ana@",
            "@example.com",
            "ana example.com",
            "a na@example.com",
            "a@b@c.d",
            "ana@example",
        ] {
            assert_eq!(clean_email(wrong), None, "{wrong}");
        }
        let code = Some("123456".to_owned());
        assert_eq!(clean_code("123 456"), code);
        assert_eq!(clean_code(" 123-456\n"), code);
        for wrong in ["", "12345", "1234567", "12345a", "１２３４５６"] {
            assert_eq!(clean_code(wrong), None, "{wrong}");
        }
    }

    fn answer(status: u16, body: &str) -> Answer {
        Answer {
            status,
            time: None,
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn reads_answers() {
        let error = |status, body: &str| read(&answer(status, body)).err();
        assert_eq!(read(&answer(200, r#"{"a": 1}"#)), Ok(json!({"a": 1})));
        assert_eq!(read(&answer(204, "")), Ok(Value::Null));
        assert_eq!(error(200, "<html>"), Some(ServerError::Unexpected));
        assert_eq!(error(302, ""), Some(ServerError::Unexpected));
        assert_eq!(error(401, "{}"), Some(ServerError::LoggedOut));
        assert_eq!(error(429, "{}"), Some(ServerError::TooMany));
        assert_eq!(error(404, "{}"), Some(ServerError::Unexpected));
        for status in [500, 503, 540] {
            assert_eq!(error(status, "<html>"), Some(ServerError::Unavailable));
        }
        for (message, expected) in [
            ("no_account", ServerError::NoAccount),
            ("exists", ServerError::Exists),
            ("wrong_key", ServerError::WrongKey),
            ("old_generation", ServerError::OldGeneration),
            ("changed", ServerError::Changed),
            ("too_large", ServerError::TooLarge),
            ("full", ServerError::Full),
            ("too_many", ServerError::TooMany),
            ("too_early", ServerError::TooEarly),
            ("nonsense", ServerError::Unexpected),
        ] {
            let body = json!({"code": "P0001", "message": message}).to_string();
            assert_eq!(error(400, &body), Some(expected));
        }
    }

    #[test]
    fn reads_the_time() {
        assert_eq!(read_date("Sun, 06 Nov 1994 08:49:37 GMT"), Some(784_111_777_000));
        assert_eq!(read_date("Tue, 29 Feb 2028 00:00:00 GMT"), Some(1_835_395_200_000));
        assert_eq!(read_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        for wrong in ["", "yesterday", "Sun, 06 Foo 1994 08:49:37 GMT", "Sun, 06 Nov 1994"] {
            assert_eq!(read_date(wrong), None);
        }
    }

    #[test]
    fn fetches_in_pages() {
        let asked = std::cell::RefCell::new(Vec::new());
        // 1,100 records, with holes in their revisions.
        let records = all_pages(7, |after, limit| {
            asked.borrow_mut().push((after, limit));
            Ok((1..=1100)
                .map(|index| index * 3)
                .filter(|revision| *revision > after)
                .take(limit)
                .map(|revision| Sealed {
                    name: revision.to_string(),
                    revision,
                    generation: 1,
                    sealed: String::new(),
                })
                .collect())
        })
        .unwrap();
        assert_eq!(records.len(), 1098);
        assert!(records.is_sorted_by_key(|record| record.revision));
        assert_eq!(asked.into_inner(), [(7, 500), (1506, 500), (3006, 500)]);
        let failed = all_pages(0, |_, _| Err(ServerError::Offline));
        assert_eq!(failed, Err(ServerError::Offline));
    }

    #[test]
    fn only_talks_to_safe_servers() {
        assert!(is_safe("https://abc.supabase.co", false));
        assert!(is_safe("http://127.0.0.1:8000", true));
        for wrong in ["http://127.0.0.1:8000", "http://example.com", "file:///etc", ""] {
            assert!(!is_safe(wrong, false), "{wrong}");
        }
        assert!(!is_safe("http://127.0.0.1.example.com", true));
        assert!(!is_safe("http://example.com", true));
    }

    /// Needs `T_SHIRT_SYNC_URL`, as printed by `server/test/pretend_server.ts`.
    #[test]
    #[ignore = "needs the pretend server"]
    fn talks_to_the_pretend_server() {
        let project = Project {
            url: std::env::var("T_SHIRT_SYNC_URL").unwrap(),
            key: "anon".to_owned(),
        };
        let email = "rust@example.com";
        assert_eq!(send_code(&project, email), Ok(()));
        let wrong = log_in(&project, email, "000000");
        assert_eq!(wrong.err(), Some(LoginError::WrongCode));
        let session = log_in(&project, email, "123456").ok().unwrap();
        assert_eq!(session.email, email);
        let old = session.refresh.clone();
        let session = renew(&project, &old).ok().unwrap();
        assert_eq!(renew(&project, &old).err(), Some(LoginError::LoggedOut));

        let server = Supabase::new(project.clone(), session.access.clone());
        assert_eq!(server.account(), Ok(None));
        let mut next = 0;
        let mut random = |bytes: &mut [u8]| {
            next += 1;
            bytes.fill(next);
        };
        let key = SyncKey::new(&mut random);
        let wrap = PasswordWrap {
            salt: "c2FsdA==".to_owned(),
            settings: PASSWORD_SETTINGS,
            key: "wrapped".to_owned(),
        };
        let mut keys = NewKeys {
            write_key: key.write_key(),
            wrap: wrap.clone(),
            key_by_recovery: None,
        };
        assert_eq!(server.create(&keys), Ok(()));
        assert_eq!(server.create(&keys), Err(ServerError::Exists));
        let account = server.account().unwrap().unwrap();
        assert_eq!((account.revision, &account.wrap), (0, &wrap));
        assert_eq!(account.owner.user, session.user);
        assert!((server.now() - 1_700_000_000_000) > 0);

        let records: Vec<_> = (0..3)
            .map(|index| Outgoing {
                name: format!("record {index}"),
                based_on: 0,
                sealed: format!("sealed + ü {index}"),
            })
            .collect();
        let sent = server.put(&key.write_key(), 1, &records).unwrap();
        assert_eq!((sent.stored.len(), sent.refused.len()), (3, 0));
        let sent = server.put(&key.write_key(), 1, &records[..1]).unwrap();
        assert_eq!(sent.refused[0].sealed, "sealed + ü 0");
        assert_eq!(server.put("00", 1, &[]), Err(ServerError::WrongKey));
        assert_eq!(server.records_after(1).unwrap().len(), 2);

        assert_eq!(server.change_keys(&key.write_key(), None, Some("code")), Ok(()));
        let account = server.account().unwrap().unwrap();
        assert_eq!(account.key_by_recovery.as_deref(), Some("code"));
        assert_eq!(account.wrap, wrap);
        keys.write_key = SyncKey::new(&mut random).write_key();
        let all = [("new".to_owned(), "sealed".to_owned())];
        let stale = server.replace(&key.write_key(), &keys, 2, &all);
        assert_eq!(stale, Err(ServerError::Changed));
        assert_eq!(server.replace(&key.write_key(), &keys, 3, &all), Ok(4));
        assert_eq!(server.records_after(0).unwrap()[0].generation, 2);
        assert_eq!(server.request_start_over(), Ok(()));
        assert!(server.account().unwrap().unwrap().start_over_at.is_some());
        assert_eq!(server.finish_start_over(), Err(ServerError::TooEarly));
        assert_eq!(server.cancel_start_over(&keys.write_key), Ok(()));
        assert_eq!(server.delete_account(&key.write_key()), Err(ServerError::WrongKey));
        assert_eq!(server.delete_account(&keys.write_key), Ok(()));
        assert_eq!(server.account(), Err(ServerError::LoggedOut));

        let nowhere = Project {
            url: "http://127.0.0.1:1".to_owned(),
            key: String::new(),
        };
        assert_eq!(send_code(&nowhere, email), Err(LoginError::Offline));
    }
}
