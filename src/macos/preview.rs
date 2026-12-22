use std::array;
use std::cell::Cell;
use std::f64::consts::TAU;
use std::ptr;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSBezierPath, NSColor,
    NSFont, NSFontDescriptorSystemDesignRounded, NSFontWeightBold, NSFontWeightMedium,
    NSFontWeightSemibold, NSImage, NSImageSymbolConfiguration, NSImageView, NSLineBreakMode,
    NSPanel, NSScreen, NSShadow, NSStatusWindowLevel, NSTextField, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_graphics::CGPath;
use objc2_foundation::{
    ns_string, MainThreadMarker, NSArray, NSDate, NSObject, NSPoint, NSRect, NSRunLoop,
    NSRunLoopCommonModes, NSSize, NSString,
};
use objc2_quartz_core::{
    kCAGradientLayerConic, CADisplayLink, CAGradientLayer, CALayer, CAShapeLayer, CATransaction,
};

const WIDTH: f64 = 1240.0;
const HEIGHT: f64 = 640.0;
const PADDING: f64 = 40.0;
const COLUMN_GAP: f64 = 16.0;
const COLUMN: f64 = (WIDTH - 2.0 * (PADDING + COLUMN_GAP)) / 3.0;
const ROW_GAP: f64 = 22.0;
const TITLE_GAP: f64 = 8.0;
const INSET: f64 = 12.0;
const CONTENT_GAP: f64 = 11.0;
const BARS: usize = 22;
const BAR: f64 = 3.0;
const WAVE_HEIGHT: f64 = 26.0;
const WAVE_WIDTH: f64 = BAR * (2 * BARS - 1) as f64;
const DOT: f64 = 7.0;
const DOT_GAP: f64 = 5.0;

#[derive(Clone, Copy, PartialEq)]
enum Design {
    Glass,
    Dark,
    Ring,
    Mirror,
    Glow,
}

const DESIGNS: [(Design, &str); 5] = [
    (Design::Glass, "1 · Classic Glass"),
    (Design::Dark, "2 · Minimal Dark"),
    (Design::Ring, "3 · Ring Pulse"),
    (Design::Mirror, "4 · Mirror Wave"),
    (Design::Glow, "5 · Breathing Glow"),
];

fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

fn rounded(size: f64, weight: f64) -> Retained<NSFont> {
    let descriptor = NSFont::systemFontOfSize_weight(size, weight)
        .fontDescriptor()
        .fontDescriptorWithDesign(unsafe { NSFontDescriptorSystemDesignRounded })
        .expect("rounded system font descriptor");
    NSFont::fontWithDescriptor_size(&descriptor, size).expect("rounded system font")
}

fn label(mtm: MainThreadMarker, text: &NSString, font: &NSFont) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(text, mtm);
    field.setFont(Some(font));
    field.sizeToFit();
    field
}

fn pill(
    root: &NSView,
    design: Design,
    column: usize,
    center: f64,
    content: f64,
) -> Retained<NSView> {
    let height = content + 2.0 * INSET;
    let radius = height / 2.0;
    let x = PADDING + column as f64 * (COLUMN + COLUMN_GAP);
    let frame = rect(x, center - radius, COLUMN, height);
    let dark = design == Design::Dark;
    if !dark {
        let glass = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(root.mtm()), frame);
        glass.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        glass.setMaterial(NSVisualEffectMaterial::HUDWindow);
        glass.setState(NSVisualEffectState::Active);
        let draw = RcBlock::new(move |bounds: NSRect| {
            NSColor::whiteColor().setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, radius, radius).fill();
            Bool::YES
        });
        glass.setMaskImage(Some(&NSImage::imageWithSize_flipped_drawingHandler(
            frame.size, false, &draw,
        )));
        root.addSubview(&glass);
    }
    let view = NSView::initWithFrame(NSView::alloc(root.mtm()), frame);
    view.setWantsLayer(true);
    view.setClipsToBounds(false);
    root.addSubview(&view);
    let layer = view.layer().expect("layer-backed pill");
    let tint = NSColor::blackColor().colorWithAlphaComponent(if dark { 0.78 } else { 0.22 });
    layer.setBackgroundColor(Some(&tint.CGColor()));
    layer.setCornerRadius(radius);
    let path = unsafe { CGPath::with_rounded_rect(view.bounds(), radius, radius, ptr::null()) };
    layer.setShadowPath(Some(&path));
    layer.setShadowOffset(NSSize::new(0.0, -6.0));
    layer.setShadowRadius(16.0);
    layer.setShadowOpacity(0.3);
    view
}

fn gradient(colors: &NSArray) -> Retained<CAGradientLayer> {
    let layer = CAGradientLayer::layer();
    // Core Animation takes an untyped NSArray containing only CGColors.
    unsafe { layer.setColors(Some(colors)) };
    layer
}

fn rim(view: &NSView, colors: &NSArray, pulse: bool, scale: f64) -> Retained<CAGradientLayer> {
    let line = if pulse { 1.5 } else { 1.0 };
    let height = view.bounds().size.height;
    // A square conic gradient keeps the angular sweep circular on a wide capsule.
    let extent = if pulse { COLUMN } else { height };
    let offset = (extent - height) / 2.0;
    let gradient = gradient(colors);
    gradient.setFrame(rect(0.0, -offset, COLUMN, extent));
    if pulse {
        gradient.setType(unsafe { kCAGradientLayerConic });
        gradient.setStartPoint(NSPoint::new(0.5, 0.5));
    } else {
        gradient.setStartPoint(NSPoint::new(0.5, 1.0));
        gradient.setEndPoint(NSPoint::new(0.5, 0.0));
    }
    let mask = CAShapeLayer::layer();
    mask.setFrame(gradient.bounds());
    mask.setContentsScale(scale);
    mask.setFillColor(None);
    mask.setStrokeColor(Some(&NSColor::whiteColor().CGColor()));
    mask.setLineWidth(line);
    let inner = rect(
        line / 2.0,
        offset + line / 2.0,
        COLUMN - line,
        height - line,
    );
    let radius = inner.size.height / 2.0;
    let path = unsafe { CGPath::with_rounded_rect(inner, radius, radius, ptr::null()) };
    mask.setPath(Some(&path));
    // The mask belongs only to this gradient and is not in a layer tree.
    unsafe { gradient.setMask(Some(&mask)) };
    view.layer().unwrap().addSublayer(&gradient);
    gradient
}

fn caption(view: &NSView, field: &NSTextField, leading_width: f64) -> f64 {
    let size = field.frame().size;
    let left = (COLUMN - leading_width - CONTENT_GAP - size.width) / 2.0;
    field.setFrameOrigin(NSPoint::new(
        left + leading_width + CONTENT_GAP,
        (view.bounds().size.height - size.height) / 2.0,
    ));
    view.addSubview(field);
    left
}

enum Accent {
    Static,
    Ring([Retained<CAGradientLayer>; 3]),
    Glow(Retained<CALayer>),
}

struct Row {
    bars: [Retained<CAGradientLayer>; BARS],
    dots: [Retained<CALayer>; 3],
    accent: Accent,
}

fn layout(root: &NSView, scale: f64) -> [Row; DESIGNS.len()] {
    let mtm = root.mtm();
    let title = rounded(13.0, unsafe { NSFontWeightBold });
    let status = rounded(14.0, unsafe { NSFontWeightSemibold });
    let result = rounded(14.0, unsafe { NSFontWeightMedium });
    let shadow = NSShadow::new();
    shadow.setShadowColor(Some(&NSColor::blackColor()));
    shadow.setShadowBlurRadius(3.0);
    shadow.setShadowOffset(NSSize::new(0.0, 0.0));
    let orange = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.62, 0.11, 1.0);
    let gold = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.8, 0.35, 1.0);
    let white = NSColor::whiteColor();
    let wave_colors: Retained<NSArray> =
        NSArray::from_slice(&[orange.CGColor().as_ref(), gold.CGColor().as_ref()]);
    let rim_colors: Retained<NSArray> = NSArray::from_slice(&[
        white.colorWithAlphaComponent(0.3).CGColor().as_ref(),
        white.colorWithAlphaComponent(0.05).CGColor().as_ref(),
    ]);
    let bright = orange.colorWithAlphaComponent(0.9).CGColor();
    let ring_colors: Retained<NSArray> = NSArray::from_slice(&[
        bright.as_ref(),
        gold.colorWithAlphaComponent(0.15).CGColor().as_ref(),
        bright.as_ref(),
    ]);
    let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(16.0, unsafe {
        NSFontWeightSemibold
    });
    let check = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        ns_string!("checkmark.circle.fill"),
        None,
    )
    .and_then(|image| image.imageWithSymbolConfiguration(&config))
    .expect("checkmark SF Symbol");
    let headings = DESIGNS.map(|(_, text)| label(mtm, &NSString::from_str(text), &title));
    let heading_height = headings[0].frame().size.height;
    let pill_height = WAVE_HEIGHT + 2.0 * INSET;
    let stride = heading_height + TITLE_GAP + pill_height + ROW_GAP;
    let top = (HEIGHT + DESIGNS.len() as f64 * stride - ROW_GAP) / 2.0;

    array::from_fn(|i| {
        let design = DESIGNS[i].0;
        let heading = &headings[i];
        let y = top - i as f64 * stride - heading_height;
        heading.setTextColor(Some(&white));
        heading.setShadow(Some(&shadow));
        heading.setFrameOrigin(NSPoint::new(PADDING, y));
        root.addSubview(heading);
        let center = y - TITLE_GAP - pill_height / 2.0;
        let listening = pill(root, design, 0, center, WAVE_HEIGHT);
        let mirrored = design == Design::Mirror;
        let left = if mirrored {
            (COLUMN - WAVE_WIDTH) / 2.0
        } else {
            let text = label(mtm, ns_string!("Listening"), &status);
            text.setAlphaValue(0.85);
            caption(&listening, &text, WAVE_WIDTH)
        };
        let wave_layer = listening.layer().unwrap();
        let bars = array::from_fn(|j| {
            let bar = gradient(&wave_colors);
            bar.setStartPoint(NSPoint::new(0.5, 0.0));
            bar.setEndPoint(NSPoint::new(0.5, 1.0));
            bar.setCornerRadius(BAR / 2.0);
            bar.setMasksToBounds(true);
            bar.setAnchorPoint(NSPoint::new(0.5, if mirrored { 0.5 } else { 0.0 }));
            bar.setPosition(NSPoint::new(
                left + BAR * (2.0 * j as f64 + 0.5),
                if mirrored { pill_height / 2.0 } else { INSET },
            ));
            wave_layer.addSublayer(&bar);
            bar
        });

        let text = label(mtm, ns_string!("Transcribing"), &status);
        text.setAlphaValue(0.85);
        let transcribing = pill(root, design, 1, center, text.frame().size.height);
        let left = caption(&transcribing, &text, 3.0 * DOT + 2.0 * DOT_GAP);
        let dot_layer = transcribing.layer().unwrap();
        let dots = array::from_fn(|j| {
            let dot = CALayer::layer();
            dot.setFrame(rect(
                left + j as f64 * (DOT + DOT_GAP),
                (dot_layer.bounds().size.height - DOT) / 2.0,
                DOT,
                DOT,
            ));
            dot.setCornerRadius(DOT / 2.0);
            dot.setBackgroundColor(Some(&orange.CGColor()));
            dot_layer.addSublayer(&dot);
            dot
        });

        let text = label(mtm, ns_string!("Hello, hello."), &result);
        text.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let size = check.size();
        let done = pill(
            root,
            design,
            2,
            center,
            text.frame().size.height.max(size.height),
        );
        let left = caption(&done, &text, size.width);
        let icon = NSImageView::imageViewWithImage(&check, mtm);
        icon.setContentTintColor(Some(&orange));
        icon.setFrame(rect(
            left,
            (done.bounds().size.height - size.height) / 2.0,
            size.width,
            size.height,
        ));
        done.addSubview(&icon);

        let pills = [listening, transcribing, done];
        let accent = match design {
            Design::Dark => Accent::Static,
            Design::Ring => Accent::Ring(pills.map(|view| rim(&view, &ring_colors, true, scale))),
            _ => {
                for view in &pills {
                    rim(view, &rim_colors, false, scale);
                }
                if design == Design::Glow {
                    wave_layer.setShadowColor(Some(&orange.CGColor()));
                    Accent::Glow(wave_layer)
                } else {
                    Accent::Static
                }
            }
        };
        Row { bars, dots, accent }
    })
}

struct Sheet {
    panel: Retained<NSPanel>,
    rows: [Row; DESIGNS.len()],
    last: Cell<Option<f64>>,
    heights: [Cell<(f64, f64)>; BARS],
}

impl Sheet {
    fn display(&self) {
        let t = NSDate::timeIntervalSinceReferenceDate_class();
        let previous = self.last.replace(Some(t));
        let fraction = previous.map(|last| ((t - last) / 0.08).clamp(0.0, 1.0));
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        for (i, state) in self.heights.iter().enumerate() {
            let x = i as f64;
            let v = 0.42
                + 0.34 * (t * 5.1 + x * 0.9).sin() * (t * 2.3 + x * 0.35).sin()
                + 0.18 * (t * 9.7 + x * 1.7).sin();
            let target = BAR.max(f64::from(v.clamp(0.06, 1.0) as f32) * WAVE_HEIGHT);
            // Each new level interrupts the previous 80 ms linear tween at its presentation height.
            let (from, to) = state.get();
            let height = fraction.map_or(target, |f| from + (to - from) * f);
            state.set((height, target));
            let bounds = rect(0.0, 0.0, BAR, height);
            for row in &self.rows {
                row.bars[i].setBounds(bounds);
            }
        }
        for i in 0..3 {
            let pulse = (t * 4.0 - i as f64 * 0.9).sin();
            let opacity = (0.35 + 0.65 * pulse * pulse) as f32;
            for row in &self.rows {
                row.dots[i].setOpacity(opacity);
            }
        }
        for row in &self.rows {
            match &row.accent {
                Accent::Static => {}
                Accent::Ring(rims) => {
                    let (sin, cos) = (t * TAU / 3.0).sin_cos();
                    let end = NSPoint::new(0.5 + 0.5 * cos, 0.5 - 0.5 * sin);
                    for rim in rims {
                        rim.setEndPoint(end);
                    }
                }
                Accent::Glow(layer) => {
                    let breath = (t * 2.4).sin();
                    layer.setShadowOpacity((0.35 + 0.25 * breath) as f32);
                    layer.setShadowRadius(18.0 + 6.0 * breath);
                }
            }
        }
        CATransaction::commit();
    }
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Sheet]
    struct SottoPreviewClock;

    impl SottoPreviewClock {
        #[unsafe(method(tick:))]
        fn tick(&self, _link: &CADisplayLink) {
            self.ivars().display();
        }
    }
);

pub fn show() {
    let mtm = MainThreadMarker::new().expect("designpreview runs on the main thread");
    NSApplication::sharedApplication(mtm)
        .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let frame = rect(0.0, 0.0, WIDTH, HEIGHT);
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        frame,
        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        NSBackingStoreType::Buffered,
        false,
    );
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setLevel(NSStatusWindowLevel);
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(false);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    if let Some(screen) = NSScreen::mainScreen(mtm) {
        let visible = screen.visibleFrame();
        panel.setFrameOrigin(NSPoint::new(
            visible.origin.x + (visible.size.width - WIDTH) / 2.0,
            visible.origin.y + (visible.size.height - HEIGHT) / 2.0,
        ));
    }
    let root = NSView::initWithFrame(NSView::alloc(mtm), frame);
    root.setWantsLayer(true);
    panel.setContentView(Some(&root));
    let rows = layout(&root, panel.backingScaleFactor());
    let clock = SottoPreviewClock::alloc(mtm).set_ivars(Sheet {
        panel,
        rows,
        last: Cell::new(None),
        heights: Default::default(),
    });
    let clock: Retained<SottoPreviewClock> = unsafe { msg_send![super(clock), init] };
    clock.ivars().display();
    clock.ivars().panel.orderFrontRegardless();
    // The main run loop owns the link, which retains its target and the standalone panel.
    unsafe {
        let link = root.displayLinkWithTarget_selector(&clock, sel!(tick:));
        link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes);
    }
}
