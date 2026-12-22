use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2_core_graphics::{
    CGColor, CGContext as C, CGGradient, CGGradientDrawingOptions as Options, CGLineCap,
};
use objc2_foundation::{NSPoint, NSSize};

use super::overlay::{canvas, ease, gradient, now, panel, rect, timer, GOLD, ORANGE};

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Laser,
    Turbo,
    Plasma,
}

#[derive(Clone, Copy)]
struct Beam {
    from: NSPoint,
    to: NSPoint,
    alpha: f64,
    width: f64,
    hot_tip: bool,
}

#[derive(Clone, Copy)]
struct Orb {
    center: NSPoint,
    radius: f64,
    angle: f64,
    stretch: f64,
}

#[derive(Clone, Copy)]
struct Frame {
    beam: Option<Beam>,
    orb: Option<Orb>,
}

thread_local! {
    static TIP: Retained<CGGradient> = gradient(
        [[1.; 4], [1., 0.80, 0.35, 0.85], [1., 0.62, 0.11, 0.]],
        [0., 0.38, 1.],
    );
    static GLOW: Retained<CGGradient> = gradient(
        [[1., 0.62, 0.11, 0.58], [1., 0.62, 0.11, 0.]], [0., 1.],
    );
    static CORE: Retained<CGGradient> = gradient(
        [[1., 0.95, 0.78, 1.], GOLD, ORANGE, [0.70, 0.36, 0., 1.]],
        [0., 0.36, 0.76, 1.],
    );
    static FLASH: Retained<CGGradient> = gradient(
        [[1., 1., 1., 0.9], [1., 0.8, 0.35, 0.55], [0.; 4]], [0., 0.5, 1.],
    );
    static LASER_SHADOWS: [Retained<CGColor>; 2] = beam_shadows(1.);
    static PLASMA_SHADOWS: [Retained<CGColor>; 2] = beam_shadows(0.85);
}

fn beam_shadows(alpha: f64) -> [Retained<CGColor>; 2] {
    [ORANGE, GOLD].map(|color| CGColor::new_srgb(color[0], color[1], color[2], alpha * 0.9).into())
}

impl Beam {
    fn draw(self, ctx: &C) {
        let c = Some(ctx);
        if self.alpha > 0.005 {
            if self.alpha == 1. {
                LASER_SHADOWS.with(|colors| self.stroke(ctx, colors));
            } else if self.alpha == 0.85 {
                PLASMA_SHADOWS.with(|colors| self.stroke(ctx, colors));
            } else {
                self.stroke(ctx, &beam_shadows(self.alpha));
            }
        }
        if self.hot_tip {
            TIP.with(|tip| {
                C::draw_radial_gradient(c, Some(tip), self.to, 0., self.to, 24., Options::empty());
            });
        }
    }

    fn stroke(self, ctx: &C, shadows: &[Retained<CGColor>; 2]) {
        let c = Some(ctx);
        C::save_g_state(c);
        C::set_line_cap(c, CGLineCap::Round);
        for (blur, glow, color, width) in [
            (18., Some(&*shadows[0]), [1., 0.65, 0.14, 0.78], 10.5),
            (8., Some(&*shadows[1]), [1., 0.82, 0.36, 0.96], 3.8),
            (0., None, [1., 0.98, 0.92, 1.], 1.5),
        ] {
            C::set_shadow_with_color(c, NSSize::new(0., 0.), blur, glow);
            C::set_rgb_stroke_color(c, color[0], color[1], color[2], self.alpha * color[3]);
            C::set_line_width(c, width * self.width);
            C::move_to_point(c, self.from.x, self.from.y);
            C::add_line_to_point(c, self.to.x, self.to.y);
            C::stroke_path(c);
        }
        C::restore_g_state(c);
    }
}

impl Orb {
    fn draw(self, ctx: &C) {
        let c = Some(ctx);
        let zero = NSPoint::new(0., 0.);
        let r = self.radius;
        C::save_g_state(c);
        C::translate_ctm(c, self.center.x, self.center.y);
        C::rotate_ctm(c, self.angle);
        C::scale_ctm(c, self.stretch, 1.);
        GLOW.with(|glow| {
            C::draw_radial_gradient(
                c,
                Some(glow),
                zero,
                r * 0.15,
                zero,
                r * 2.15,
                Options::empty(),
            );
        });
        C::add_ellipse_in_rect(c, rect(-r, -r, 2. * r, 2. * r));
        C::clip(c);
        CORE.with(|core| {
            C::draw_radial_gradient(
                c,
                Some(core),
                NSPoint::new(-r * 0.25, r * 0.3),
                r * 0.08,
                zero,
                r,
                Options::DrawsAfterEndLocation,
            );
        });
        C::restore_g_state(c);
    }
}

struct Shot {
    style: Style,
    start: NSPoint,
    end: NSPoint,
    dx: f64,
    dy: f64,
    angle: f64,
    pull_us: u64,
    flight_us: u64,
    fade_us: u64,
}

impl Shot {
    fn new(start: NSPoint, end: NSPoint, style: &str) -> Self {
        let (style, pull_us, flight_us, fade_us) = match style {
            "turboStreak" => (Style::Turbo, 28_000, 102_000, 0),
            "plasmaLance" => (Style::Plasma, 15_000, 95_000, 120_000),
            _ => (Style::Laser, 0, 78_000, 125_000),
        };
        let dx = end.x - start.x;
        let dy = end.y - start.y;
        Self {
            style,
            start,
            end,
            dx,
            dy,
            angle: dy.atan2(dx),
            pull_us,
            flight_us,
            fade_us,
        }
    }

    fn at(&self, t: f64) -> NSPoint {
        NSPoint::new(self.start.x + self.dx * t, self.start.y + self.dy * t)
    }

    fn frame(&self, elapsed: f64) -> Frame {
        let pull = self.pull_us as f64;
        let flight = self.flight_us as f64;
        if elapsed >= pull + flight {
            let fade = (elapsed - pull - flight) / self.fade_us as f64;
            let (tail, alpha, width) = if self.style == Style::Laser {
                (
                    (fade * 0.92).min(0.95),
                    (1. - fade).powf(1.8),
                    1. - fade * 0.55,
                )
            } else {
                (0.42 + 0.58 * fade, (1. - fade).powi(2) * 0.7, 0.55)
            };
            return Frame {
                beam: Some(Beam {
                    from: self.at(tail),
                    to: self.end,
                    alpha,
                    width,
                    hot_tip: false,
                }),
                orb: None,
            };
        }
        if self.style == Style::Laser {
            return Frame {
                beam: Some(Beam {
                    from: self.start,
                    to: self.at(1. - (1. - elapsed / flight).powf(2.2)),
                    alpha: 1.,
                    width: 1.,
                    hot_tip: true,
                }),
                orb: None,
            };
        }
        let turbo = self.style == Style::Turbo;
        if elapsed < pull {
            let p = elapsed / pull;
            let (distance, radius) = if turbo {
                (9. * (p / 0.8).min(1.), 21. * (1. + 0.12 * p))
            } else {
                (6. * p, 20. * (1. + 0.1 * p))
            };
            let (sin, cos) = self.angle.sin_cos();
            return Frame {
                beam: None,
                orb: Some(Orb {
                    center: NSPoint::new(
                        self.start.x - cos * distance,
                        self.start.y - sin * distance,
                    ),
                    radius,
                    angle: self.angle,
                    stretch: 1.,
                }),
            };
        }
        let raw = (elapsed - pull) / flight;
        let t = 1. - (1. - raw).powi(3);
        let mid = 1. - (raw - 0.5).abs() * 2.;
        let center = self.at(t);
        Frame {
            beam: (!turbo).then(|| Beam {
                from: self.at((t - 0.58).max(0.)),
                to: center,
                alpha: 0.85,
                width: 0.72,
                hot_tip: false,
            }),
            orb: Some(Orb {
                center,
                radius: if turbo {
                    21. * (1. - 0.52 * t)
                } else {
                    20. * (1. - 0.5 * t)
                },
                angle: self.angle,
                stretch: 1. + (if turbo { 3.4 } else { 3.8 }) * mid,
            }),
        }
    }
}

pub fn launch(
    id: u64,
    origin: NSPoint,
    aim: NSPoint,
    style: &str,
    impact: impl FnOnce() + 'static,
) {
    let x = origin.x.min(aim.x) - 110.;
    let y = origin.y.min(aim.y) - 110.;
    let bounds = rect(
        x,
        y,
        origin.x.max(aim.x) + 110. - x,
        origin.y.max(aim.y) + 110. - y,
    );
    let window = panel(bounds);
    let shot = Shot::new(
        NSPoint::new(origin.x - x, origin.y - y),
        NSPoint::new(aim.x - x, aim.y - y),
        style,
    );
    let deadline = shot.pull_us + shot.flight_us;
    let on_impact = RefCell::new(Some((id, impact)));
    let state = Rc::new(Cell::new(shot.frame(0.)));
    let view = canvas(bounds.size, {
        let state = Rc::clone(&state);
        let first = Cell::new(true);
        move |ctx| {
            let frame = state.get();
            if first.replace(false) {
                crate::trace("flight_first_draw", id);
            }
            crate::trace("flight_frame", id);
            if let Some(beam) = frame.beam {
                beam.draw(ctx);
            }
            if let Some(orb) = frame.orb {
                orb.draw(ctx);
            }
        }
    });
    window.setContentView(Some(&view));
    view.setNeedsDisplay(true);
    let first_display = Retained::clone(&window);
    window.orderFrontRegardless();
    let started = now();
    timer(120., move |tick| {
        let elapsed = (now() - started) * 1_000_000.;
        let us = elapsed as u64;
        let finished = us >= deadline + shot.fade_us;
        if finished && shot.style == Style::Turbo {
            window.orderOut(None);
        }
        // Impact precedes expiration even if the run loop missed the entire fade.
        if sotto::core::impact(us, deadline, on_impact.borrow().is_none()) {
            let Some(arrive) = sotto::core::claim(&mut on_impact.borrow_mut(), id) else {
                return;
            };
            crate::trace("impact", id);
            splash(id, aim);
            arrive();
        }
        if finished {
            if shot.style != Style::Turbo {
                window.orderOut(None);
            }
            tick.invalidate();
        } else {
            state.set(shot.frame(elapsed));
            view.setNeedsDisplay(true);
        }
    });
    first_display.displayIfNeeded();
}

fn splash(id: u64, at: NSPoint) {
    let window = panel(rect(at.x - 45., at.y - 45., 90., 90.));
    let started = now();
    let view = canvas(NSSize::new(90., 90.), move |ctx| {
        let t = ease((now() - started) / 0.34, 0., 0.58);
        let opacity = 0.95 * (1. - t);
        let scale = 0.3 + t;
        let ring = 0.4 + 4.8 * t;
        let center = NSPoint::new(45., 45.);
        let circle = |r| rect(45. - r, 45. - r, r * 2., r * 2.);
        let c = Some(ctx);
        C::save_g_state(c);
        C::set_alpha(c, opacity);
        C::add_ellipse_in_rect(c, circle(18. * scale));
        C::clip(c);
        FLASH.with(|flash| {
            C::draw_radial_gradient(
                c,
                Some(flash),
                center,
                0.,
                center,
                20. * scale,
                Options::empty(),
            );
        });
        C::restore_g_state(c);
        C::set_rgb_stroke_color(c, GOLD[0], GOLD[1], GOLD[2], opacity);
        C::set_line_width(c, 2.2 * ring);
        C::stroke_ellipse_in_rect(c, circle(5. * ring));
        crate::trace("splash_frame", id);
    });
    window.setContentView(Some(&view));
    window.orderFrontRegardless();
    let animation = timer(120., move |tick| {
        view.setNeedsDisplay(true);
        if now() - started >= 0.34 {
            tick.invalidate();
        }
    });
    crate::later(0.42, move || {
        animation.invalidate();
        window.orderOut(None);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn laser_starts_with_a_zero_length_beam_and_live_tip() {
        let start = NSPoint::new(315., 110.);
        for end in [start, NSPoint::new(110., 900.)] {
            let shot = Shot::new(start, end, "laser");
            let frame = shot.frame(0.);
            let beam = frame.beam.unwrap();
            assert_eq!(beam.from, start);
            assert_eq!(beam.to, start);
            assert!(beam.hot_tip);
            assert_eq!((beam.alpha, beam.width), (1., 1.));
            assert!(frame.orb.is_none());
            assert_eq!(
                (shot.pull_us, shot.flight_us, shot.fade_us),
                (0, 78_000, 125_000)
            );
        }
    }

    #[test]
    fn pullback_starts_at_the_origin_without_stretch_or_trail() {
        let start = NSPoint::new(110., 250.);
        for (style, radius, timing) in [
            ("turboStreak", 21., (28_000, 102_000, 0)),
            ("plasmaLance", 20., (15_000, 95_000, 120_000)),
        ] {
            let shot = Shot::new(start, NSPoint::new(760., 110.), style);
            let frame = shot.frame(0.);
            let orb = frame.orb.unwrap();
            assert_eq!(orb.center, start);
            assert_eq!((orb.radius, orb.stretch), (radius, 1.));
            assert!(frame.beam.is_none());
            assert_eq!((shot.pull_us, shot.flight_us, shot.fade_us), timing);
        }
    }
}
