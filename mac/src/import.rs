/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! The editor that turns Markdown into rows.

use linktree::{NodeKind, Place, markdown};
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSButton, NSColor, NSFont, NSModalResponseOK, NSOpenPanel, NSScrollView,
    NSTextDelegate, NSTextView, NSTextViewDelegate, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSNotification, NSObject, NSSize, ns_string};

use crate::app::App;
use crate::run_loop::defer;
use crate::ui::{self, LayoutView, rect};

const HELP: &str = "\
# Project

- [Page](https://example.com)
  - [Page beneath it](https://example.com/more)
- Folder
- 📝 Note
  > Text of the note
";

pub struct Views {
    source: Retained<NSTextView>,
    preview: Retained<NSTextView>,
    import: Retained<NSButton>,
}

define_class!(
    /// Keeps the preview up to date.
    // SAFETY: NSObject has no subclassing requirements, and this does not implement `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "TSImportController"]
    #[ivars = Views]
    pub struct ImportController;

    // SAFETY: There are no requirements.
    unsafe impl NSObjectProtocol for ImportController {}

    // SAFETY: The method has the right signature.
    unsafe impl NSTextDelegate for ImportController {
        #[unsafe(method(textDidChange:))]
        fn text_did_change(&self, _: &NSNotification) {
            self.update();
        }
    }

    // SAFETY: There are no requirements.
    unsafe impl NSTextViewDelegate for ImportController {}
);

impl ImportController {
    fn update(&self) {
        let views = self.ivars();
        let entries = markdown::parse(&views.source.string().to_string());
        let mut preview = String::new();
        for entry in &entries {
            let node = &entry.node;
            let icon = match (node.emoji.as_str(), node.kind) {
                ("", NodeKind::Project) => "▣",
                ("", NodeKind::Folder) => "🗂",
                ("", NodeKind::Note) => "📝",
                ("", NodeKind::Page) => "🌐",
                (emoji, _) => emoji,
            };
            let indent = "      ".repeat(entry.depth);
            preview.push_str(&format!("{indent}{icon}  {}\n", node.label()));
        }
        views.preview.setString(&ui::string(&preview));
        views.import.setEnabled(!entries.is_empty());
        views.import.setTitle(&ui::string(&match entries.len() {
            0 => "Import".to_owned(),
            1 => "Import 1 Tee".to_owned(),
            count => format!("Import {count} Tees"),
        }));
    }
}

fn text_view(
    is_editable: bool,
    mtm: MainThreadMarker,
) -> (Retained<NSScrollView>, Retained<NSTextView>) {
    let scroll = NSTextView::scrollableTextView(mtm);
    let text = scroll
        .documentView()
        .and_then(|view| view.downcast::<NSTextView>().ok())
        .expect("This is what the method is for");
    text.setRichText(false);
    text.setEditable(is_editable);
    text.setAllowsUndo(true);
    text.setAutomaticQuoteSubstitutionEnabled(false);
    text.setAutomaticDashSubstitutionEnabled(false);
    text.setAutomaticTextReplacementEnabled(false);
    text.setTextContainerInset(NSSize::new(6.0, 8.0));
    text.setTextColor(Some(&NSColor::labelColor()));
    (scroll, text)
}

pub fn show(app: &App) {
    let mtm = app.mtm;
    app.show_panel_window("import", || create(mtm));
}

fn create(mtm: MainThreadMarker) -> Retained<NSWindow> {
    let style =
        NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Resizable;
    // SAFETY: The window is not released when it closes.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            rect(0.0, 0.0, 860.0, 560.0),
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    window.setTitle(ns_string!("Import Tees"));
    window.setMinSize(NSSize::new(560.0, 320.0));

    let (source_scroll, source) = text_view(true, mtm);
    source.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(12.0, 0.0)));
    let (preview_scroll, preview) = text_view(false, mtm);
    preview.setFont(Some(&NSFont::systemFontOfSize(13.0)));
    let hint = ui::label(
        "Paste Markdown on the left. Headings become Projects and Folders.",
        12.0,
        mtm,
    );
    hint.setTextColor(Some(&NSColor::secondaryLabelColor()));

    let text = source.clone();
    let import = ui::text_button("Import", mtm, move |sender| {
        let entries = markdown::parse(&text.string().to_string());
        let sheet = sender
            .downcast_ref::<objc2_app_kit::NSView>()
            .and_then(|view| view.window());
        defer(move |app| {
            let top = Place {
                parent: None,
                index: 0,
            };
            let added = app.edit(|library| library.add_all(entries, top));
            if let Some(sheet) = sheet {
                sheet.close();
            }
            if let (Ok(ids), Some(window)) = (added, app.front_window()) &&
                let Some(id) = ids.first()
            {
                window.select(app, *id);
            }
        });
    });
    import.setKeyEquivalent(ns_string!("\r"));

    let controller = ImportController::alloc(mtm).set_ivars(Views {
        source: source.clone(),
        preview,
        import: import.clone(),
    });
    // SAFETY: This is the right signature for `init`.
    let controller: Retained<ImportController> = unsafe { msg_send![super(controller), init] };
    source.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    source.setString(ns_string!(""));
    controller.update();

    let opener = controller.clone();
    let open = ui::text_button("Open File…", mtm, move |sender| {
        let panel = NSOpenPanel::openPanel(mtm);
        let window = sender
            .downcast_ref::<objc2_app_kit::NSView>()
            .and_then(|view| view.window());
        let (panel_, controller) = (panel.clone(), opener.clone());
        let done = block2::RcBlock::new(move |response: isize| {
            let path = panel_.URL().and_then(|url| url.path());
            let Some(path) = path.filter(|_| response == NSModalResponseOK) else {
                return;
            };
            match std::fs::read(path.to_string()) {
                Ok(data) => {
                    let text = String::from_utf8_lossy(&data);
                    controller.ivars().source.setString(&ui::string(&text));
                    controller.update();
                },
                Err(error) => ui::alert(
                    None,
                    "The file could not be read",
                    &error.to_string(),
                    &["OK"],
                    None,
                    mtm,
                    |_| {},
                ),
            }
        });
        if let Some(window) = window {
            panel.beginSheetModalForWindow_completionHandler(&window, &done);
        }
    });
    let example = controller.clone();
    let help = ui::text_button("Show Example", mtm, move |_| {
        example.ivars().source.setString(&ui::string(HELP));
        example.update();
    });

    let view = LayoutView::new(mtm);
    view.addSubview(&hint);
    view.addSubview(&source_scroll);
    view.addSubview(&preview_scroll);
    view.addSubview(&open);
    view.addSubview(&help);
    view.addSubview(&import);
    view.set_layout(move |view| {
        let size = view.frame().size;
        let half = (size.width - 48.0) / 2.0;
        let height = size.height - 108.0;
        hint.setFrame(rect(16.0, 14.0, size.width - 32.0, 18.0));
        source_scroll.setFrame(rect(16.0, 42.0, half, height));
        preview_scroll.setFrame(rect(32.0 + half, 42.0, half, height));
        let bottom = size.height - 46.0;
        open.setFrame(rect(12.0, bottom, 110.0, 32.0));
        help.setFrame(rect(122.0, bottom, 130.0, 32.0));
        import.setFrame(rect(size.width - 172.0, bottom, 160.0, 32.0));
    });
    window.setContentView(Some(&view));
    window.makeFirstResponder(Some(&source));
    window
}
