/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The web engine: WebKit, through `WKWebView`.
//!
//! The rest of the app sees a [`WebView`] with the few things it does with pages, and gets what
//! pages do as [`Event`]s in [`crate::delegate`]. Keeping WebKit behind this is what lets other
//! platforms use their own engines later, such as WebView2 on Windows and WebKitGTK on Linux.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{
    NSDictionary, NSError, NSKeyValueChangeKey, NSKeyValueObservingOptions,
    NSObjectNSKeyValueObserverRegistration, NSString, NSURL,
};
use objc2_web_kit::{
    WKNavigation, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate,
    WKNavigationType, WKUIDelegate, WKWebView, WKWebViewConfiguration, WKWindowFeatures,
};
use url::Url;

/// Tells pages apart, also after they are gone.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct WebViewId(u64);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// What a page did, for [`crate::delegate::event`].
pub enum Event {
    UrlChanged(Url),
    TitleChanged(Option<String>),
    /// Loading a new page started.
    LoadStarted,
    /// The new page replaced the old one, and its document is being read.
    LoadCommitted,
    LoadFinished,
    HistoryChanged,
    /// The page wants to go somewhere: answer the request.
    Navigation(NavigationRequest),
    /// The page closed itself.
    Closed,
    /// The process that showed the page ended.
    Crashed,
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
    decide: Cell<Option<RcBlock<dyn Fn(WKNavigationActionPolicy)>>>,
}

impl NavigationRequest {
    pub fn allow(self) {
        if let Some(decide) = self.decide.take() {
            decide.call((WKNavigationActionPolicy::Allow,));
        }
    }

    pub fn deny(self) {
        if let Some(decide) = self.decide.take() {
            decide.call((WKNavigationActionPolicy::Cancel,));
        }
    }
}

impl Drop for NavigationRequest {
    fn drop(&mut self) {
        if let Some(decide) = self.decide.take() {
            decide.call((WKNavigationActionPolicy::Cancel,));
        }
    }
}

/// The values of a page that the app is told about when they change.
const OBSERVED: &[&str] = &["URL", "title", "canGoBack", "canGoForward"];

pub struct ObserverState {
    id: WebViewId,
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
                // SAFETY: The properties are there on every `WKWebView`.
                Some("URL") => match unsafe { view.URL() }.and_then(|url| url_of(&url)) {
                    Some(url) => Event::UrlChanged(url),
                    None => return,
                },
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
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_policy(
            &self,
            _: &WKWebView,
            action: &WKNavigationAction,
            decision_handler: &block2::DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            // SAFETY: The properties are there on every navigation action.
            let url = unsafe { action.request().URL() }.and_then(|url| url_of(&url));
            let Some(url) = url else {
                decision_handler.call((WKNavigationActionPolicy::Allow,));
                return;
            };
            let is_top_level = unsafe { action.targetFrame() }
                .is_none_or(|frame| unsafe { frame.isMainFrame() });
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
            };
            crate::delegate::event(self.ivars().id, Event::Navigation(request));
        }

        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn did_start(&self, _: &WKWebView, _: Option<&WKNavigation>) {
            crate::delegate::event(self.ivars().id, Event::LoadStarted);
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        fn did_commit(&self, _: &WKWebView, _: Option<&WKNavigation>) {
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
        fn did_fail_provisional(&self, _: &WKWebView, _: Option<&WKNavigation>, _: &NSError) {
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

        #[unsafe(method(webViewDidClose:))]
        fn did_close(&self, _: &WKWebView) {
            crate::delegate::event(self.ivars().id, Event::Closed);
        }
    }
);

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
        let observer = Observer::alloc(mtm).set_ivars(ObserverState { id });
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

    pub fn url(&self) -> Option<Url> {
        // SAFETY: The property is there on every `WKWebView`.
        unsafe { self.0.view.URL() }.and_then(|url| url_of(&url))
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
    pub fn evaluate_javascript(
        &self,
        script: impl AsRef<str>,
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
        // SAFETY: The handler has the signature that WebKit expects.
        unsafe {
            self.0.view.evaluateJavaScript_completionHandler(
                &NSString::from_str(script.as_ref()),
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
        configuration
    }
}
