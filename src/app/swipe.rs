//! Back and forward with two fingers on a Mac's trackpad, as in a browser. A swipe that scrolls something sideways
//! never leaves the page, and coasting after the fingers are lifted doesn't count.

use super::*;

/// How far the fingers go before letting go leaves the page, in points.
const FAR: f32 = 90.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Way {
    Back,
    Forward,
}

/// The swipe going on.
#[derive(Default)]
pub(super) struct Swipe {
    on: bool,
    /// It scrolled something, or a key was held: it's not for us until the fingers are lifted.
    taken: bool,
    sum: egui::Vec2,
}

impl Swipe {
    /// Take a frame's events. `left` is the sideways scrolling nothing on the page used. A finished swipe gives its way.
    fn feed(&mut self, events: &[egui::Event], left: f32) -> Option<Way> {
        let mut done = None;
        for e in events {
            let egui::Event::MouseWheel { delta, phase, source: egui::MouseWheelSource::Trackpad, modifiers, .. } = e else { continue };
            match phase {
                egui::TouchPhase::Start => *self = Swipe { on: true, ..Default::default() },
                egui::TouchPhase::Move if self.on => {
                    self.sum += *delta;
                    self.taken |= modifiers.any() || (delta.x != 0.0 && left == 0.0);
                }
                egui::TouchPhase::End => {
                    done = self.way().filter(|w| w.1 >= 1.0).map(|w| w.0);
                    *self = Swipe::default();
                }
                egui::TouchPhase::Cancel => *self = Swipe::default(),
                _ => {}
            }
        }
        done
    }

    /// Where it leads and how far it is (1 and more: letting go does it). None while it isn't clearly sideways.
    fn way(&self) -> Option<(Way, f32)> {
        let (x, y) = (self.sum.x.abs(), self.sum.y.abs());
        (self.on && !self.taken && x > 8.0 && x > 2.0 * y).then(|| (if self.sum.x > 0.0 { Way::Back } else { Way::Forward }, x / FAR))
    }
}

/// System Settings > Trackpad > More Gestures > "Swipe between pages", with two fingers.
#[cfg(target_os = "macos")]
fn wanted() -> bool {
    objc2_app_kit::NSEvent::isSwipeTrackingFromScrollEventsEnabled()
}

#[cfg(not(target_os = "macos"))]
fn wanted() -> bool {
    false
}

impl KubedogApp {
    /// Called when the whole page is drawn: only then it's known whether something scrolled.
    pub(super) fn swipe_ui(&mut self, ctx: &egui::Context, page: egui::Rect) {
        // If a menu closes before the fingers lift, the rest of that swipe still belongs to it.
        if !self.connected
            || self.feed.open
            || self.why.is_some()
            || self.dialog.is_some()
            || self.palette.is_some()
            || self.yaml_edit.is_some()
            || egui::Popup::is_any_open(ctx)
            || ctx.any_popup_open()
            || dropdown::list_open(ctx)
        {
            self.swipe = Swipe::default();
            return;
        }
        let done = ctx.input(|i| self.swipe.feed(&i.events, i.smooth_scroll_delta().x));
        let Some((way, far)) = self.swipe.way().or(done.map(|w| (w, 1.0))) else { return };
        let can = match way {
            Way::Back => self.can_step_back(),
            Way::Forward => !self.forward.is_empty(),
        };
        if !can || !(wanted() || self.screenshot.is_some()) {
            return;
        }
        match done {
            Some(Way::Back) => self.back_pressed(),
            Some(Way::Forward) => self.forward_pressed(),
            None => return arrow(ctx, page, way, far),
        }
        ctx.request_repaint();
    }
}

/// The arrow that comes in from the edge, in colour once letting go leaves the page.
fn arrow(ctx: &egui::Context, page: egui::Rect, way: Way, far: f32) {
    let (r, t) = (u(20.0), far.min(1.0));
    let (edge, side) = if way == Way::Back { (page.left(), 1.0) } else { (page.right(), -1.0) };
    let c = egui::pos2(edge + side * (r + 12.0) * (2.0 * t - 1.0), page.center().y);
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("swipe"))).with_clip_rect(page);
    let ready = far >= 1.0;
    p.circle(c, r, if ready { PRIMARY() } else { BG_CARD() }, Stroke::new(1.0, BORDER_DEFAULT()));
    let a = r * 0.34;
    let pts = vec![c + egui::vec2(side * a * 0.5, -a), c + egui::vec2(-side * a * 0.5, 0.0), c + egui::vec2(side * a * 0.5, a)];
    p.add(egui::Shape::line(pts, Stroke::new(2.0, if ready { Color32::WHITE } else { TEXT_MUTED() })));
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, MouseWheelSource as From, MouseWheelUnit, TouchPhase as Ph};

    fn ev(phase: Ph, x: f32, y: f32, source: From) -> Event {
        Event::MouseWheel { unit: MouseWheelUnit::Point, delta: egui::vec2(x, y), phase, source, modifiers: Modifiers::NONE }
    }

    /// Ten moves over a page that is `wide` points wide in a window of 400, a frame each.
    fn swipe(x: f32, y: f32, source: From, wide: f32) -> Option<Way> {
        let ctx = egui::Context::default();
        // As in the theme: at its edge a list doesn't bounce, so it leaves the swipe alone.
        ctx.all_styles_mut(|s| s.spacing.scroll.kinetic.rubber_band = false);
        let mut s = Swipe::default();
        let mut frames = vec![vec![Event::PointerMoved(egui::pos2(100.0, 100.0))], vec![], vec![ev(Ph::Start, 0.0, 0.0, source)]];
        frames.extend((0..10).map(|_| vec![ev(Ph::Move, x / 10.0, y / 10.0, source)]));
        frames.push(vec![ev(Ph::End, 0.0, 0.0, source)]);
        let mut got = None;
        for (i, events) in frames.into_iter().enumerate() {
            let raw = egui::RawInput { events, time: Some(i as f64 / 60.0), screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0))), ..Default::default() };
            let mut out = ctx.run_ui(raw, |ui| {
                egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| ui.allocate_space(egui::vec2(wide, 250.0)));
                got = got.or(ui.ctx().input(|i| s.feed(&i.events, i.smooth_scroll_delta().x)));
            });
            out.textures_delta.clear();
        }
        got
    }

    #[test]
    fn overview_dropdown_cancels_the_whole_swipe() {
        let ctx = egui::Context::default();
        let mut app = KubedogApp::new(ctx.clone(), Some("none".into()));
        app.demo = true;
        app.connected = true;
        app.view = View::ClusterOverview;
        app.open_page((View::Resource(Kind::Events), Some("Type")));
        let frame = |app: &mut KubedogApp, open, events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    if open {
                        let field = ui.label("Filter");
                        dropdown::list(ui, &field, "recent", "Recent filters", |_| {});
                    }
                    app.swipe_ui(ui.ctx(), ui.max_rect());
                },
            );
            out.textures_delta.clear();
        };
        let t = From::Trackpad;
        frame(&mut app, false, vec![ev(Ph::Start, 0.0, 0.0, t)]);
        frame(&mut app, true, vec![ev(Ph::Move, 150.0, 0.0, t)]);
        assert!(app.swipe.way().is_none());
        frame(
            &mut app,
            false,
            vec![ev(Ph::Move, 150.0, 0.0, t), ev(Ph::End, 0.0, 0.0, t)],
        );
        assert_eq!(app.view, View::Resource(Kind::Events));
        frame(&mut app, false, vec![ev(Ph::Start, 0.0, 0.0, t)]);
        frame(&mut app, false, vec![ev(Ph::Move, 150.0, 0.0, t)]);
        frame(&mut app, false, vec![ev(Ph::End, 0.0, 0.0, t)]);
        assert_eq!(app.view, View::ClusterOverview);
    }

    fn swipe_over_panel(open: impl FnOnce(&mut KubedogApp)) {
        let ctx = egui::Context::default();
        let mut app = KubedogApp::new(ctx.clone(), Some("none".into()));
        app.demo = true;
        app.connected = true;
        app.load_demo();
        app.view = View::ClusterOverview;
        app.set_view(View::Resource(Kind::Pods));
        let frame = |app: &mut KubedogApp, phase, x| {
            let input = egui::RawInput {
                events: vec![ev(phase, x, 0.0, From::Trackpad)],
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                app.feed_window(ui.ctx());
                app.why_panel(ui.ctx());
                app.swipe_ui(ui.ctx(), ui.max_rect());
            });
            out.textures_delta.clear();
        };
        frame(&mut app, Ph::Start, 0.0);
        open(&mut app);
        frame(&mut app, Ph::Move, 150.0);
        assert!(app.swipe.way().is_none());
        app.feed.open = false;
        app.why = None;
        frame(&mut app, Ph::Move, 150.0);
        frame(&mut app, Ph::End, 0.0);
        assert_eq!(app.view, View::Resource(Kind::Pods));
    }

    #[test]
    fn overview_swipe_over_the_bell() {
        swipe_over_panel(|app| app.feed.open = true);
    }

    #[test]
    fn overview_swipe_over_why() {
        swipe_over_panel(|app| {
            let pod = Selected {
                ctx: "demo-cluster".into(),
                kind: Kind::Pods,
                ns: "shop".into(),
                name: "worker-5c9d8-mm2kd".into(),
            };
            app.open_why(pod, egui::Pos2::ZERO);
        });
    }

    #[test]
    fn only_a_clear_swipe_leaves_the_page() {
        assert_eq!(swipe(150.0, 10.0, From::Trackpad, 100.0), Some(Way::Back));
        assert_eq!(swipe(-150.0, 10.0, From::Trackpad, 100.0), Some(Way::Forward));
        assert_eq!(swipe(50.0, 0.0, From::Trackpad, 100.0), None, "too short");
        assert_eq!(swipe(150.0, 120.0, From::Trackpad, 100.0), None, "slanting");
        assert_eq!(swipe(150.0, 0.0, From::Momentum, 100.0), None, "coasting");
        assert_eq!(swipe(150.0, 0.0, From::Wheel, 100.0), None, "a mouse's wheel");
    }

    #[test]
    fn scrolling_sideways_comes_first() {
        // A wide table at its left edge: on to the right it scrolls, to the left there's nothing, so that's back.
        assert_eq!(swipe(-150.0, 0.0, From::Trackpad, 2000.0), None);
        assert_eq!(swipe(150.0, 0.0, From::Trackpad, 2000.0), Some(Way::Back));
        // It reached its end on the way: the rest of the swipe doesn't count either.
        assert_eq!(swipe(-300.0, 0.0, From::Trackpad, 450.0), None);
    }

    #[test]
    fn turned_round_it_is_called_off() {
        let mut s = Swipe::default();
        let t = From::Trackpad;
        assert_eq!(s.feed(&[ev(Ph::Start, 0.0, 0.0, t), ev(Ph::Move, 120.0, 0.0, t)], 120.0), None);
        assert_eq!(s.way().map(|w| w.0), Some(Way::Back));
        assert_eq!(s.feed(&[ev(Ph::Move, -110.0, 0.0, t), ev(Ph::End, 0.0, 0.0, t)], -110.0), None);
    }
}
