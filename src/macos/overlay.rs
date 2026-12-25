use std::cell::{Cell, RefCell};
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::ptr::NonNull;
use std::sync::Arc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::{class, define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSEvent, NSFont, NSFontDescriptorSystemDesignRounded,
    NSFontWeightMedium, NSFontWeightSemibold, NSGraphicsContext, NSImage,
    NSImageSymbolConfiguration, NSImageView, NSPanel, NSScreen, NSStatusWindowLevel, NSTextField,
    NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_graphics::{
    CGColor, CGColorSpace, CGContext as C, CGGradient, CGGradientDrawingOptions as Options,
    CGLineCap,
};
use objc2_foundation::{
    ns_string, NSMouseInRect, NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes, NSSize, NSString,
    NSTimer,
};

use super::recorder::Levels;

const WIDTH: f64 = 620.;
const HEIGHT: f64 = 170.;
const BARS: usize = 26;
const WAVE_WIDTH: f64 = (BARS * 6 - 3) as f64;
const WAVE_HEIGHT: f64 = 26.;
const FADE: f64 = 0.14;
pub(super) const ORANGE: [f64; 4] = [1., 0.62, 0.11, 1.];
pub(super) const GOLD: [f64; 4] = [1., 0.8, 0.35, 1.];

#[link(name = "QuartzCore", kind = "framework")]
extern "C" {
    fn CACurrentMediaTime() -> f64;
}

pub(super) fn now() -> f64 {
    unsafe { CACurrentMediaTime() }
}

pub(super) fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

pub(super) fn panel(frame: NSRect) -> Retained<NSPanel> {
    let mtm = MainThreadMarker::new().unwrap();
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
    panel.setIgnoresMouseEvents(true);
    panel.setHidesOnDeactivate(false);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Transient,
    );
    panel
}

pub(super) fn timer(hz: f64, tick: impl Fn(&NSTimer) + 'static) -> Retained<NSTimer> {
    let _mtm = MainThreadMarker::new().unwrap();
    let block = RcBlock::new(move |timer: NonNull<NSTimer>| tick(unsafe { timer.as_ref() }));
    // Only the main run loop owns and invokes this block, including during menu tracking.
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(1. / hz, true, &block);
        NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        timer
    }
}

struct Paint(Box<dyn Fn(&C)>);

define_class!(
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Paint]
    struct SottoCanvas;

    impl SottoCanvas {
        #[unsafe(method(isOpaque))]
        fn is_opaque(&self) -> bool {
            false
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let Some(graphics) = NSGraphicsContext::currentContext() else { return };
            let ctx = graphics.CGContext();
            C::clear_rect(Some(&ctx), self.bounds());
            (self.ivars().0)(&ctx);
        }
    }
);

pub(super) fn canvas(size: NSSize, paint: impl Fn(&C) + 'static) -> Retained<NSView> {
    let view =
        SottoCanvas::alloc(MainThreadMarker::new().unwrap()).set_ivars(Paint(Box::new(paint)));
    let frame = NSRect::new(NSPoint::new(0., 0.), size);
    let view: Retained<SottoCanvas> = unsafe { msg_send![super(view), initWithFrame: frame] };
    view.into_super()
}

pub(super) fn gradient<const N: usize>(
    colors: [[f64; 4]; N],
    stops: [f64; N],
) -> Retained<CGGradient> {
    let space = CGColorSpace::new_device_rgb().unwrap();
    unsafe {
        CGGradient::with_color_components(Some(&space), colors.as_ptr().cast(), stops.as_ptr(), N)
            .expect("valid RGBA gradient")
            .into()
    }
}

// The system timing functions are cubic Béziers: elapsed time is x, not the curve parameter.
pub(super) fn ease(x: f64, x1: f64, x2: f64) -> f64 {
    if x <= 0. || x >= 1. {
        return x.clamp(0., 1.);
    }
    let a = 1. + 3. * (x1 - x2);
    let b = 3. * (x2 - 2. * x1);
    let c = 3. * x1;
    let mut t = x;
    for _ in 0..8 {
        let error = ((a * t + b) * t + c) * t - x;
        if error.abs() < 0.000_000_1 {
            break;
        }
        t -= error / ((3. * a * t + 2. * b) * t + c);
    }
    t * t * (3. - 2. * t)
}

fn oscillate(t: f64, leg: f64) -> f64 {
    let phase = (t.max(0.) / leg) % 2.;
    ease(1. - (1. - phase).abs(), 0.42, 0.58)
}

fn spring(t: f64) -> f64 {
    let w = TAU / 0.14;
    let decay = w * 0.88;
    let frequency = (w * w - decay * decay).sqrt();
    let (sin, cos) = (frequency * t).sin_cos();
    (1. - (-decay * t).exp() * (cos + decay / frequency * sin)).clamp(0., 1.)
}

thread_local! {
    static OVERLAY: Overlay = Overlay::new();
    static STROKE: Retained<CGGradient> = gradient([ORANGE, GOLD], [0., 1.]);
    static ORB: Retained<CGGradient> = gradient([GOLD, ORANGE, [0.7, 0.36, 0., 1.]], [0., 0.5, 1.]);
    static SHADOW: Retained<CGColor> = CGColor::new_srgb(0., 0., 0., 0.32).into();
    static RIM_GLOW: Retained<CGColor> = CGColor::new_srgb(1., 0.62, 0.11, 0.55).into();
    static ARC_GLOW: Retained<CGColor> = CGColor::new_srgb(1., 0.62, 0.11, 0.5).into();
    static ORB_GLOW: Retained<CGColor> = CGColor::new_srgb(1., 0.62, 0.11, 0.25).into();
}

struct Wave {
    samples: [f32; BARS],
    oldest: usize,
    unsettled: usize,
    hold: usize,
}

impl Default for Wave {
    fn default() -> Self {
        Self {
            samples: [0.; BARS],
            oldest: 0,
            unsettled: BARS,
            hold: 0,
        }
    }
}

impl Wave {
    fn update(&mut self, completed: impl Iterator<Item = f32>, preview: Option<f32>) {
        let tip = self.level(BARS - 1);
        let next = self.oldest;
        self.oldest = (next + 1) % BARS;
        self.unsettled = (self.unsettled + 1).min(BARS);

        let mut batch = [0.; BARS];
        let mut count = 0;
        for value in completed.take(BARS) {
            batch[count] = value;
            count += 1;
        }
        if count == 0 && preview.is_none() {
            self.samples[next] = if self.hold > 0 {
                self.hold -= 1;
                tip
            } else {
                tip * 0.84
            };
            return;
        }

        // Backfill only the provisional tail. Settled bars move with the display clock.
        self.hold = count.clamp(1, 24);
        let start = sotto::core::wave_start(self.unsettled, count, preview.is_some());
        let end = BARS - usize::from(preview.is_some());
        if count > 0 {
            let skip = count - (end - start);
            // A late tick can squeeze a short attack out of the visible suffix.
            if skip > 0 && start < BARS - 1 {
                let peak = batch[..skip].iter().copied().fold(0., f32::max);
                let penultimate = count + usize::from(preview.is_some()) - 2;
                batch[penultimate] = batch[penultimate].max(peak);
            }
            for (i, value) in (start..end).zip(&batch[skip..count]) {
                self.samples[(self.oldest + i) % BARS] = value.clamp(0., 1.);
            }
            self.unsettled = usize::from(preview.is_some());
        }
        if let Some(value) = preview {
            self.samples[next] = value.clamp(0., 1.);
        }
    }

    fn level(&self, i: usize) -> f32 {
        self.samples[(self.oldest + i) % BARS]
    }

    fn draw(&self, ctx: &C, left: f64) {
        let c = Some(ctx);
        C::save_g_state(c);
        C::set_line_width(c, 3.);
        C::set_line_cap(c, CGLineCap::Round);
        for i in 0..BARS {
            let level = self.level(i) as f64;
            let x = left + 1.5 + i as f64 * 6.;
            let half = ((level * WAVE_HEIGHT).max(3.5) - 3.) / 2.;
            C::move_to_point(c, x, -half);
            C::add_line_to_point(c, x, half);
        }
        C::replace_path_with_stroked_path(c);
        C::clip(c);
        STROKE.with(|gradient| {
            C::draw_linear_gradient(
                c,
                Some(gradient),
                NSPoint::new(0., -13.),
                NSPoint::new(0., 13.),
                Options::empty(),
            );
        });
        C::restore_g_state(c);
    }
}

fn capsule(ctx: &C, width: f64, height: f64) {
    let c = Some(ctx);
    let x = (width - height) / 2.;
    let r = height / 2.;
    C::move_to_point(c, -x, r);
    C::add_line_to_point(c, x, r);
    C::add_arc(c, x, 0., r, FRAC_PI_2, -FRAC_PI_2, 1);
    C::add_line_to_point(c, -x, -r);
    C::add_arc(c, -x, 0., r, -FRAC_PI_2, -3. * FRAC_PI_2, 1);
    C::close_path(c);
}

// Move the mask outside the view so only its blurred shadow is composited.
fn shadow(ctx: &C, color: &CGColor, blur: f64, y: f64, mask: impl FnOnce()) {
    let c = Some(ctx);
    C::save_g_state(c);
    C::translate_ctm(c, 0., HEIGHT * 2.);
    C::set_shadow_with_color(c, NSSize::new(0., y - HEIGHT * 2.), blur, Some(color));
    mask();
    C::restore_g_state(c);
}

fn light_trail(ctx: &C, width: f64, stroke: f64, glow: &CGColor, path: impl Fn()) {
    let c = Some(ctx);
    C::save_g_state(c);
    C::set_line_cap(c, CGLineCap::Round);
    shadow(ctx, glow, 3., 0., || {
        C::set_line_width(c, 4.);
        path();
        C::stroke_path(c);
    });
    C::set_line_width(c, stroke);
    path();
    C::replace_path_with_stroked_path(c);
    C::clip(c);
    STROKE.with(|gradient| {
        C::draw_linear_gradient(
            c,
            Some(gradient),
            NSPoint::new(-width / 2., 0.),
            NSPoint::new(width / 2., 0.),
            Options::DrawsBeforeStartLocation | Options::DrawsAfterEndLocation,
        );
    });
    C::restore_g_state(c);
}

fn shell(ctx: &C, size: NSSize, time: f64, alpha: f64) {
    let c = Some(ctx);
    let w = size.width;
    let h = size.height;
    C::save_g_state(c);
    C::set_alpha(c, alpha);
    SHADOW.with(|color| {
        shadow(ctx, color, 20., -8., || {
            capsule(ctx, w, h);
            C::fill_path(c);
        });
    });
    C::set_gray_fill_color(c, 0., 0.26);
    capsule(ctx, w, h);
    C::fill_path(c);
    let length = 2. * (w - h) + PI * (h - 2.5);
    let dashes = [0.18 * length, 0.32 * length];
    let phase = -(time / 2.25).fract() * length;
    unsafe { C::set_line_dash(c, phase, dashes.as_ptr(), dashes.len()) };
    RIM_GLOW.with(|color| {
        light_trail(ctx, w, 1.5, color, || capsule(ctx, w - 2.5, h - 2.5));
    });
    C::restore_g_state(c);
}

fn hovering_orb(ctx: &C, elapsed: f64, alpha: f64) {
    let c = Some(ctx);
    C::save_g_state(c);
    C::set_alpha(c, alpha);
    C::translate_ctm(c, 0., -3. + 6. * oscillate(elapsed, 1.35));
    let head = -TAU * (elapsed / 0.95).fract();
    ARC_GLOW.with(|color| {
        light_trail(ctx, 54., 1.75, color, || {
            C::add_arc(c, 0., 0., 27., head, head - 0.34 * TAU, 1);
        });
    });
    let circle = rect(-21., -21., 42., 42.);
    let mask = || C::fill_ellipse_in_rect(c, circle);
    ORB_GLOW.with(|color| shadow(ctx, color, 30., 0., mask));
    RIM_GLOW.with(|color| shadow(ctx, color, 14., 0., mask));
    C::add_ellipse_in_rect(c, circle);
    C::clip(c);
    let center = NSPoint::new(-0.12 * 42., 0.18 * 42.);
    ORB.with(|gradient| {
        C::draw_radial_gradient(
            c,
            Some(gradient),
            center,
            2.,
            center,
            26.,
            Options::DrawsBeforeStartLocation | Options::DrawsAfterEndLocation,
        );
    });
    C::restore_g_state(c);
}

fn rounded_font(size: f64, weight: f64) -> Retained<NSFont> {
    let descriptor = NSFont::systemFontOfSize_weight(size, weight)
        .fontDescriptor()
        .fontDescriptorWithDesign(unsafe { NSFontDescriptorSystemDesignRounded })
        .expect("rounded system font");
    NSFont::fontWithDescriptor_size(&descriptor, size).unwrap()
}

fn label(mtm: MainThreadMarker, text: &NSString) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(text, mtm);
    field.setFont(Some(&rounded_font(14., unsafe { NSFontWeightSemibold })));
    field.setTextColor(Some(&NSColor::labelColor().colorWithAlphaComponent(0.88)));
    field.sizeToFit();
    field
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Listening,
    Transcribing,
    Error,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Owner {
    id: u64,
    generation: u64,
}

impl Owner {
    fn matches(self, callback: Self) -> bool {
        sotto::core::owns_overlay(self.id, self.generation, callback.id, callback.generation)
    }
}

struct Overlay {
    panel: Retained<NSPanel>,
    glass: Retained<NSVisualEffectView>,
    drawing: Retained<NSView>,
    listening: Retained<NSTextField>,
    warning: Retained<NSImageView>,
    message: Retained<NSTextField>,
    owner: Cell<Owner>,
    phase: Cell<Phase>,
    rim_start: Cell<f64>,
    merge_start: Cell<f64>,
    fade_start: Cell<Option<f64>>,
    first_draw: Cell<bool>,
    first_orb: Cell<bool>,
    shell_size: Cell<NSSize>,
    left: Cell<f64>,
    wave: RefCell<Wave>,
    levels: RefCell<Option<Arc<Levels>>>,
    pump: RefCell<Option<Retained<NSTimer>>>,
}

impl Overlay {
    fn new() -> Self {
        let mtm = MainThreadMarker::new().unwrap();
        let frame = rect(0., 0., WIDTH, HEIGHT);
        let panel = panel(frame);
        let root = NSView::initWithFrame(NSView::alloc(mtm), frame);
        root.setWantsLayer(true);
        let glass = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
        glass.setMaterial(NSVisualEffectMaterial::Menu);
        glass.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        glass.setState(NSVisualEffectState::Active);
        glass.setWantsLayer(true);
        glass.layer().unwrap().setMasksToBounds(true);
        let drawing = canvas(frame.size, |ctx| OVERLAY.with(|overlay| overlay.draw(ctx)));
        let listening = label(mtm, ns_string!("Listening"));
        let message = NSTextField::wrappingLabelWithString(ns_string!(""), mtm);
        message.setFont(Some(&rounded_font(13., unsafe { NSFontWeightMedium })));
        message.setTextColor(Some(&NSColor::labelColor().colorWithAlphaComponent(0.9)));
        message.setPreferredMaxLayoutWidth(440.);
        message.setMaximumNumberOfLines(3);
        let symbol = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            ns_string!("exclamationmark.triangle.fill"),
            None,
        )
        .unwrap();
        let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(15., unsafe {
            NSFontWeightSemibold
        });
        let icon = symbol.imageWithSymbolConfiguration(&config).unwrap();
        let warning = NSImageView::imageViewWithImage(&icon, mtm);
        warning.setContentTintColor(Some(&NSColor::systemYellowColor()));
        warning.setFrameSize(icon.size());
        root.addSubview(&glass);
        root.addSubview(&drawing);
        root.addSubview(&listening);
        root.addSubview(&warning);
        root.addSubview(&message);
        panel.setContentView(Some(&root));
        let overlay = Self {
            panel,
            glass,
            drawing,
            listening,
            warning,
            message,
            owner: Cell::default(),
            phase: Cell::new(Phase::Listening),
            rim_start: Cell::new(0.),
            merge_start: Cell::new(0.),
            fade_start: Cell::new(None),
            first_draw: Cell::new(false),
            first_orb: Cell::new(false),
            shell_size: Cell::new(NSSize::new(0., 0.)),
            left: Cell::new(0.),
            wave: RefCell::default(),
            levels: RefCell::default(),
            pump: RefCell::default(),
        };
        overlay.layout(Phase::Listening);
        overlay
    }

    fn place(&self) {
        let mtm = MainThreadMarker::new().unwrap();
        let pointer = NSEvent::mouseLocation();
        let frame = NSScreen::screens(mtm)
            .iter()
            .find(|screen| NSMouseInRect(pointer, screen.frame(), false))
            .map(|screen| screen.visibleFrame())
            .or_else(|| NSScreen::mainScreen(mtm).map(|screen| screen.visibleFrame()));
        if let Some(frame) = frame {
            let target = rect(
                frame.origin.x + (frame.size.width - WIDTH) / 2.,
                frame.origin.y + 46.,
                WIDTH,
                HEIGHT,
            );
            if self.panel.frame() != target {
                self.panel.setFrame_display(target, false);
            }
        }
    }

    fn set_shell(&self, size: NSSize, opacity: f64) {
        self.shell_size.set(size);
        self.glass.setFrame(rect(
            (WIDTH - size.width) / 2.,
            (HEIGHT - size.height) / 2.,
            size.width,
            size.height,
        ));
        self.glass
            .layer()
            .unwrap()
            .setCornerRadius(size.height / 2.);
        self.glass.setAlphaValue(opacity);
    }

    fn layout(&self, phase: Phase) {
        self.phase.set(phase);
        self.listening.setHidden(phase != Phase::Listening);
        self.warning.setHidden(phase != Phase::Error);
        self.message.setHidden(phase != Phase::Error);
        let (field, leading) = match phase {
            Phase::Listening => (&self.listening, NSSize::new(WAVE_WIDTH, WAVE_HEIGHT)),
            Phase::Transcribing => unreachable!("Merge keeps the listening layout"),
            Phase::Error => (&self.message, self.warning.frame().size),
        };
        let text = field.intrinsicContentSize();
        let width = leading.width + 11. + text.width;
        let height = text.height.max(leading.height);
        let left = -width / 2.;
        self.left.set(left);
        self.set_shell(
            NSSize::new((width + 42.).max(210.), (height + 22.).max(46.)),
            1.,
        );
        if phase == Phase::Error {
            self.warning.setFrameOrigin(NSPoint::new(
                WIDTH / 2. + left,
                (HEIGHT - leading.height) / 2.,
            ));
        }
        field.setFrame(rect(
            WIDTH / 2. + left + leading.width + 11.,
            (HEIGHT - text.height) / 2.,
            text.width,
            text.height,
        ));
        field.setBounds(rect(0., 0., text.width, text.height));
        field.setAlphaValue(1.);
    }

    fn draw(&self, ctx: &C) {
        let id = self.owner.get().id;
        if self.first_draw.replace(false) {
            crate::trace("overlay_first_draw", id);
        }
        crate::trace("overlay_frame", id);
        let c = Some(ctx);
        let time = now();
        C::save_g_state(c);
        C::translate_ctm(c, WIDTH / 2., HEIGHT / 2.);
        let opacity = self.glass.alphaValue();
        if opacity > 0. {
            shell(
                ctx,
                self.shell_size.get(),
                time - self.rim_start.get(),
                opacity,
            );
        }
        match self.phase.get() {
            Phase::Listening => self.wave.borrow().draw(ctx, self.left.get()),
            Phase::Transcribing => {
                let elapsed = time - self.merge_start.get();
                if opacity > 0. {
                    let scale = 0.2 + opacity * 0.8;
                    C::save_g_state(c);
                    C::scale_ctm(c, scale, scale);
                    C::set_alpha(c, opacity);
                    self.wave.borrow().draw(ctx, self.left.get());
                    C::restore_g_state(c);
                }
                if opacity < 1. {
                    if self.first_orb.replace(false) {
                        crate::trace("orb_first_draw", id);
                    }
                    hovering_orb(ctx, elapsed, 1. - opacity);
                }
            }
            Phase::Error => {}
        }
        C::restore_g_state(c);
    }

    fn start_pump(&self, hz: f64) {
        if let Some(pump) = self.pump.take() {
            pump.invalidate();
        }
        self.pump
            .replace(Some(timer(hz, |_| OVERLAY.with(Overlay::tick))));
    }

    fn tick(&self) {
        let time = now();
        if let Some(start) = self.fade_start.get() {
            self.panel
                .setAlphaValue(1. - ease((time - start) / FADE, 0.42, 0.58));
        }
        if let Some(levels) = self.levels.borrow().as_ref() {
            let mut wave = self.wave.borrow_mut();
            if levels.snapshot() {
                wave.update(std::iter::from_fn(|| levels.pop()), levels.preview());
            } else {
                wave.update(std::iter::empty(), None);
            }
        }
        if self.phase.get() == Phase::Transcribing && self.glass.alphaValue() > 0. {
            let opacity = 1. - spring(time - self.merge_start.get());
            let text = self.listening.bounds().size;
            let w = WAVE_WIDTH + 11. + text.width + 42.;
            self.set_shell(
                NSSize::new(42. + (w - 42.) * opacity, 42. + 6. * opacity),
                opacity,
            );
            let scale = 0.2 + opacity * 0.8;
            self.listening.setFrame(rect(
                WIDTH / 2. + (self.left.get() + WAVE_WIDTH + 11.) * scale,
                (HEIGHT - text.height * scale) / 2.,
                text.width * scale,
                text.height * scale,
            ));
            self.listening
                .setBounds(rect(0., 0., text.width, text.height));
            self.listening.setAlphaValue(opacity);
        }
        self.drawing.setNeedsDisplay(true);
    }

    fn show(&self, id: u64, phase: Phase, levels: Option<Arc<Levels>>) -> Owner {
        let previous = self.owner.get();
        let owner = Owner {
            id,
            generation: previous.generation + 1,
        };
        self.owner.set(owner);
        self.fade_start.set(None);
        self.levels.replace(levels);
        self.wave.replace(Wave::default());
        self.first_draw.set(true);
        let visible = self.panel.isVisible();
        let merging = self.phase.get() == Phase::Transcribing;
        if !visible || merging {
            self.rim_start.set(now());
        }
        if phase == Phase::Listening || previous.id != id || !visible {
            self.place();
        }
        if phase != Phase::Listening || self.phase.get() != Phase::Listening {
            self.layout(phase);
        }
        self.drawing.setNeedsDisplay(true);
        self.panel.setAlphaValue(1.);
        if !visible {
            self.panel.orderFrontRegardless();
        }
        self.panel.displayIfNeeded();
        unsafe {
            let _: () = msg_send![class!(CATransaction), flush];
        }
        if merging || self.pump.borrow().is_none() {
            self.start_pump(60.);
        }
        owner
    }

    fn fade(&self, owner: Owner) {
        if !self.owner.get().matches(owner) || self.fade_start.get().is_some() {
            return;
        }
        self.levels.take();
        self.fade_start.set(Some(now()));
        crate::later(FADE, move || OVERLAY.with(|overlay| overlay.remove(owner)));
    }

    fn remove(&self, owner: Owner) {
        if !self.owner.get().matches(owner) {
            return;
        }
        self.owner.set(Owner {
            id: owner.id,
            generation: owner.generation + 1,
        });
        if let Some(pump) = self.pump.take() {
            pump.invalidate();
        }
        self.levels.take();
        self.panel.orderOut(None);
        self.panel.setAlphaValue(0.);
        self.wave.replace(Wave::default());
        self.fade_start.set(None);
    }
}

pub fn prepare() {
    STROKE.with(|_| {});
    SHADOW.with(|_| {});
    RIM_GLOW.with(|_| {});
    ORB.with(|_| {});
    ORB_GLOW.with(|_| {});
    ARC_GLOW.with(|_| {});
    OVERLAY.with(|overlay| {
        overlay.place();
        overlay.panel.displayIfNeeded();
    });
}

pub fn listen(id: u64, levels: Arc<Levels>) {
    OVERLAY.with(|overlay| {
        if id >= overlay.owner.get().id {
            overlay.show(id, Phase::Listening, Some(levels));
        }
    });
}

pub fn merge(id: u64) {
    OVERLAY.with(|overlay| {
        if overlay.owner.get().id != id || overlay.levels.take().is_none() {
            return;
        }
        overlay.merge_start.set(now());
        overlay.first_orb.set(true);
        overlay.phase.set(Phase::Transcribing);
        overlay.start_pump(120.);
        overlay.tick();
    });
}

pub fn error(id: u64, message: &str, seconds: f64) {
    OVERLAY.with(|overlay| {
        if id < overlay.owner.get().id {
            return;
        }
        overlay.message.setStringValue(&NSString::from_str(message));
        let owner = overlay.show(id, Phase::Error, None);
        crate::later(seconds, move || OVERLAY.with(|overlay| overlay.fade(owner)));
    });
}

pub fn hide(id: u64) {
    OVERLAY.with(|overlay| {
        let owner = overlay.owner.get();
        if owner.id == id {
            overlay.fade(owner);
        }
    });
}

pub fn vanish(id: u64) {
    OVERLAY.with(|overlay| {
        let owner = overlay.owner.get();
        if owner.id == id {
            overlay.remove(owner);
        }
    });
}

pub fn origin() -> NSPoint {
    OVERLAY.with(|overlay| {
        let frame = overlay.panel.frame();
        NSPoint::new(
            frame.origin.x + frame.size.width / 2.,
            frame.origin.y + frame.size.height / 2.,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settled_bars_move_one_slot_per_tick_across_bursts_and_wrap() {
        for preview in [None, Some(0.75)] {
            let mut wave = Wave::default();
            wave.update((1..=BARS).map(|i| i as f32 / 32.), preview);
            let offset = usize::from(preview.is_some());
            assert_eq!(wave.level(24), (25 + offset) as f32 / 32.);
            assert_eq!(wave.level(25), preview.unwrap_or(26. / 32.));
            for tick in 1..=36 {
                let before: [f32; BARS] = std::array::from_fn(|i| wave.level(i));
                if tick % 6 == 0 {
                    wave.update((1..=6).map(|i| i as f32 / 8.), preview);
                    for i in 0..6 {
                        assert_eq!(wave.level(20 - offset + i), (i + 1) as f32 / 8.);
                    }
                } else {
                    wave.update(std::iter::empty(), None);
                }
                for i in 0..BARS - offset - (tick - 1) % 6 - 1 {
                    assert_eq!(wave.level(i), before[i + 1], "tick {tick}, bar {i}");
                }
            }
        }
    }

    #[test]
    fn missed_tick_keeps_a_short_leading_pulse_without_delaying_silence() {
        for preview in [None, Some(0.)] {
            let mut wave = Wave::default();
            wave.update([0.; 6].into_iter(), preview);
            for _ in 0..4 {
                wave.update(std::iter::empty(), None);
            }
            wave.update([0.7, 0., 1., 0., 0., 0.].into_iter(), preview);
            assert_eq!(wave.level(24), 0.7);
            assert_eq!(wave.level(25), 0.);
        }
    }

    #[test]
    fn early_burst_replaces_only_unsettled_bars_and_silence_is_immediate() {
        let mut wave = Wave::default();
        wave.update([0.2, 0.4].into_iter(), Some(0.6));
        wave.update(std::iter::empty(), None);
        wave.update([0.1, 0.3, 0.5, 0.7, 0.9, 1.2].into_iter(), Some(0.));
        assert_eq!(
            [21, 22, 23, 24, 25].map(|i| wave.level(i)),
            [0.2, 0.4, 0.9, 1., 0.]
        );
        wave.update(std::iter::empty(), Some(0.8));
        assert_eq!(wave.level(25), 0.8);
        wave.update([0., 0., 0.].into_iter(), None);
        assert_eq!(wave.level(22), 1.);
        assert_eq!([23, 24, 25].map(|i| wave.level(i)), [0.; 3]);
        wave.update([1.].into_iter(), Some(0.5));
        assert_eq!(wave.level(24), 0.);
        assert_eq!(wave.level(25), 0.5);
    }

    #[test]
    fn steady_signal_holds_between_callbacks_then_fades_until_fresh_input() {
        let mut wave = Wave::default();
        wave.update([0.5; 6].into_iter(), None);
        for _ in 0..6 {
            wave.update(std::iter::empty(), None);
            assert_eq!(wave.level(25), 0.5);
        }
        wave.update(std::iter::empty(), None);
        assert_eq!(wave.level(25), 0.5 * 0.84);
        wave.update([0.; 6].into_iter(), None);
        assert_eq!(wave.level(25), 0.);
        wave = Wave::default();
        wave.update(std::iter::empty(), None);
        assert!((0..BARS).all(|i| wave.level(i) == 0.));
        wave.update(std::iter::empty(), Some(1.));
        assert_eq!(wave.level(25), 1.);
    }
}
