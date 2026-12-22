use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};

use dispatch2::{DispatchQueue, DispatchQueueGlobalPriority, GlobalQueueIdentifier};
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::ProtocolObject;
use objc2::{
    define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::{
    NSAccessibility, NSAlert, NSApplication, NSAutoresizingMaskOptions as Mask, NSButton,
    NSCellImagePosition, NSColor, NSControlTextEditingDelegate, NSFocusRingType, NSFont,
    NSFontDescriptorSystemDesignRounded, NSFontWeightBold, NSFontWeightMedium,
    NSFontWeightSemibold, NSImage, NSImageSymbolConfiguration, NSImageView, NSLineBreakMode,
    NSScrollView, NSTableColumn, NSTableColumnResizingOptions, NSTableView,
    NSTableViewColumnAutoresizingStyle, NSTableViewDataSource, NSTableViewDelegate,
    NSTableViewSelectionHighlightStyle, NSTableViewStyle, NSTextAlignment, NSTextField,
    NSTextFieldDelegate, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindow, NSWindowStyleMask, NSWindowTitleVisibility,
    NSWorkspace,
};
use objc2_avf_audio::AVAudioPlayer;
use objc2_foundation::{
    ns_string, NSCharacterSet, NSDate, NSDateFormatter, NSDateFormatterStyle, NSIndexSet,
    NSNotification, NSObject, NSObjectProtocol, NSSize, NSString, NSURL,
};

use super::settings::controls::{rect, rounded, window};
use super::{app, delivery};
use crate::{history, later};

const WIDTH: f64 = 560.0;
const HEIGHT: f64 = 640.0;
const HEADER: f64 = 104.0;
const MARGIN: f64 = 16.0;
const PADDING: f64 = 12.0;
const GAP: f64 = 10.0;
const BUTTON: f64 = 21.0;
const BODY_Y: f64 = PADDING + BUTTON + 8.0;

pub(super) fn open_folder() {
    let result = history::directory().and_then(|path| {
        let url = NSURL::from_directory_path(path).ok_or("Invalid history folder path.")?;
        if NSWorkspace::sharedWorkspace().openURL(&url) {
            Ok(())
        } else {
            Err("Finder could not open the folder.".into())
        }
    });
    if let Err(error) = result {
        alert("Could not open the history folder", &error);
    }
}

fn alert(title: &str, message: &str) {
    let mtm = MainThreadMarker::new().unwrap();
    let Some(window) = NSApplication::sharedApplication(mtm).keyWindow() else {
        eprintln!("Sotto: {title}: {message}");
        return;
    };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(message));
    alert.beginSheetModalForWindow_completionHandler(&window, None);
}

struct Row {
    path: PathBuf,
    has_wav: bool,
    created_at: f64,
    duration: Option<f64>,
    transcript: Option<Retained<NSString>>,
    failed: bool,
    busy: bool,
}

impl Row {
    fn new(entry: history::Entry, has_wav: bool) -> Self {
        Self {
            busy: app::busy(&entry.path),
            path: entry.path,
            has_wav,
            created_at: entry.created_at,
            duration: (!entry.unfinished).then_some(entry.duration),
            transcript: entry
                .text
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(NSString::from_str),
            failed: entry.error.is_some(),
        }
    }

    fn body(&self) -> &NSString {
        if let Some(text) = &self.transcript {
            text
        } else if self.duration.is_none() {
            ns_string!("Not transcribed yet - press Retry to hear it become words.")
        } else if self.failed {
            ns_string!("Transcription didn't finish. Your audio is safe - press Retry.")
        } else {
            ns_string!("No words were heard in this one.")
        }
    }
}

#[derive(Default)]
struct Rows {
    all: Vec<Row>,
    visible: Vec<usize>,
    error: Option<String>,
}

impl Rows {
    fn get(&self, row: isize) -> Option<&Row> {
        self.all.get(*self.visible.get(row as usize)?)
    }

    fn filter(&mut self, query: &NSString) {
        self.visible.clear();
        let trimmed =
            query.stringByTrimmingCharactersInSet(&NSCharacterSet::whitespaceCharacterSet());
        if trimmed.is_empty() {
            self.visible.extend(0..self.all.len());
        } else {
            self.visible
                .extend(self.all.iter().enumerate().filter_map(|(index, entry)| {
                    entry
                        .transcript
                        .as_ref()?
                        .localizedCaseInsensitiveContainsString(&trimmed)
                        .then_some(index)
                }));
        }
    }
}

struct Playing {
    path: PathBuf,
    player: Retained<AVAudioPlayer>,
}

struct History {
    window: Retained<NSWindow>,
    table: Retained<NSTableView>,
    column: Retained<NSTableColumn>,
    search: Retained<NSTextField>,
    notice: Retained<NSTextField>,
    measure: Retained<NSTextField>,
    day: Retained<NSDateFormatter>,
    clock: Retained<NSDateFormatter>,
    rows: RefCell<Rows>,
    loading: Cell<u64>,
    playing: RefCell<Option<Playing>>,
    copied: RefCell<Option<PathBuf>>,
    retrying: RefCell<Option<PathBuf>>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = History]
    struct SottoHistory;

    unsafe impl NSObjectProtocol for SottoHistory {}
    unsafe impl NSTextFieldDelegate for SottoHistory {}

    unsafe impl NSControlTextEditingDelegate for SottoHistory {
        #[unsafe(method(controlTextDidChange:))]
        fn search_changed(&self, _: &NSNotification) {
            self.ivars().filter();
        }
    }

    unsafe impl NSTableViewDataSource for SottoHistory {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn number_of_rows(&self, _: &NSTableView) -> isize {
            self.ivars().rows.borrow().visible.len() as isize
        }
    }

    unsafe impl NSTableViewDelegate for SottoHistory {
        #[unsafe(method(tableView:shouldSelectRow:))]
        fn should_select(&self, _: &NSTableView, _: isize) -> bool {
            false
        }

        #[unsafe(method(tableView:heightOfRow:))]
        fn row_height(&self, _: &NSTableView, index: isize) -> f64 {
            let history = self.ivars();
            let rows = history.rows.borrow();
            let Some(row) = rows.get(index) else { return 0.0 };
            history.dimensions(row, index, rows.visible.len()).height
        }

        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view_for_row(&self, _: &NSTableView, _: Option<&NSTableColumn>, index: isize) -> Option<Retained<NSView>> {
            let rows = self.ivars().rows.borrow();
            rows.get(index).map(|row| {
                let size = self.ivars().dimensions(row, index, rows.visible.len());
                self.card(row, size)
            })
        }

        #[unsafe(method(tableViewColumnDidResize:))]
        fn column_resized(&self, _: &NSNotification) {
            self.ivars().table.reloadData();
        }
    }

    impl SottoHistory {
        #[unsafe(method(openHistoryFolder:))]
        fn folder(&self, _: &NSButton) {
            open_folder();
        }

        #[unsafe(method(copyTranscript:))]
        fn copy_transcript(&self, sender: &NSButton) {
            let history = self.ivars();
            let rows = history.rows.borrow();
            let Some(row) = rows.get(history.table.rowForView(sender)) else { return };
            let Some(text) = &row.transcript else { return };
            if !delivery::copy(&text.to_string()) {
                alert("Could not copy the transcript", "The clipboard is unavailable.");
                return;
            }
            let path = row.path.clone();
            history.copied.replace(Some(path.clone()));
            drop(rows);
            history.redraw_actions();
            later(1.2, move || with_history(|history| {
                if history.copied.borrow().as_ref() == Some(&path) {
                    history.copied.take();
                    history.redraw_actions();
                }
            }));
        }

        #[unsafe(method(togglePlayback:))]
        fn toggle_playback(&self, sender: &NSButton) {
            let history = self.ivars();
            let Some(path) = history.action_path(sender) else { return };
            if history.is_playing(&path) {
                history.stop();
                history.redraw_actions();
                return;
            }
            if let Err(error) = history.play(path) {
                alert("Could not play this recording", &error);
            }
            history.redraw_actions();
        }

        #[unsafe(method(deleteRecording:))]
        fn delete(&self, sender: &NSButton) {
            let history = self.ivars();
            let Some(path) = history.action_path(sender) else { return };
            if history.is_playing(&path) {
                history.stop();
            }
            match history::trash(&path) {
                Ok(()) => {
                    history.rows.borrow_mut().all.retain(|entry| entry.path != path);
                    history.filter();
                }
                Err(error) => alert("Could not move this recording to the Trash", &error),
            }
            refresh();
        }

        #[unsafe(method(retryRecording:))]
        fn retry(&self, sender: &NSButton) {
            let history = self.ivars();
            if history.retrying.borrow().is_some() {
                return;
            }
            let Some(path) = history.action_path(sender) else { return };
            history.retrying.replace(Some(path.clone()));
            history.redraw_actions();
            app::retry(path, |result| {
                with_history(|history| {
                    history.retrying.take();
                    history.redraw_actions();
                    history.reload();
                });
                if let Err(error) = result {
                    alert("Could not transcribe this recording", &error);
                }
            });
        }
    }
);

struct Dimensions {
    width: f64,
    height: f64,
    body_height: f64,
    bottom: f64,
}

impl History {
    fn dimensions(&self, row: &Row, index: isize, count: usize) -> Dimensions {
        let width = self.column.width();
        let text_width = width - 2.0 * (MARGIN + PADDING);
        self.measure.setStringValue(row.body());
        self.measure.setFont(Some(&body_font(row)));
        self.measure.setPreferredMaxLayoutWidth(text_width);
        let body_height = self
            .measure
            .cell()
            .unwrap()
            .cellSizeForBounds(rect(0.0, 0.0, text_width, f64::MAX))
            .height
            .ceil();
        let bottom = if index as usize + 1 == count {
            MARGIN
        } else {
            GAP
        };
        let top = if index == 0 { MARGIN } else { 0.0 };
        let height = top + PADDING + body_height + BODY_Y + bottom;
        Dimensions {
            width,
            height,
            body_height,
            bottom,
        }
    }

    fn reload(&self) {
        let generation = self.loading.get().wrapping_add(1);
        self.loading.set(generation);
        let queue = DispatchQueue::global_queue(GlobalQueueIdentifier::Priority(
            DispatchQueueGlobalPriority::Default,
        ));
        queue.exec_async(move || {
            let result = autoreleasepool(|_| {
                history::list().map(|entries| {
                    entries
                        .into_iter()
                        .map(|entry| {
                            let has_wav = entry.path.is_file();
                            (entry, has_wav)
                        })
                        .collect::<Vec<_>>()
                })
            });
            DispatchQueue::main().exec_async(move || {
                with_history(|history| {
                    // Older scans can finish after a retry, trash, or newer save.
                    if history.loading.get() != generation {
                        return;
                    }
                    let rows = match result {
                        Ok(entries) => Rows {
                            all: entries
                                .into_iter()
                                .map(|(entry, wav)| Row::new(entry, wav))
                                .collect(),
                            ..Rows::default()
                        },
                        Err(error) => Rows {
                            error: Some(format!("Could not load history: {error}")),
                            ..Rows::default()
                        },
                    };
                    history.rows.replace(rows);
                    history.filter();
                })
            });
        });
    }

    fn filter(&self) {
        let mut rows = self.rows.borrow_mut();
        rows.filter(&self.search.stringValue());
        self.notice.setHidden(!rows.visible.is_empty());
        if rows.visible.is_empty() {
            let message = if let Some(error) = &rows.error {
                error.as_str()
            } else if rows.all.is_empty() {
                "No dictations yet."
            } else {
                "No matches."
            };
            self.notice.setStringValue(&NSString::from_str(message));
        }
        drop(rows);
        self.table.reloadData();
    }

    fn redraw_actions(&self) {
        let range = self.table.rowsInRect(self.table.visibleRect());
        if range.length != 0 {
            self.table.reloadDataForRowIndexes_columnIndexes(
                &NSIndexSet::indexSetWithIndexesInRange(range),
                &NSIndexSet::indexSetWithIndex(0),
            );
        }
    }

    fn action_path(&self, sender: &NSButton) -> Option<PathBuf> {
        let rows = self.rows.borrow();
        let row = rows.get(self.table.rowForView(sender))?;
        if app::busy(&row.path) || self.retrying.borrow().as_ref() == Some(&row.path) {
            return None;
        }
        Some(row.path.clone())
    }

    fn is_playing(&self, path: &Path) -> bool {
        self.playing
            .borrow()
            .as_ref()
            .is_some_and(|p| p.path == path)
    }

    fn stop(&self) {
        if let Some(playing) = self.playing.take() {
            unsafe { playing.player.stop() };
        }
    }

    fn play(&self, path: PathBuf) -> Result<(), String> {
        let url = NSURL::from_file_path(&path).ok_or("Invalid recording path.")?;
        let player =
            unsafe { AVAudioPlayer::initWithContentsOfURL_error(AVAudioPlayer::alloc(), &url) }
                .map_err(|error| error.localizedDescription().to_string())?;
        self.stop();
        if !unsafe { player.play() } {
            return Err("Audio playback could not start.".into());
        }
        self.playing.replace(Some(Playing {
            path,
            player: player.clone(),
        }));
        Self::watch(player);
        Ok(())
    }

    fn watch(player: Retained<AVAudioPlayer>) {
        later(0.2, move || {
            with_history(|history| {
                if !history
                    .playing
                    .borrow()
                    .as_ref()
                    .is_some_and(|p| std::ptr::eq(&*p.player, &*player))
                {
                    return;
                }
                if unsafe { player.isPlaying() } {
                    Self::watch(player);
                } else {
                    history.playing.take();
                    history.redraw_actions();
                }
            })
        });
    }
}

fn body_font(row: &Row) -> Retained<NSFont> {
    NSFont::systemFontOfSize(if row.transcript.is_some() { 13.0 } else { 12.0 })
}

fn symbol(name: &str) -> Retained<NSImage> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)
        .expect("Sotto's SF Symbols require macOS 15")
}

fn white(alpha: f64) -> Retained<NSColor> {
    NSColor::whiteColor().colorWithAlphaComponent(alpha)
}

fn chip(view: &NSView, text: &str, x: f64, max_width: f64) -> f64 {
    let label = NSTextField::labelWithString(&NSString::from_str(text), view.mtm());
    label.setFont(Some(&NSFont::systemFontOfSize_weight(10.5, unsafe {
        NSFontWeightMedium
    })));
    label.setTextColor(Some(&NSColor::secondaryLabelColor()));
    label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    label.sizeToFit();
    let size = label.frame().size;
    let width = size.width.min(max_width.max(0.0));
    label.setFrame(rect(
        x,
        PADDING + (BUTTON - size.height) / 2.0,
        width,
        size.height,
    ));
    view.addSubview(&label);
    x + width + GAP
}

enum Action {
    Delete,
    Copy(bool),
    Play(bool),
    Retry(bool),
}

impl SottoHistory {
    fn action(&self, view: &NSView, right: f64, action: Action, enabled: bool) -> f64 {
        let (icon, label, selector) = match action {
            Action::Delete => ("trash", "Delete", sel!(deleteRecording:)),
            Action::Copy(false) => ("doc.on.doc", "Copy", sel!(copyTranscript:)),
            Action::Copy(true) => ("checkmark", "Copied", sel!(copyTranscript:)),
            Action::Play(false) => ("play.fill", "Play", sel!(togglePlayback:)),
            Action::Play(true) => ("stop.fill", "Stop", sel!(togglePlayback:)),
            Action::Retry(false) => ("arrow.clockwise", "Retry", sel!(retryRecording:)),
            Action::Retry(true) => ("hourglass", "Retry", sel!(retryRecording:)),
        };
        let (color, fill) = match action {
            Action::Copy(_) => (
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.72, 0.35, 1.0),
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.62, 0.11, 0.22),
            ),
            Action::Delete => (
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.45, 0.40, 1.0),
                white(0.07),
            ),
            _ => (NSColor::labelColor(), white(0.07)),
        };
        let title = NSString::from_str(label);
        let button = unsafe {
            NSButton::buttonWithTitle_image_target_action(
                &title,
                &symbol(icon),
                Some(self),
                Some(selector),
                self.mtm(),
            )
        };
        button.setBordered(false);
        button.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, unsafe {
            NSFontWeightMedium
        })));
        button.setSymbolConfiguration(Some(
            &NSImageSymbolConfiguration::configurationWithPointSize_weight(10.0, unsafe {
                NSFontWeightSemibold
            }),
        ));
        button.setImagePosition(NSCellImagePosition::ImageLeft);
        button.setImageHugsTitle(true);
        button.setContentTintColor(Some(&color));
        button.setAccessibilityLabel(Some(&title));
        button.setEnabled(enabled);
        button.sizeToFit();
        let width = button.frame().size.width + 16.0;
        let frame = rect(right - width, PADDING, width, BUTTON);
        button.setFrame(frame);
        view.addSubview(&rounded(self.mtm(), frame, BUTTON / 2.0, &fill, None));
        view.addSubview(&button);
        right - width - GAP
    }

    fn card(&self, row: &Row, size: Dimensions) -> Retained<NSView> {
        let mtm = self.mtm();
        let history = self.ivars();
        let outer =
            NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, size.width, size.height));
        let width = size.width - MARGIN * 2.0;
        let frame = rect(
            MARGIN,
            size.bottom,
            width,
            BODY_Y + size.body_height + PADDING,
        );
        let card = rounded(mtm, frame, 12.0, &white(0.05), Some(&white(0.07)));
        outer.addSubview(&card);
        let content = card.contentView().unwrap();
        let body = NSTextField::wrappingLabelWithString(row.body(), mtm);
        body.setFont(Some(&body_font(row)));
        body.setSelectable(row.transcript.is_some());
        if row.transcript.is_none() {
            body.setTextColor(Some(&NSColor::secondaryLabelColor()));
        }
        body.setFrame(rect(
            PADDING,
            BODY_Y,
            width - 2.0 * PADDING,
            size.body_height,
        ));
        content.addSubview(&body);

        let retrying = history.retrying.borrow();
        let pending = retrying.as_ref() == Some(&row.path);
        let available = !row.busy && !pending;
        let mut right = self.action(&content, width - PADDING, Action::Delete, available);
        if row.transcript.is_some() {
            let copied = history.copied.borrow().as_ref() == Some(&row.path);
            right = self.action(&content, right, Action::Copy(copied), true);
        }
        if row.has_wav {
            right = self.action(
                &content,
                right,
                Action::Play(history.is_playing(&row.path)),
                available,
            );
            if row.duration.is_none() || row.transcript.is_none() {
                right = self.action(
                    &content,
                    right,
                    Action::Retry(pending),
                    !row.busy && retrying.is_none(),
                );
            }
        }
        let date = NSDate::dateWithTimeIntervalSince1970(row.created_at);
        let stamp = format!(
            "{} · {}",
            history.day.stringFromDate(&date),
            history.clock.stringFromDate(&date)
        );
        let x = chip(&content, &stamp, PADDING, right - PADDING);
        if let Some(duration) = row.duration {
            chip(&content, &format!("{:.0}s", duration.ceil()), x, right - x);
        }
        outer
    }

    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let win = window(
            mtm,
            ns_string!("History"),
            NSSize::new(WIDTH, HEIGHT),
            NSWindowStyleMask::Resizable | NSWindowStyleMask::FullSizeContentView,
        );
        win.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        win.setTitlebarAppearsTransparent(true);
        win.setMinSize(NSSize::new(440.0, 320.0));
        let effect = NSVisualEffectView::initWithFrame(
            NSVisualEffectView::alloc(mtm),
            rect(0.0, 0.0, WIDTH, HEIGHT),
        );
        effect.setMaterial(NSVisualEffectMaterial::HUDWindow);
        effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        effect.setState(NSVisualEffectState::Active);
        let flex = Mask::ViewWidthSizable | Mask::ViewHeightSizable;
        effect.setAutoresizingMask(flex);
        win.setContentView(Some(&effect));

        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            rect(0.0, 0.0, WIDTH, HEIGHT - HEADER),
        );
        scroll.setDrawsBackground(false);
        scroll.setAutomaticallyAdjustsContentInsets(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setAutoresizingMask(flex);
        effect.addSubview(&scroll);
        let table = NSTableView::initWithFrame(NSTableView::alloc(mtm), scroll.bounds());
        table.setStyle(NSTableViewStyle::Plain);
        table.setHeaderView(None);
        table.setSelectionHighlightStyle(NSTableViewSelectionHighlightStyle::None);
        table.setBackgroundColor(&NSColor::clearColor());
        table.setIntercellSpacing(NSSize::new(0.0, 0.0));
        table.setAllowsColumnResizing(false);
        table.setAllowsColumnReordering(false);
        table.setAllowsTypeSelect(false);
        table.setColumnAutoresizingStyle(
            NSTableViewColumnAutoresizingStyle::LastColumnOnlyAutoresizingStyle,
        );
        table.setAutoresizingMask(Mask::ViewWidthSizable);
        let column =
            NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), ns_string!("dictation"));
        column.setWidth(scroll.contentSize().width);
        column.setResizingMask(NSTableColumnResizingOptions::AutoresizingMask);
        table.addTableColumn(&column);
        scroll.setDocumentView(Some(&table));

        let notice = NSTextField::wrappingLabelWithString(ns_string!(""), mtm);
        notice.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        notice.setTextColor(Some(&NSColor::secondaryLabelColor()));
        notice.setAlignment(NSTextAlignment::Center);
        notice.setFrame(rect(
            MARGIN,
            HEIGHT - HEADER - MARGIN - 60.0 - 60.0,
            WIDTH - MARGIN * 2.0,
            60.0,
        ));
        notice.setAutoresizingMask(Mask::ViewWidthSizable | Mask::ViewMinYMargin);
        notice.setHidden(true);
        effect.addSubview(&notice);

        let search = NSTextField::textFieldWithString(ns_string!(""), mtm);
        let day = NSDateFormatter::new();
        day.setDateFormat(Some(ns_string!("EEE MMM d")));
        let clock = NSDateFormatter::new();
        clock.setTimeStyle(NSDateFormatterStyle::ShortStyle);
        let ivars = History {
            window: win,
            table,
            column,
            search,
            notice,
            day,
            clock,
            measure: NSTextField::wrappingLabelWithString(ns_string!(""), mtm),
            rows: RefCell::default(),
            loading: Cell::new(0),
            playing: RefCell::default(),
            copied: RefCell::default(),
            retrying: RefCell::default(),
        };
        let this = Self::alloc(mtm).set_ivars(ivars);
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.header(&effect);
        let state = this.ivars();
        state.window.setInitialFirstResponder(Some(&state.search));
        unsafe {
            state
                .search
                .setDelegate(Some(ProtocolObject::from_ref(&*this)));
            state
                .table
                .setDelegate(Some(ProtocolObject::from_ref(&*this)));
            state
                .table
                .setDataSource(Some(ProtocolObject::from_ref(&*this)));
        }
        this
    }

    fn header(&self, view: &NSView) {
        let mtm = self.mtm();
        let title = NSTextField::labelWithString(ns_string!("History"), mtm);
        let bold = NSFont::systemFontOfSize_weight(20.0, unsafe { NSFontWeightBold });
        let rounded_font = bold
            .fontDescriptor()
            .fontDescriptorWithDesign(unsafe { NSFontDescriptorSystemDesignRounded })
            .unwrap();
        title.setFont(NSFont::fontWithDescriptor_size(&rounded_font, 20.0).as_deref());
        title.setFrame(rect(MARGIN, HEIGHT - 34.0 - 24.0, 150.0, 24.0));
        title.setAutoresizingMask(Mask::ViewMinYMargin);
        view.addSubview(&title);
        let folder = unsafe {
            NSButton::buttonWithImage_target_action(
                &symbol("folder"),
                Some(self),
                Some(sel!(openHistoryFolder:)),
                mtm,
            )
        };
        folder.setBordered(false);
        folder.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        let help = ns_string!("Open the raw history folder in Finder");
        folder.setToolTip(Some(help));
        folder.setAccessibilityLabel(Some(help));
        folder.setFrame(rect(
            WIDTH - MARGIN - 22.0,
            HEIGHT - 34.0 - 24.0,
            22.0,
            24.0,
        ));
        folder.setAutoresizingMask(Mask::ViewMinXMargin | Mask::ViewMinYMargin);
        view.addSubview(&folder);

        let y = HEIGHT - HEADER + 6.0;
        let width = WIDTH - 2.0 * MARGIN;
        let background = rounded(mtm, rect(MARGIN, y, width, 30.0), 9.0, &white(0.06), None);
        background.setAutoresizingMask(Mask::ViewWidthSizable | Mask::ViewMinYMargin);
        view.addSubview(&background);
        let glass = NSImageView::imageViewWithImage(&symbol("magnifyingglass"), mtm);
        glass.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        glass.setFrame(rect(MARGIN + 10.0, y + 7.0, 16.0, 16.0));
        glass.setAutoresizingMask(Mask::ViewMinYMargin);
        view.addSubview(&glass);
        let search = &self.ivars().search;
        search.setBezeled(false);
        search.setBordered(false);
        search.setDrawsBackground(false);
        search.setFocusRingType(NSFocusRingType::None);
        search.setUsesSingleLineMode(true);
        search.setPlaceholderString(Some(ns_string!("Search transcripts")));
        search.setAccessibilityLabel(Some(ns_string!("Search transcripts")));
        search.setFrame(rect(MARGIN + 32.0, y + 6.0, width - 42.0, 18.0));
        search.setAutoresizingMask(Mask::ViewWidthSizable | Mask::ViewMinYMargin);
        view.addSubview(search);
    }
}

thread_local! {
    static HISTORY: OnceCell<Retained<SottoHistory>> = const { OnceCell::new() };
}

fn with_history(f: impl FnOnce(&History)) {
    HISTORY.with(|cell| {
        if let Some(controller) = cell.get() {
            f(controller.ivars());
        }
    });
}

pub fn show() {
    let mtm = MainThreadMarker::new().unwrap();
    HISTORY.with(|cell| {
        let history = cell.get_or_init(|| SottoHistory::new(mtm)).ivars();
        history.reload();
        history.window.makeKeyAndOrderFront(None);
        NSApplication::sharedApplication(mtm).activate();
    });
}

pub fn refresh() {
    with_history(|history| {
        if history.window.isVisible() {
            history.reload();
        }
    });
}
