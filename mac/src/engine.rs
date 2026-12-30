/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The web engine: WebKit, through `WKWebView`.
//!
//! The rest of the app sees a [`WebView`] with the few things it does with pages, and gets what
//! pages do as [`Event`]s in [`crate::delegate`]. Keeping WebKit behind this is what lets other
//! platforms use their own engines later, such as WebView2 on Windows and WebKitGTK on Linux.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_core_foundation::CGSize;
use objc2_foundation::{
    NSArray, NSCopying, NSDictionary, NSError, NSHTTPURLResponse, NSKeyValueChangeKey,
    NSKeyValueObservingOptions, NSObjectNSKeyValueObserverRegistration, NSString, NSURL,
    NSURLAuthenticationChallenge, NSURLAuthenticationMethodHTTPBasic,
    NSURLAuthenticationMethodHTTPDigest, NSURLAuthenticationMethodServerTrust, NSURLCredential,
    NSURLCredentialPersistence, NSURLSessionAuthChallengeDisposition, ns_string,
};
use objc2_web_kit::{
    WKContentWorld, WKDownload, WKFrameInfo, WKMediaCaptureType, WKNavigation, WKNavigationAction,
    WKNavigationActionPolicy, WKNavigationDelegate, WKNavigationResponse,
    WKNavigationResponsePolicy, WKNavigationType, WKOpenPanelParameters, WKPermissionDecision,
    WKScriptMessage, WKScriptMessageHandler, WKSecurityOrigin, WKUIDelegate,
    WKUserContentController, WKUserScript, WKUserScriptInjectionTime, WKWebView,
    WKWebViewConfiguration, WKWebpagePreferences, WKWebpagePreferencesUpgradeToHTTPSPolicy,
    WKWindowFeatures,
};
use url::Url;

use crate::controls::{DialogAnswer, DialogKind};

/// Tells pages apart, also after they are gone.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct WebViewId(u64);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// What a page did, for [`crate::delegate::event`].
pub enum Event {
    /// The page that is shown has another address. While a new page loads, that is still the
    /// address of the one before.
    UrlChanged(Url),
    TitleChanged(Option<String>),
    /// Loading a new page started.
    LoadStarted,
    /// The new page replaced the old one, and its document is being read.
    LoadCommitted,
    LoadFinished,
    /// A site could not be loaded securely: this is its plain address.
    InsecureSite(Url),
    HistoryChanged,
    /// The page wants to go somewhere: answer the request.
    Navigation(NavigationRequest),
    /// The page closed itself.
    Closed,
    /// The process that showed the page ended.
    Crashed,
    /// The page called `print()`, which waits until it is printed or not.
    Print(PrintRequest),
    /// The page says or asks something with `alert()`, `confirm()` or `prompt()`.
    Dialog {
        kind: DialogKind,
        message: String,
        reply: Reply<DialogAnswer>,
    },
    /// A file input of the page wants files.
    PickFiles {
        allows_many: bool,
        allows_folders: bool,
        reply: Reply<Option<Vec<PathBuf>>>,
    },
    /// A site wants a name and password, for HTTP authentication.
    Login {
        who: String,
        is_encrypted: bool,
        reply: Reply<Option<(String, String)>>,
    },
    /// The page wants to do something that needs the user's permission, such as use the camera.
    Permission {
        wish: String,
        reply: Reply<bool>,
    },
    /// Something the page loads is to be saved as a file.
    Download(Retained<WKDownload>),
    /// The script of `passwords.js` saw somebody log in, as a report that
    /// [`linktree::logins::LoginReport`] reads, and the site it did so on, if it has one.
    LoginReported {
        message: String,
        site: Option<Url>,
    },
    /// Text that somebody selected, from `selection.js`.
    TextSelected(String),
    /// Whether the page plays something that can be heard, from `media.js`, with the frame that
    /// said so.
    MediaChanged {
        state: String,
        frame: Retained<WKFrameInfo>,
    },
}

/// What the scripts of the app call to tell it something, in WebKit's world for them.
const LOGINS_HANDLER: &str = "teeLogins";
const MEDIA_HANDLER: &str = "teeMedia";
const SELECTION_HANDLER: &str = "teeSelection";

/// An answer the engine waits for. WebKit insists that every question it asks is answered, so
/// one that is dropped unanswered gets its fallback.
pub struct Reply<T: 'static> {
    answer: Option<Box<dyn FnOnce(T)>>,
    fallback: Option<T>,
}

impl<T: 'static> Reply<T> {
    fn new(fallback: T, answer: impl FnOnce(T) + 'static) -> Self {
        Self {
            answer: Some(Box::new(answer)),
            fallback: Some(fallback),
        }
    }

    pub fn send(mut self, value: T) {
        self.fallback = None;
        if let Some(answer) = self.answer.take() {
            answer(value);
        }
    }
}

impl<T: 'static> Drop for Reply<T> {
    fn drop(&mut self) {
        if let (Some(answer), Some(fallback)) = (self.answer.take(), self.fallback.take()) {
            answer(fallback);
        }
    }
}

/// A page's call of `print()`, which WebKit holds until this is dropped, as other browsers
/// hold it until their print panel closes. Pages often show only what is to be printed, call
/// `print()` and then show everything again.
pub struct PrintRequest {
    /// The frame that called it, from WebKit, which prints just that frame.
    frame: Option<Retained<AnyObject>>,
    done: Option<RcBlock<dyn Fn()>>,
}

impl Drop for PrintRequest {
    fn drop(&mut self) {
        if let Some(done) = self.done.take() {
            done.call(());
        }
    }
}

/// Where a navigation comes from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NavigationSource {
    Link,
    Other,
}

/// A page wants to go to `url`. Nothing happens until [`Self::allow`] or [`Self::deny`]; dropping
/// it denies it.
pub struct NavigationRequest {
    pub url: Url,
    pub is_top_level: bool,
    pub source: NavigationSource,
    /// Whether the link was clicked with ⌘, to open it in the background.
    pub in_background: bool,
    decide: Cell<Option<Decide>>,
    preferences: Retained<WKWebpagePreferences>,
}

type Decide = RcBlock<dyn Fn(WKNavigationActionPolicy, NonNull<WKWebpagePreferences>)>;

impl NavigationRequest {
    fn decide(&self, policy: WKNavigationActionPolicy) {
        if let Some(decide) = self.decide.take() {
            decide.call((policy, NonNull::from(&*self.preferences)));
        }
    }

    pub fn allow(self) {
        self.decide(WKNavigationActionPolicy::Allow);
    }

    pub fn deny(self) {
        self.decide(WKNavigationActionPolicy::Cancel);
    }
}

impl Drop for NavigationRequest {
    fn drop(&mut self) {
        self.decide(WKNavigationActionPolicy::Cancel);
    }
}

thread_local! {
    /// Sites that the user chose to visit without a secure connection, until T-Shirt quits.
    static INSECURE_SITES: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

/// Let pages of `host` load over plain `http`, until T-Shirt quits.
pub fn allow_insecure(host: &str) {
    INSECURE_SITES.with(|sites| sites.borrow_mut().insert(host.to_owned()));
}

/// Whether a page of `url` is tried over `https` first.
fn tries_https(url: &Url) -> bool {
    linktree::upgrades_to_https(url) &&
        !INSECURE_SITES.with(|sites| {
            url.host_str()
                .is_some_and(|host| sites.borrow().contains(host))
        })
}

/// The values of a page that the app is told about when they change.
const OBSERVED: &[&str] = &["URL", "title", "canGoBack", "canGoForward"];

/// The margin around printed pages, in points.
const MARGIN: f64 = 18.0;

pub struct ObserverState {
    id: WebViewId,
    /// T-Shirt itself asked for the page that starts to load next.
    is_asked: Cell<bool>,
}

/// The address of the page that a view shows. Its `URL` is already that of the next page as soon
/// as that begins to load, which a page can have happen without ever going away. So nothing that
/// depends on whose page it is may use that.
fn shown_url(view: &WKWebView) -> Option<Url> {
    // SAFETY: The property is there on every `WKWebView`, and is an address or nothing.
    let url: Option<Retained<NSURL>> = unsafe { msg_send![view, _committedURL] };
    url.and_then(|url| url_of(&url))
}

fn loading_url(view: &WKWebView) -> Option<Url> {
    // SAFETY: The property is there on every `WKWebView`.
    unsafe { view.URL() }.and_then(|url| url_of(&url))
}

/// The site a frame belongs to, as WebKit knows it.
fn site_of(frame: &WKFrameInfo) -> Option<Url> {
    // SAFETY: The properties are there on every frame.
    let (scheme, host) = unsafe {
        let origin = frame.securityOrigin();
        (origin.protocol().to_string(), origin.host().to_string())
    };
    linktree::logins::site(&scheme, &host)
}

define_class!(
    /// Tells the app what its page does: the navigation and user interface delegate of a
    /// `WKWebView`, and the observer of its values.
    // SAFETY: NSObject has no subclassing requirements, and this does not implement `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSWebViewObserver"]
    #[ivars = ObserverState]
    pub struct Observer;

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for Observer {}

    impl Observer {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observe(
            &self,
            key_path: Option<&NSString>,
            object: Option<&AnyObject>,
            _: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
            _: *mut c_void,
        ) {
            let Some(view) = object.and_then(|object| object.downcast_ref::<WKWebView>()) else {
                return;
            };
            let id = self.ivars().id;
            let event = match key_path.map(|path| path.to_string()).as_deref() {
                // While another page loads, this is not yet the address of what is shown.
                Some("URL") => match shown_url(view) {
                    Some(url) if loading_url(view).as_ref() == Some(&url) => {
                        Event::UrlChanged(url)
                    },
                    _ => return,
                },
                // SAFETY: The property is there on every `WKWebView`.
                Some("title") => {
                    Event::TitleChanged(unsafe { view.title() }.map(|title| title.to_string()))
                },
                Some("canGoBack" | "canGoForward") => Event::HistoryChanged,
                _ => return,
            };
            crate::delegate::event(id, event);
        }
    }

    // SAFETY: The methods have the right signatures.
    unsafe impl WKNavigationDelegate for Observer {
        #[unsafe(method(webView:decidePolicyForNavigationAction:preferences:decisionHandler:))]
        fn decide_policy(
            &self,
            _: &WKWebView,
            action: &WKNavigationAction,
            preferences: &WKWebpagePreferences,
            decision_handler: &block2::DynBlock<
                dyn Fn(WKNavigationActionPolicy, NonNull<WKWebpagePreferences>),
            >,
        ) {
            let keep = NonNull::from(preferences);
            // SAFETY: The properties are there on every navigation action.
            let url = unsafe { action.request().URL() }.and_then(|url| url_of(&url));
            let Some(url) = url else {
                decision_handler.call((WKNavigationActionPolicy::Allow, keep));
                return;
            };
            // A link with a `download` attribute.
            if unsafe { action.shouldPerformDownload() } {
                decision_handler.call((WKNavigationActionPolicy::Download, keep));
                return;
            }
            let is_top_level = unsafe { action.targetFrame() }
                .is_none_or(|frame| unsafe { frame.isMainFrame() });
            // Sites on the internet are loaded securely when they can be. When they cannot, the
            // load fails, and the page asks whether to go on (see `is_insecure_site`).
            if is_top_level && tries_https(&url) {
                // SAFETY: The preferences are those of this navigation, which WebKit hands back.
                unsafe {
                    preferences.setPreferredHTTPSNavigationPolicy(
                        WKWebpagePreferencesUpgradeToHTTPSPolicy::UserMediatedFallbackToHTTP,
                    );
                }
            }
            let source = match unsafe { action.navigationType() } {
                WKNavigationType::LinkActivated => NavigationSource::Link,
                _ => NavigationSource::Other,
            };
            let flags = unsafe { action.modifierFlags() };
            let request = NavigationRequest {
                url,
                is_top_level,
                source,
                in_background: flags.contains(objc2_app_kit::NSEventModifierFlags::Command),
                decide: Cell::new(Some(decision_handler.copy())),
                preferences: preferences.retain(),
            };
            crate::delegate::event(self.ivars().id, Event::Navigation(request));
        }

        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn decide_response_policy(
            &self,
            _: &WKWebView,
            response: &WKNavigationResponse,
            decision_handler: &block2::DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            // SAFETY: `response` is an `NSURLResponse` property. WebKit's header says it is always
            // there, but WebKit gives none for some responses, such as some of YouTube's, so it
            // is read as one that may be missing: the generated method panics on none.
            let url_response: Option<Retained<objc2_foundation::NSURLResponse>> =
                unsafe { msg_send![response, response] };
            let is_attachment = url_response
                .and_then(|response| response.downcast::<NSHTTPURLResponse>().ok())
                .and_then(|response| {
                    response.valueForHTTPHeaderField(&NSString::from_str("Content-Disposition"))
                })
                .is_some_and(|value| {
                    value.to_string().trim_start().to_ascii_lowercase().starts_with("attachment")
                });
            let policy = if is_attachment || !unsafe { response.canShowMIMEType() } {
                WKNavigationResponsePolicy::Download
            } else {
                WKNavigationResponsePolicy::Allow
            };
            decision_handler.call((policy,));
        }

        #[unsafe(method(webView:navigationAction:didBecomeDownload:))]
        fn action_did_become_download(
            &self,
            _: &WKWebView,
            _: &WKNavigationAction,
            download: &WKDownload,
        ) {
            crate::delegate::event(self.ivars().id, Event::Download(download.retain()));
        }

        #[unsafe(method(webView:navigationResponse:didBecomeDownload:))]
        fn response_did_become_download(
            &self,
            _: &WKWebView,
            _: &WKNavigationResponse,
            download: &WKDownload,
        ) {
            crate::delegate::event(self.ivars().id, Event::Download(download.retain()));
        }

        #[unsafe(method(webView:didReceiveAuthenticationChallenge:completionHandler:))]
        fn did_receive_challenge(
            &self,
            _: &WKWebView,
            challenge: &NSURLAuthenticationChallenge,
            completion_handler: &block2::DynBlock<
                dyn Fn(NSURLSessionAuthChallengeDisposition, *mut NSURLCredential),
            >,
        ) {
            let space = challenge.protectionSpace();
            let method = space.authenticationMethod();
            // SAFETY: The constants are always there.
            let is_password = unsafe {
                method.isEqualToString(NSURLAuthenticationMethodHTTPBasic) ||
                    method.isEqualToString(NSURLAuthenticationMethodHTTPDigest)
            };
            // SAFETY: The constant is always there.
            let is_server_trust =
                unsafe { method.isEqualToString(NSURLAuthenticationMethodServerTrust) };
            if is_server_trust && is_this_mac(&space.host().to_string()) {
                // Apps on this Mac that pages talk to, such as Zebra's Browser Print for label
                // printers on https://127.0.0.1:9101, sign their certificates themselves. Nothing
                // on the network can come between a page and this Mac's own address, so such a
                // certificate is as safe as plain http to it, which WebKit allows.
                // SAFETY: A challenge about server trust has a trust, which `serverTrust` gives
                // as a `SecTrustRef` that the credential retains.
                unsafe {
                    let trust: *mut c_void = msg_send![&*space, serverTrust];
                    if !trust.is_null() {
                        let class = <NSURLCredential as objc2::ClassType>::class();
                        let credential: Retained<NSURLCredential> =
                            msg_send![class, credentialForTrust: trust];
                        completion_handler.call((
                            NSURLSessionAuthChallengeDisposition::UseCredential,
                            Retained::as_ptr(&credential).cast_mut(),
                        ));
                        return;
                    }
                }
            }
            if !is_password {
                // Server trust and client certificates are otherwise left to the system.
                completion_handler.call((
                    NSURLSessionAuthChallengeDisposition::PerformDefaultHandling,
                    std::ptr::null_mut(),
                ));
                return;
            }
            let mut who = space.host().to_string();
            if let Some(realm) = space.realm().filter(|realm| realm.length() > 0) {
                who = format!("{who} ({realm})");
            }
            let handler = completion_handler.copy();
            let reply = Reply::new(None, move |answer: Option<(String, String)>| match answer {
                Some((user, password)) => {
                    let credential = NSURLCredential::credentialWithUser_password_persistence(
                        &NSString::from_str(&user),
                        &NSString::from_str(&password),
                        NSURLCredentialPersistence::ForSession,
                    );
                    handler.call((
                        NSURLSessionAuthChallengeDisposition::UseCredential,
                        Retained::as_ptr(&credential).cast_mut(),
                    ));
                },
                None => handler.call((
                    NSURLSessionAuthChallengeDisposition::CancelAuthenticationChallenge,
                    std::ptr::null_mut(),
                )),
            });
            let event = Event::Login {
                who,
                is_encrypted: space.receivesCredentialSecurely(),
                reply,
            };
            crate::delegate::event(self.ivars().id, event);
        }

        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn did_start(&self, view: &WKWebView, _: Option<&WKNavigation>) {
            // The row has the address that somebody typed. If the page goes elsewhere instead, it
            // gets that of the page again until the next one is there.
            if !self.ivars().is_asked.take() &&
                let Some(url) = shown_url(view)
            {
                crate::delegate::event(self.ivars().id, Event::UrlChanged(url));
            }
            crate::delegate::event(self.ivars().id, Event::LoadStarted);
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        fn did_commit(&self, view: &WKWebView, _: Option<&WKNavigation>) {
            if let Some(url) = shown_url(view) {
                crate::delegate::event(self.ivars().id, Event::UrlChanged(url));
            }
            crate::delegate::event(self.ivars().id, Event::LoadCommitted);
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish(&self, _: &WKWebView, _: Option<&WKNavigation>) {
            crate::delegate::event(self.ivars().id, Event::LoadFinished);
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn did_fail(&self, _: &WKWebView, _: Option<&WKNavigation>, _: &NSError) {
            crate::delegate::event(self.ivars().id, Event::LoadFinished);
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn did_fail_provisional(&self, _: &WKWebView, _: Option<&WKNavigation>, error: &NSError) {
            // WebKit tried the secure address of a site and could not load it.
            const HTTPS_UPGRADE_FAILED: isize = 304;
            if error.domain().to_string() == "WebKitErrorDomain" &&
                error.code() == HTTPS_UPGRADE_FAILED
            {
                let failed = error
                    .userInfo()
                    .objectForKey(ns_string!("NSErrorFailingURLKey"))
                    .and_then(|url| url.downcast::<NSURL>().ok())
                    .and_then(|url| url_of(&url));
                if let Some(mut url) = failed {
                    let _ = url.set_scheme("http");
                    crate::delegate::event(self.ivars().id, Event::InsecureSite(url));
                }
            }
            crate::delegate::event(self.ivars().id, Event::LoadFinished);
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn did_terminate(&self, _: &WKWebView) {
            crate::delegate::event(self.ivars().id, Event::Crashed);
        }
    }

    // SAFETY: The methods have the right signatures.
    unsafe impl WKUIDelegate for Observer {
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn create_web_view(
            &self,
            _: &WKWebView,
            configuration: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            _: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            // WebKit needs the new page right away, so this cannot wait like the others.
            let url = unsafe { action.request().URL() }.and_then(|url| url_of(&url));
            let child = WebView::with_configuration(self.mtm(), configuration);
            let view = child.view().clone();
            crate::delegate::open_child(self.ivars().id, child, url);
            Some(view)
        }

        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn run_alert(
            &self,
            _: &WKWebView,
            message: &NSString,
            _: &WKFrameInfo,
            completion_handler: &block2::DynBlock<dyn Fn()>,
        ) {
            let handler = completion_handler.copy();
            let reply = Reply::new((false, None), move |_| handler.call(()));
            self.dialog(DialogKind::Alert, message, reply);
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn run_confirm(
            &self,
            _: &WKWebView,
            message: &NSString,
            _: &WKFrameInfo,
            completion_handler: &block2::DynBlock<dyn Fn(objc2::runtime::Bool)>,
        ) {
            let handler = completion_handler.copy();
            let reply = Reply::new((false, None), move |(agreed, _): DialogAnswer| {
                handler.call((agreed.into(),))
            });
            self.dialog(DialogKind::Confirm, message, reply);
        }

        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn run_prompt(
            &self,
            _: &WKWebView,
            message: &NSString,
            default_text: Option<&NSString>,
            _: &WKFrameInfo,
            completion_handler: &block2::DynBlock<dyn Fn(*mut NSString)>,
        ) {
            let handler = completion_handler.copy();
            let reply = Reply::new((false, None), move |(agreed, text): DialogAnswer| {
                match text.filter(|_| agreed) {
                    Some(text) => {
                        let text = NSString::from_str(&text);
                        handler.call((Retained::as_ptr(&text).cast_mut(),));
                    },
                    None => handler.call((std::ptr::null_mut(),)),
                }
            });
            let default_text = default_text.map(|text| text.to_string()).unwrap_or_default();
            self.dialog(DialogKind::Prompt(default_text), message, reply);
        }

        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn run_open_panel(
            &self,
            _: &WKWebView,
            parameters: &WKOpenPanelParameters,
            _: &WKFrameInfo,
            completion_handler: &block2::DynBlock<dyn Fn(*mut NSArray<NSURL>)>,
        ) {
            let handler = completion_handler.copy();
            let reply = Reply::new(None, move |paths: Option<Vec<PathBuf>>| match paths {
                Some(paths) => {
                    let urls: Vec<_> = paths
                        .iter()
                        .map(|path| {
                            NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
                        })
                        .collect();
                    let urls = NSArray::from_retained_slice(&urls);
                    handler.call((Retained::as_ptr(&urls).cast_mut(),));
                },
                None => handler.call((std::ptr::null_mut(),)),
            });
            // SAFETY: The properties are there on all parameters.
            let event = Event::PickFiles {
                allows_many: unsafe { parameters.allowsMultipleSelection() },
                allows_folders: unsafe { parameters.allowsDirectories() },
                reply,
            };
            crate::delegate::event(self.ivars().id, event);
        }

        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn request_media_capture(
            &self,
            _: &WKWebView,
            _: &WKSecurityOrigin,
            _: &WKFrameInfo,
            kind: WKMediaCaptureType,
            decision_handler: &block2::DynBlock<dyn Fn(WKPermissionDecision)>,
        ) {
            let wish = match kind {
                WKMediaCaptureType::Camera => "use your camera",
                WKMediaCaptureType::Microphone => "use your microphone",
                _ => "use your camera and microphone",
            };
            let handler = decision_handler.copy();
            let reply = Reply::new(false, move |allowed: bool| {
                handler.call((match allowed {
                    true => WKPermissionDecision::Grant,
                    false => WKPermissionDecision::Deny,
                },))
            });
            let event = Event::Permission {
                wish: wish.to_owned(),
                reply,
            };
            crate::delegate::event(self.ivars().id, event);
        }

        #[unsafe(method(webViewDidClose:))]
        fn did_close(&self, _: &WKWebView) {
            crate::delegate::event(self.ivars().id, Event::Closed);
        }
    }

    impl Observer {
        /// What WebKit asks when a page calls `print()`. It has no public name, and WebKit does
        /// nothing at all for `print()` without it. The page waits until the handler is called.
        #[unsafe(method(_webView:printFrame:pdfFirstPageSize:completionHandler:))]
        fn print_frame(
            &self,
            _: &WKWebView,
            frame: Option<&AnyObject>,
            _: CGSize,
            completion_handler: &block2::DynBlock<dyn Fn()>,
        ) {
            let request = PrintRequest {
                frame: frame.map(|frame| frame.retain()),
                done: Some(completion_handler.copy()),
            };
            crate::delegate::event(self.ivars().id, Event::Print(request));
        }

        /// What AppKit calls when a print operation of `WebView::print` ends.
        #[unsafe(method(printOperationDidRun:success:contextInfo:))]
        fn print_operation_did_run(
            &self,
            _: &AnyObject,
            _: objc2::runtime::Bool,
            context: *mut c_void,
        ) {
            if !context.is_null() {
                // SAFETY: `WebView::print` made it with `Box::into_raw`, and AppKit gives it
                // back once.
                drop(unsafe { Box::from_raw(context.cast::<Option<PrintRequest>>()) });
            }
        }
    }
);

impl Observer {
    fn dialog(&self, kind: DialogKind, message: &NSString, reply: Reply<DialogAnswer>) {
        let event = Event::Dialog {
            kind,
            message: message.to_string(),
            reply,
        };
        crate::delegate::event(self.ivars().id, event);
    }
}

define_class!(
    /// Receives what the app's own scripts in pages tell it.
    // SAFETY: NSObject has no subclassing requirements, and this does not implement `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSScriptHandler"]
    pub struct ScriptHandler;

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for ScriptHandler {}

    // SAFETY: The method has the right signature.
    unsafe impl WKScriptMessageHandler for ScriptHandler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _: &WKUserContentController, message: &WKScriptMessage) {
            // SAFETY: The properties are there on every message.
            let (body, view, name, frame) = unsafe {
                (
                    message.body(),
                    message.webView(),
                    message.name(),
                    message.frameInfo(),
                )
            };
            let Some(view) = view else {
                return;
            };
            let Ok(text) = body.downcast::<NSString>() else {
                return;
            };
            // The observer of a page knows which one it is.
            let observer = unsafe { view.navigationDelegate() }
                .and_then(|delegate| delegate.downcast::<Observer>().ok());
            let Some(observer) = observer else {
                return;
            };
            let event = match name.to_string().as_str() {
                LOGINS_HANDLER => Event::LoginReported {
                    message: text.to_string(),
                    site: site_of(&frame),
                },
                SELECTION_HANDLER => Event::TextSelected(text.to_string()),
                MEDIA_HANDLER => Event::MediaChanged {
                    state: text.to_string(),
                    frame,
                },
                _ => return,
            };
            crate::delegate::event(observer.ivars().id, event);
        }
    }
);

thread_local! {
    static SCRIPT_HANDLER: std::cell::OnceCell<Retained<ScriptHandler>> =
        const { std::cell::OnceCell::new() };
}

/// Add a script that runs in every page that `controller` decides about. Scripts of the app
/// run in a world of their own, which the page cannot see into.
pub fn add_script(
    controller: &WKUserContentController,
    source: &str,
    at_start: bool,
    is_apps_own: bool,
    in_every_frame: bool,
) {
    let mtm = controller.mtm();
    let time = match at_start {
        true => WKUserScriptInjectionTime::AtDocumentStart,
        false => WKUserScriptInjectionTime::AtDocumentEnd,
    };
    // SAFETY: The source is a string and the worlds are always there.
    unsafe {
        let world = match is_apps_own {
            true => WKContentWorld::defaultClientWorld(mtm),
            false => WKContentWorld::pageWorld(mtm),
        };
        let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
            WKUserScript::alloc(mtm),
            &NSString::from_str(source),
            time,
            !in_every_frame,
            &world,
        );
        controller.addUserScript(&script);
    }
}

/// Whether a host is this Mac itself, as an address that never leaves it.
fn is_this_mac(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost") ||
        host.parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

fn url_of(url: &NSURL) -> Option<Url> {
    url.absoluteString()
        .and_then(|text| Url::parse(&text.to_string()).ok())
}

struct Inner {
    id: WebViewId,
    view: Retained<WKWebView>,
    observer: Retained<Observer>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        for key in OBSERVED {
            // SAFETY: The observer was added for exactly these keys.
            unsafe {
                self.view
                    .removeObserver_forKeyPath(&self.observer, &NSString::from_str(key));
            }
        }
        // SAFETY: Neither the view nor the observer is used again.
        unsafe {
            self.view.setNavigationDelegate(None);
            self.view.setUIDelegate(None);
            self.view.stopLoading();
        }
        self.view.removeFromSuperview();
    }
}

/// A page: a `WKWebView` and what tells the app about it.
#[derive(Clone)]
pub struct WebView(Rc<Inner>);

impl WebView {
    /// A new page with its own rules and scripts, see [`Self::content_controller`], and otherwise
    /// a configuration such as [`configuration`] makes.
    pub fn new(mtm: MainThreadMarker, configuration: &WKWebViewConfiguration) -> Self {
        let configuration = configuration.copy();
        // SAFETY: Any content controller will do.
        let controller = unsafe { WKUserContentController::new(mtm) };
        let handler = SCRIPT_HANDLER.with(|cell| {
            cell.get_or_init(|| {
                // SAFETY: NSObject's init is always fine.
                unsafe { msg_send![ScriptHandler::alloc(mtm), init] }
            })
            .clone()
        });
        // SAFETY: Any content controller will do, and the handler has the right method.
        unsafe {
            for name in [LOGINS_HANDLER, MEDIA_HANDLER, SELECTION_HANDLER] {
                controller.addScriptMessageHandler_contentWorld_name(
                    ProtocolObject::from_ref(&*handler),
                    &WKContentWorld::defaultClientWorld(mtm),
                    &NSString::from_str(name),
                );
            }
            configuration.setUserContentController(&controller);
        }
        Self::with_configuration(mtm, &configuration)
    }

    /// What decides the rules and scripts of the page. Pages that a page opens share it.
    pub fn content_controller(&self) -> Retained<WKUserContentController> {
        // SAFETY: Every configuration has a content controller.
        unsafe { self.0.view.configuration().userContentController() }
    }

    /// A page in a new `WKWebView` with a configuration such as [`configuration`] makes.
    pub fn with_configuration(
        mtm: MainThreadMarker,
        configuration: &WKWebViewConfiguration,
    ) -> Self {
        let id = WebViewId(NEXT_ID.fetch_add(1, Ordering::Relaxed));
        // SAFETY: The configuration is a valid one.
        let view = unsafe {
            WKWebView::initWithFrame_configuration(
                WKWebView::alloc(mtm),
                objc2_foundation::NSRect::ZERO,
                configuration,
            )
        };
        let observer = Observer::alloc(mtm).set_ivars(ObserverState {
            id,
            is_asked: Cell::new(false),
        });
        // SAFETY: This is the right signature for `init`.
        let observer: Retained<Observer> = unsafe { msg_send![super(observer), init] };
        // SAFETY: The observer lives as long as the view, see `Inner`, which takes these away again.
        unsafe {
            view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*observer)));
            view.setUIDelegate(Some(ProtocolObject::from_ref(&*observer)));
            view.setAllowsBackForwardNavigationGestures(true);
            view.setAllowsMagnification(true);
            view.setInspectable(cfg!(feature = "automation"));
            for key in OBSERVED {
                view.addObserver_forKeyPath_options_context(
                    &observer,
                    &NSString::from_str(key),
                    NSKeyValueObservingOptions::New,
                    std::ptr::null_mut(),
                );
            }
        }
        Self(Rc::new(Inner { id, view, observer }))
    }

    pub fn id(&self) -> WebViewId {
        self.0.id
    }

    /// The view that shows the page.
    pub fn view(&self) -> &Retained<WKWebView> {
        &self.0.view
    }

    /// The address of the page that is shown.
    pub fn url(&self) -> Option<Url> {
        shown_url(&self.0.view)
    }

    /// The address of the page that is loading, or else of the one that is shown. Never use this
    /// to tell whose page it is.
    pub fn loading_url(&self) -> Option<Url> {
        loading_url(&self.0.view)
    }

    pub fn page_title(&self) -> Option<String> {
        // SAFETY: The property is there on every `WKWebView`.
        unsafe { self.0.view.title() }
            .map(|title| title.to_string())
            .filter(|title| !title.is_empty())
    }

    pub fn load(&self, url: Url) {
        self.load_with_referrer(url, None);
    }

    pub fn load_with_referrer(&self, url: Url, referrer: Option<&Url>) {
        let Some(ns_url) = NSURL::URLWithString(&NSString::from_str(url.as_str())) else {
            return;
        };
        let request = objc2_foundation::NSMutableURLRequest::requestWithURL(&ns_url);
        if let Some(referrer) = referrer {
            request.setValue_forHTTPHeaderField(
                Some(&NSString::from_str(referrer.as_str())),
                &NSString::from_str("Referer"),
            );
        }
        self.0.observer.ivars().is_asked.set(true);
        // SAFETY: The request is a valid one.
        unsafe { self.0.view.loadRequest(&request) };
    }

    pub fn reload(&self) {
        // SAFETY: Any `WKWebView` can reload.
        unsafe { self.0.view.reload() };
    }

    pub fn reload_from_origin(&self) {
        // SAFETY: Any `WKWebView` can reload.
        unsafe { self.0.view.reloadFromOrigin() };
    }

    pub fn can_go_back(&self) -> bool {
        // SAFETY: The property is there on every `WKWebView`.
        unsafe { self.0.view.canGoBack() }
    }

    pub fn can_go_forward(&self) -> bool {
        // SAFETY: The property is there on every `WKWebView`.
        unsafe { self.0.view.canGoForward() }
    }

    pub fn go_back(&self) {
        // SAFETY: Going back without history does nothing.
        unsafe { self.0.view.goBack() };
    }

    pub fn go_forward(&self) {
        // SAFETY: Going forward without history does nothing.
        unsafe { self.0.view.goForward() };
    }

    /// Run a script in the page, and call `done` with what it gives, as text, or an error.
    /// Whether the page keeps nothing on disk, as in a private window.
    pub fn is_private(&self) -> bool {
        // SAFETY: Every configuration has a data store.
        unsafe {
            !self
                .0
                .view
                .configuration()
                .websiteDataStore()
                .isPersistent()
        }
    }

    /// Run a script in the world of the app's own scripts, see [`add_script`], in the page or
    /// one of its frames.
    pub fn evaluate_apps_own_javascript(
        &self,
        script: impl AsRef<str>,
        frame: Option<&WKFrameInfo>,
    ) {
        // SAFETY: The world is always there, and no handler is needed.
        unsafe {
            self.0
                .view
                .evaluateJavaScript_inFrame_inContentWorld_completionHandler(
                    &NSString::from_str(script.as_ref()),
                    frame,
                    &WKContentWorld::defaultClientWorld(self.0.view.mtm()),
                    None,
                );
        }
    }

    /// Show the print panel for the page, or for the frame of it that called `print()`,
    /// attached to its window.
    pub fn print(&self, window: &objc2_app_kit::NSWindow, request: Option<PrintRequest>) {
        if window.attachedSheet().is_some() {
            // Something is asked already, or the page is being printed.
            return;
        }
        let info = objc2_app_kit::NSPrintInfo::sharedPrintInfo().copy();
        info.setHorizontalPagination(objc2_app_kit::NSPrintingPaginationMode::Fit);
        info.setHorizontallyCentered(true);
        info.setVerticallyCentered(false);
        // A quarter of an inch, as most printers can reach, instead of AppKit's inch or more.
        info.setTopMargin(MARGIN);
        info.setBottomMargin(MARGIN);
        info.setLeftMargin(MARGIN);
        info.setRightMargin(MARGIN);
        let frame = request.as_ref().and_then(|request| request.frame.clone());
        // SAFETY: The print info is a valid one, the frame is WebKit's own handle of one, and
        // the operation is run attached to a window, which `WKWebView` needs: run on its own,
        // it prints empty pages.
        unsafe {
            let operation: Option<Retained<objc2_app_kit::NSPrintOperation>> = match &frame {
                Some(frame) => msg_send![
                    &*self.0.view,
                    _printOperationWithPrintInfo: &*info,
                    forFrame: &**frame
                ],
                None => Some(self.0.view.printOperationWithPrintInfo(&info)),
            };
            let Some(operation) = operation else {
                return;
            };
            operation.setShowsPrintPanel(true);
            // Scale and paper, as in other browsers, besides the copies and pages shown by default.
            let panel = operation.printPanel();
            use objc2_app_kit::NSPrintPanelOptions as Shows;
            panel.setOptions(
                panel.options() |
                    Shows::ShowsCopies |
                    Shows::ShowsPageRange |
                    Shows::ShowsPaperSize |
                    Shows::ShowsOrientation |
                    Shows::ShowsScaling |
                    Shows::ShowsPreview,
            );
            operation.setShowsProgressPanel(true);
            // Save to a file instead of asking, for automation.
            #[cfg(feature = "automation")]
            if let Ok(path) = std::env::var("T_SHIRT_TEST_PRINT_TO") {
                let info = operation.printInfo();
                info.setJobDisposition(objc2_app_kit::NSPrintSaveJob);
                info.dictionary().setObject_forKey(
                    &objc2_foundation::NSURL::fileURLWithPath(&NSString::from_str(&path)),
                    ProtocolObject::from_ref(objc2_foundation::ns_string!("NSJobSavingURL")),
                );
                operation.setShowsPrintPanel(false);
                operation.setShowsProgressPanel(false);
            }
            let context = Box::into_raw(Box::new(request));
            operation.runOperationModalForWindow_delegate_didRunSelector_contextInfo(
                window,
                Some(&self.0.observer),
                Some(objc2::sel!(printOperationDidRun:success:contextInfo:)),
                context.cast(),
            );
        }
    }

    pub fn evaluate_javascript(
        &self,
        script: impl AsRef<str>,
        done: impl FnOnce(Result<String, String>) + 'static,
    ) {
        self.evaluate_javascript_in(script, None, done);
    }

    /// Run a script in the page's own world, in `frame`, or in the main frame if none.
    pub fn evaluate_javascript_in(
        &self,
        script: impl AsRef<str>,
        frame: Option<&WKFrameInfo>,
        done: impl FnOnce(Result<String, String>) + 'static,
    ) {
        let done = RefCell::new(Some(done));
        let handler = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
            let Some(done) = done.borrow_mut().take() else {
                return;
            };
            // SAFETY: WebKit passes valid objects or null.
            let outcome = match unsafe { (result.as_ref(), error.as_ref()) } {
                (_, Some(error)) => Err(error.localizedDescription().to_string()),
                (Some(result), None) => {
                    let text: Retained<NSString> = unsafe { msg_send![result, description] };
                    Ok(text.to_string())
                },
                (None, None) => Ok(String::new()),
            };
            done(outcome);
        });
        // SAFETY: The handler has the signature that WebKit expects, and the page's world is
        // always there.
        unsafe {
            self.0
                .view
                .evaluateJavaScript_inFrame_inContentWorld_completionHandler(
                    &NSString::from_str(script.as_ref()),
                    frame,
                    &WKContentWorld::pageWorld(self.0.view.mtm()),
                    Some(&handler),
                );
        }
    }

    pub fn page_zoom(&self) -> f32 {
        // SAFETY: The property is there on every `WKWebView`.
        unsafe { self.0.view.pageZoom() as f32 }
    }

    pub fn set_page_zoom(&self, zoom: f32) {
        // SAFETY: Any positive zoom is allowed.
        unsafe { self.0.view.setPageZoom(f64::from(zoom)) };
    }

    /// Silence the audio and video of the page, or let them be heard. WebKit has no public way
    /// to mute a page, so this mutes its media elements, now and when more are added.
    pub fn set_audio_muted(&self, muted: bool) {
        let script = format!(
            "(() => {{ window.__teeMuted = {muted}; \
             const apply = () => document.querySelectorAll('audio, video').forEach(media => {{ \
               if (window.__teeMuted) {{ if (!media.__teeMuted) {{ media.__teeWasMuted = media.muted; }} \
                 media.__teeMuted = true; media.muted = true; }} \
               else if (media.__teeMuted) {{ media.muted = !!media.__teeWasMuted; media.__teeMuted = false; }} }}); \
             apply(); \
             if (!window.__teeMuteObserver) {{ window.__teeMuteObserver = new MutationObserver(apply); \
               window.__teeMuteObserver.observe(document.documentElement, {{ childList: true, subtree: true }}); }} }})()"
        );
        self.evaluate_javascript(script, |_| {});
    }
}

/// How pages of a window are set up: their user scripts and, for private windows, a store of
/// cookies and the like in memory only.
pub fn configuration(mtm: MainThreadMarker, is_private: bool) -> Retained<WKWebViewConfiguration> {
    // SAFETY: These are plain property changes on a new configuration.
    unsafe {
        let configuration = WKWebViewConfiguration::new(mtm);
        if is_private {
            configuration.setWebsiteDataStore(
                &objc2_web_kit::WKWebsiteDataStore::nonPersistentDataStore(mtm),
            );
        }
        configuration
            .preferences()
            .setElementFullscreenEnabled(true);
        configuration.setApplicationNameForUserAgent(Some(&NSString::from_str(&application_name(
            safari_version().as_deref(),
        ))));
        configuration
    }
}

/// The version of the Safari on this Mac, whose WebKit pages are shown with.
fn safari_version() -> Option<String> {
    let safari = objc2_foundation::NSBundle::bundleWithPath(&NSString::from_str(
        "/Applications/Safari.app",
    ))?;
    let version =
        safari.objectForInfoDictionaryKey(&NSString::from_str("CFBundleShortVersionString"))?;
    Some(version.downcast::<NSString>().ok()?.to_string())
}

/// What ends the user agent: Safari's, since sites give browsers they do not know less, such
/// as YouTube not following the system's dark mode.
fn application_name(safari_version: Option<&str>) -> String {
    let version = safari_version
        .filter(|version| !version.is_empty())
        .unwrap_or("26.0");
    format!("Version/{version} Safari/605.1.15")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_safari_in_the_user_agent() {
        assert_eq!(
            application_name(Some("27.2")),
            "Version/27.2 Safari/605.1.15"
        );
        assert_eq!(application_name(None), "Version/26.0 Safari/605.1.15");
        assert_eq!(application_name(Some("")), "Version/26.0 Safari/605.1.15");
    }

    #[test]
    fn trusts_certificates_only_from_this_mac() {
        for host in [
            "localhost",
            "LOCALHOST",
            "127.0.0.1",
            "127.0.0.2",
            "::1",
            "[::1]",
        ] {
            assert!(is_this_mac(host), "{host}");
        }
        for host in [
            "example.com",
            "localhost.example.com",
            "192.168.88.21",
            "10.0.0.1",
            "",
        ] {
            assert!(!is_this_mac(host), "{host}");
        }
    }
}
