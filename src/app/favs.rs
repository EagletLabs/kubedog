//! Favorite pages: a star on every page of the sidebar (shown under the mouse) puts it in Favorites at the top.
//! Starred namespaces stay where they're chosen: first in the namespace menu, and on the Namespaces page.

use super::*;

/// A drag of a favorite, from its start until it ends.
#[derive(Clone)]
struct FavDrag {
    /// The row that is held.
    row: egui::Id,
    /// The choice of clusters the order belongs to (`layout_key`).
    layout: String,
    /// The order when the drag began.
    was: Vec<(String, String)>,
    /// The order was another one at some point, so the settings file may hold it.
    moved: bool,
    /// Escape ended it.
    escaped: bool,
}

/// Where the drag is kept between frames.
fn drag_id() -> egui::Id {
    egui::Id::new("fav_drag")
}

impl KubedogApp {
    /// How a page is kept in the settings file. Custom resources by their full name, so the place holds when
    /// clusters change.
    pub(super) fn fav_key(&self, v: View) -> Option<String> {
        match v {
            View::Custom(i) => self.crds.get(i as usize).map(|k| format!("crd:{}", k.key)),
            v => Some(view_name(v)),
        }
    }

    /// The page a kept name stands for, while it's there (a superpower that's off, a kind this cluster lacks: not).
    pub(super) fn fav_view(&self, key: &str) -> Option<View> {
        if let Some(k) = key.strip_prefix("crd:") {
            return self.crd_index(k).map(View::Custom);
        }
        let v = view_from_name(key)?;
        // A page that is now a tab of the Network: there while its tab is.
        if let Some(t) = network::tab_of(v) {
            return self.power_shown(t.power()).then_some(v);
        }
        if roomtabs::is_room(v) {
            return self.room_tabs().iter().any(|t| t.view() == v).then_some(v);
        }
        // A tab (KEDA's) is there while its switch shows it.
        if let Some(id) = powers::power_of(v).filter(|id| powers::is_tab(id)) {
            return self.power_shown(id).then_some(v);
        }
        let power = matches!(v, View::Op(_) | View::Access) || powers::OWN.iter().any(|o| o.3 == v);
        (!power || self.power_pages().iter().any(|p| secpage::page_of(p.0) == secpage::page_of(v)) || self.mon_has(v)).then_some(v)
    }

    /// A page of the sidebar with its star. `fav` is what it's called in Favorites.
    pub(super) fn nav_fav(&mut self, ui: &mut Ui, selected: bool, view: View, label: &str, fav: &str, suffix: Option<&str>) -> bool {
        let Some(key) = self.fav_key(view) else { return nav_item(ui, selected, label, suffix) };
        let on = self.favorites().iter().any(|f| f.0 == key);
        let (go, star) = nav_item_star(ui, selected, label, suffix, Some(on));
        if star {
            self.toggle_fav(&key, fav);
        }
        go
    }

    fn toggle_fav(&mut self, key: &str, label: &str) {
        if let Some(i) = self.favorites().iter().position(|f| f.0 == key) {
            self.favorites_mut().remove(i);
        } else {
            self.favorites_mut().push((key.to_string(), label.to_string()));
        }
        self.save();
    }

    /// Puts one favorite where another stands. Only those shown change places, among the places they hold; those this
    /// cluster doesn't show stay exactly where they are.
    fn move_fav(&mut self, key: &str, to: &str) {
        let places: Vec<usize> = self.favorites().iter().enumerate().filter(|(_, f)| self.fav_view(&f.0).is_some()).map(|(i, _)| i).collect();
        let mut shown: Vec<(String, String)> = places.iter().map(|&i| self.favorites()[i].clone()).collect();
        let at = |k: &str| shown.iter().position(|f| f.0 == k);
        let (Some(from), Some(to)) = (at(key), at(to)) else { return };
        if from != to {
            let x = shown.remove(from);
            shown.insert(to, x);
            let l = self.favorites_mut();
            for (i, f) in places.into_iter().zip(shown) {
                l[i] = f;
            }
        }
    }

    /// A drag of a favorite is over. Cancelled: the order from its start comes back. True when it has to be saved.
    fn end_drag(&mut self, drag: FavDrag, cancelled: bool) -> bool {
        // Another choice of clusters has its own order: nothing to put back here, and the one left behind was changed.
        if drag.layout != self.layout_key {
            return drag.moved;
        }
        // Only if these are still the same favorites: one may have been added or removed meanwhile.
        if cancelled && drag.was.len() == self.favorites().len() && drag.was.iter().all(|f| self.favorites().contains(f)) {
            *self.favorites_mut() = drag.was;
            // Something else may have saved the settings while the row was held.
            return drag.moved;
        }
        self.favorites() != drag.was.as_slice()
    }

    /// Escape that ends a drag of a favorite does nothing else. Called before anything in the frame reads the keys:
    /// it would also close the page (and with it a YAML edit), untick rows or clear a filter.
    pub(super) fn fav_drag_escape(&self, ctx: &egui::Context) {
        let Some(mut drag) = ctx.data(|d| d.get_temp::<FavDrag>(drag_id())) else { return };
        // egui has already ended the drag for this frame.
        if ctx.drag_stopped_id() != Some(drag.row) || !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return;
        }
        ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { key: egui::Key::Escape, .. })));
        drag.escaped = true;
        ctx.data_mut(|d| d.insert_temp(drag_id(), drag));
    }

    /// Opens a page the way its own place in the sidebar does.
    pub(super) fn go_page(&mut self, v: View) {
        match v {
            View::Custom(i) => self.open_custom(i),
            View::Resource(_) if self.view == v && self.selected.is_some() => self.navigate(v, None),
            _ => {
                self.powers.sel = None;
                self.incident.sel = None;
                self.pg_sel = None;
                self.es_sel = None;
                self.pu_sel = None;
                self.silo_sel = None;
                self.vllm_sel = None;
                self.redis_sel = None;
                self.idb_sel = None;
                self.dex.sel = None;
                self.hive.node = None;
                self.grafana.sel = None;
                self.set_view(v);
            }
        }
    }

    /// The Favorites part of the sidebar: the starred pages. New ones go last; drag one to move it, Escape puts it back.
    pub(super) fn sidebar_favs(&mut self, ui: &mut Ui) {
        let l: Vec<(String, String, View)> = self.favorites().iter().filter_map(|(k, n)| Some((k.clone(), n.clone(), self.fav_view(k)?))).collect();
        if l.is_empty() || !self.group_header(ui, "Favorites", "★") {
            return;
        }
        let mut rows: Vec<(String, egui::Rect)> = vec![];
        let (mut held, mut dropped) = (None, false);
        // A drag that stops without the button being let go was given up (Escape). The key itself is gone by now
        // (see `fav_drag_escape`), so the button is what's asked; with both in one frame, what that noted.
        let escaped = ui.data(|d| d.get_temp::<FavDrag>(drag_id())).is_some_and(|d| d.escaped);
        let cancelled = escaped || ui.input(|i| i.key_pressed(egui::Key::Escape) || !i.pointer.any_released());
        for (key, label, v) in l {
            let on = self.view == v && self.selected.is_none() && (!matches!(v, View::Custom(_)) || self.custom_sel.is_none());
            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), u(25.5)), Sense::hover());
            // Named after the page, so it stays the same row while it moves.
            let resp = ui.interact(rect, ui.id().with(("fav", &key)), Sense::click_and_drag());
            let (go, star) = nav_row(ui, rect, &resp, on, &label, None, Some(true));
            if resp.drag_started() {
                let drag = FavDrag { row: resp.id, layout: self.layout_key.clone(), was: self.favorites().to_vec(), moved: false, escaped: false };
                ui.data_mut(|d| d.insert_temp(drag_id(), drag));
            }
            if resp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            dropped |= resp.drag_stopped();
            // Also where it is let go: the last movement can come in the same frame. Not for a click that only slipped
            // off the row, which egui already calls a drag.
            if (resp.dragged() || resp.drag_stopped() && !cancelled) && ui.input(|i| i.pointer.is_decidedly_dragging()) {
                held = resp.interact_pointer_pos().map(|p| (key.clone(), p.y));
            }
            rows.push((key.clone(), rect));
            if star {
                self.toggle_fav(&key, &label);
            } else if go {
                self.go_page(v);
            }
        }
        if let Some(mut drag) = ui.data(|d| d.get_temp::<FavDrag>(drag_id())) {
            // Not after the clusters have changed under the pointer: this order is another one.
            if let Some((key, y)) = held.filter(|_| drag.layout == self.layout_key) {
                if let Some((to, _)) = rows.iter().find(|r| y < r.1.bottom()).or(rows.last()) {
                    self.move_fav(&key, to);
                    drag.moved |= self.favorites() != drag.was.as_slice();
                    ui.data_mut(|d| d.insert_temp(drag_id(), drag.clone()));
                }
            }
            if dropped {
                ui.data_mut(|d| d.remove::<FavDrag>(drag_id()));
                if self.end_drag(drag, cancelled) {
                    self.save();
                }
            }
        }
        ui.add_space(14.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_by_name() {
        for v in [View::Resource(Kind::Pods), View::Resource(Kind::Deployments), View::Helm, View::ClusterOverview, View::ServiceMap, View::Shells, View::Incident] {
            assert_eq!(view_from_name(&view_name(v)), Some(v), "{v:?}");
        }
        let p = Prefs { fav_pages: vec![("Pods".into(), "Pods".into()), ("crd:clusters.postgresql.cnpg.io".into(), "Cluster".into())], ..Default::default() };
        let back = prefs_from_json(&prefs_to_json(&p));
        assert_eq!(back.fav_pages, p.fav_pages);
    }

    #[test]
    fn dragging_a_favorite_moves_it() {
        let ctx = egui::Context::default();
        let mut a = KubedogApp::new(ctx.clone(), Some("none".into()));
        let names = |a: &KubedogApp| a.favorites().iter().map(|f| f.0.clone()).collect::<Vec<_>>();
        a.favorites_mut().clear();
        // The second is not in this cluster, so it isn't shown.
        for k in ["Pods", "crd:nothing.example.com", "Helm", "ClusterOverview"] {
            let k = if k.starts_with("crd:") { k.to_string() } else { view_name(view_from_name(k).unwrap_or(View::Helm)) };
            a.favorites_mut().push((k.clone(), k));
        }
        let was = names(&a);
        let frame = |a: &mut KubedogApp, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(220.0, 600.0))), events, ..Default::default() };
            let mut rows = 0.0;
            let mut out = ctx.run_ui(input, |ui| {
                rows = ui.cursor().top();
                a.sidebar_favs(ui);
            });
            out.textures_delta.clear();
            rows
        };
        let top = frame(&mut a, vec![]);
        // The middle of the n-th row under the heading.
        let row = |n: f32| {
            let s = ctx.global_style().spacing.item_spacing.y;
            egui::pos2(60.0, top + u(26.0) + s + n * (u(25.5) + s) + u(25.5) / 2.0)
        };
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let (from, to) = (row(2.0), row(0.0));
        frame(&mut a, vec![egui::Event::PointerMoved(from)]);
        frame(&mut a, vec![button(from, true)]);
        frame(&mut a, vec![egui::Event::PointerMoved(to)]);
        frame(&mut a, vec![egui::Event::PointerMoved(to)]);
        frame(&mut a, vec![button(to, false)]);
        // The one not shown stays second.
        assert_eq!(names(&a), [&was[3], &was[1], &was[0], &was[2]].map(|s| s.clone()));
    }

    /// A sidebar of its own to drag in: pages by name, one of them not shown where "-" stands before it.
    struct Bar {
        ctx: egui::Context,
        a: KubedogApp,
        top: f32,
        /// Escape is taken away before the sidebar is drawn, as a find bar would.
        used_up: bool,
    }

    impl Bar {
        fn new(pages: &[&str]) -> Bar {
            let ctx = egui::Context::default();
            let mut a = KubedogApp::new(ctx.clone(), Some("none".into()));
            *a.favorites_mut() = pages.iter().map(|k| (k.replace('-', "crd:"), k.to_string())).collect();
            for (k, n) in a.favorites() {
                assert_eq!(a.fav_view(k).is_none(), n.starts_with('-'), "{k}");
            }
            let mut b = Bar { ctx, a, top: 0.0, used_up: false };
            b.frame(vec![]);
            b.frame(vec![]);
            b
        }
        fn frame(&mut self, events: Vec<egui::Event>) {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(220.0, 600.0))), events, ..Default::default() };
            let mut out = self.ctx.clone().run_ui(input, |ui| {
                self.top = ui.cursor().top();
                if self.used_up {
                    ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                }
                self.a.sidebar_favs(ui);
            });
            out.textures_delta.clear();
        }
        fn order(&self) -> String {
            self.a.favorites().iter().map(|f| f.1.clone()).collect::<Vec<_>>().join(" ")
        }
        /// The middle of the n-th shown row.
        fn row(&self, n: usize) -> egui::Pos2 {
            let s = self.ctx.global_style().spacing.item_spacing.y;
            egui::pos2(60.0, self.top + u(26.0) + s + n as f32 * (u(25.5) + s) + u(25.5) / 2.0)
        }
        fn star(&self, n: usize) -> egui::Pos2 {
            egui::pos2(220.0 - u(13.0), self.row(n).y)
        }
        fn to(&mut self, p: egui::Pos2) {
            self.frame(vec![egui::Event::PointerMoved(p)]);
        }
        fn button(&mut self, pos: egui::Pos2, pressed: bool) {
            self.frame(vec![egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }]);
        }
        fn drag(&mut self, from: egui::Pos2, way: &[egui::Pos2]) {
            self.to(from);
            self.button(from, true);
            for p in way {
                self.to(*p);
                self.to(*p);
            }
            self.button(way.last().copied().unwrap_or(from), false);
            self.frame(vec![]);
        }
    }

    #[test]
    fn a_favorite_can_be_dragged_both_ways_and_past_the_ends() {
        let pages = ["Pods", "Helm", "ClusterOverview", "ServiceMap"];
        for (from, to, want) in [
            (0, 1, "Helm Pods ClusterOverview ServiceMap"),
            (0, 3, "Helm ClusterOverview ServiceMap Pods"),
            (3, 1, "Pods ServiceMap Helm ClusterOverview"),
            (2, 0, "ClusterOverview Pods Helm ServiceMap"),
        ] {
            let mut b = Bar::new(&pages);
            b.drag(b.row(from), &[b.row(to)]);
            assert_eq!(b.order(), want, "{from} to {to}");
        }
        // Above the heading, below the last row, and beside the sidebar: first, last, and by height alone.
        let mut b = Bar::new(&pages);
        b.drag(b.row(2), &[egui::pos2(60.0, -40.0)]);
        assert_eq!(b.order(), "ClusterOverview Pods Helm ServiceMap");
        let mut b = Bar::new(&pages);
        b.drag(b.row(1), &[egui::pos2(60.0, 590.0)]);
        assert_eq!(b.order(), "Pods ClusterOverview ServiceMap Helm");
        let mut b = Bar::new(&pages);
        b.drag(b.row(0), &[egui::pos2(900.0, b.row(2).y)]);
        assert_eq!(b.order(), "Helm ClusterOverview Pods ServiceMap");
        // One alone stays.
        let mut b = Bar::new(&["Pods"]);
        b.drag(b.row(0), &[egui::pos2(60.0, 590.0), egui::pos2(60.0, 0.0)]);
        assert_eq!(b.order(), "Pods");
    }

    #[test]
    fn a_click_opens_and_a_drag_does_not() {
        let pages = ["Pods", "Helm", "ClusterOverview"];
        let mut b = Bar::new(&pages);
        b.a.view = View::ServiceMap;
        b.drag(b.row(1), &[]);
        assert_eq!((b.a.view, b.order().as_str()), (View::Helm, "Pods Helm ClusterOverview"));
        // A hand that shakes a little still clicks.
        b.a.view = View::ServiceMap;
        b.drag(b.row(1), &[b.row(1) + egui::vec2(2.0, 2.0)]);
        assert_eq!((b.a.view, b.order().as_str()), (View::Helm, "Pods Helm ClusterOverview"));
        // A drag opens nothing, also one that ends where it began.
        b.a.view = View::ServiceMap;
        b.drag(b.row(1), &[b.row(2)]);
        assert_eq!((b.a.view, b.order().as_str()), (View::ServiceMap, "Pods ClusterOverview Helm"));
        b.drag(b.row(2), &[b.row(0), b.row(2)]);
        assert_eq!((b.a.view, b.order().as_str()), (View::ServiceMap, "Pods ClusterOverview Helm"));
    }

    #[test]
    fn the_star_still_removes_and_a_drag_from_it_does_not() {
        let mut b = Bar::new(&["Pods", "Helm", "ClusterOverview"]);
        b.drag(b.star(0), &[b.star(2)]);
        assert_eq!(b.order(), "Helm ClusterOverview Pods");
        b.drag(b.star(1), &[]);
        assert_eq!(b.order(), "Helm Pods");
    }

    #[test]
    fn each_choice_of_clusters_has_its_own_order() {
        let mut b = Bar::new(&["Pods", "Helm"]);
        b.a.active = vec!["shop".into()];
        b.a.select_layout();
        b.a.active = vec!["shop".into(), "web".into()];
        b.a.select_layout();
        b.drag(b.row(1), &[b.row(0)]);
        assert_eq!(b.order(), "Helm Pods");
        b.a.active = vec!["shop".into()];
        b.a.select_layout();
        assert_eq!(b.order(), "Pods Helm");
        // Kept and read back as it was left.
        b.a.active = vec!["shop".into(), "web".into()];
        b.a.select_layout();
        b.a.prefs = prefs_from_json(&prefs_to_json(&b.a.prefs));
        assert_eq!(b.order(), "Helm Pods");
    }

    /// The page that isn't shown stays where it is.
    #[test]
    fn a_favorite_not_shown_keeps_its_place() {
        let pages = ["Pods", "-nothing.example.com", "Helm", "ClusterOverview"];
        // Pods onto Helm.
        let mut b = Bar::new(&pages);
        b.drag(b.row(0), &[b.row(1)]);
        assert_eq!(b.order(), "Helm -nothing.example.com Pods ClusterOverview");
        // There and back in one drag: nothing changed.
        let mut b = Bar::new(&pages);
        b.drag(b.row(0), &[b.row(1), b.row(0)]);
        assert_eq!(b.order(), "Pods -nothing.example.com Helm ClusterOverview");
        // Helm onto Pods.
        let mut b = Bar::new(&pages);
        b.drag(b.row(1), &[b.row(0)]);
        assert_eq!(b.order(), "Helm -nothing.example.com Pods ClusterOverview");
    }

    #[test]
    fn a_shaky_click_at_a_row_s_edge_only_opens_the_page() {
        let mut b = Bar::new(&["Pods", "Helm", "ClusterOverview"]);
        b.a.view = View::ServiceMap;
        let from = b.row(0) + egui::vec2(0.0, u(25.5) / 2.0 - 1.0);
        b.drag(from, &[from + egui::vec2(0.0, 5.0)]);
        assert_eq!((b.a.view, b.order().as_str()), (View::Resource(Kind::Pods), "Pods Helm ClusterOverview"));
    }

    #[test]
    fn a_move_and_release_in_one_frame_counts() {
        let mut b = Bar::new(&["Pods", "Helm", "ClusterOverview"]);
        let (from, over, last) = (b.row(0), b.row(1), b.row(2));
        b.to(from);
        b.button(from, true);
        b.to(over);
        b.to(over);
        let release = egui::Event::PointerButton { pos: last, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() };
        b.frame(vec![egui::Event::PointerMoved(last), release]);
        assert_eq!(b.order(), "Helm ClusterOverview Pods");
    }

    #[test]
    fn escape_puts_the_order_back() {
        let escape = egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        // Also when something else has used up the key before the sidebar is drawn.
        for used_up in [false, true] {
            let mut b = Bar::new(&["Pods", "-nothing.example.com", "Helm", "ClusterOverview"]);
            let (from, to) = (b.row(0), b.row(2));
            b.to(from);
            b.button(from, true);
            b.to(to);
            b.to(to);
            assert_eq!(b.order(), "Helm -nothing.example.com ClusterOverview Pods");
            b.used_up = used_up;
            b.frame(vec![escape.clone()]);
            b.used_up = false;
            assert_eq!(b.order(), "Pods -nothing.example.com Helm ClusterOverview", "{used_up}");
            // The button is still down: nothing moves any more, and letting go opens nothing.
            b.a.view = View::ServiceMap;
            b.to(b.row(1));
            b.button(b.row(1), false);
            assert_eq!((b.a.view, b.order().as_str()), (View::ServiceMap, "Pods -nothing.example.com Helm ClusterOverview"));
        }
    }

    #[test]
    fn only_another_order_has_to_be_saved() {
        let mut b = Bar::new(&["Pods", "Helm"]);
        let mut drag = FavDrag { row: egui::Id::NULL, layout: b.a.layout_key.clone(), was: b.a.favorites().to_vec(), moved: false, escaped: false };
        assert!(!b.a.end_drag(drag.clone(), false));
        assert!(!b.a.end_drag(drag.clone(), true));
        b.a.move_fav("Helm", "Pods");
        drag.moved = true;
        assert!(b.a.end_drag(drag.clone(), false));
        // Given up: saved once more, in case the moved order was written meanwhile.
        assert!(b.a.end_drag(drag, true));
        assert_eq!(b.order(), "Pods Helm");
    }

    /// Hidden ones first, last and side by side: for every drag each keeps its exact position, the shown ones move as in a list of their own.
    #[test]
    fn hidden_favorites_never_move_wherever_they_are() {
        for pages in [
            vec!["-a.example.com", "Pods", "Helm", "ClusterOverview"],
            vec!["Pods", "Helm", "ClusterOverview", "-a.example.com"],
            vec!["-a.example.com", "-b.example.com", "Pods", "-c.example.com", "-d.example.com", "Helm", "ClusterOverview", "-e.example.com"],
        ] {
            let shown: Vec<&str> = pages.iter().copied().filter(|p| !p.starts_with('-')).collect();
            for from in 0..3 {
                for to in 0..3 {
                    let mut b = Bar::new(&pages);
                    b.drag(b.row(from), &[b.row(to)]);
                    let mut s = shown.clone();
                    let x = s.remove(from);
                    s.insert(to, x);
                    let mut s = s.into_iter();
                    let want: Vec<&str> = pages.iter().map(|p| if p.starts_with('-') { *p } else { s.next().unwrap() }).collect();
                    assert_eq!(b.order(), want.join(" "), "{pages:?}: {from} to {to}");
                }
            }
        }
    }

    fn escape() -> egui::Event {
        egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }
    }

    /// A drag whose row goes away never ends for the sidebar: the next drag has its own start to go back to.
    #[test]
    fn a_later_drag_goes_back_to_its_own_start() {
        let mut b = Bar::new(&["Pods", "Helm"]);
        b.a.prefs.powers.insert("keda".into(), "on".into());
        b.a.favorites_mut().push(("op:keda".into(), "op:keda".into()));
        b.frame(vec![]);
        b.frame(vec![]);
        let (last, first) = (b.row(2), b.row(0));
        b.to(last);
        b.button(last, true);
        b.to(first);
        b.to(first);
        assert_eq!(b.order(), "op:keda Pods Helm");
        b.a.prefs.powers.insert("keda".into(), "off".into());
        b.frame(vec![]);
        b.button(first, false);
        b.frame(vec![]);
        b.a.prefs.powers.insert("keda".into(), "on".into());
        b.frame(vec![]);
        // Another drag, given up.
        let (from, to) = (b.row(1), b.row(2));
        b.to(from);
        b.button(from, true);
        b.to(to);
        b.to(to);
        assert_eq!(b.order(), "op:keda Helm Pods");
        b.frame(vec![escape()]);
        b.button(to, false);
        assert_eq!(b.order(), "op:keda Pods Helm");
        // And dragging still works.
        b.drag(b.row(0), &[b.row(2)]);
        assert_eq!(b.order(), "Pods Helm op:keda");
    }

    /// One more, or one less, while a row is held: nothing is lost or brought back.
    #[test]
    fn a_favorite_added_or_removed_during_a_drag_stays_so() {
        for (add, esc, want) in [(true, false, "Helm Pods ServiceMap"), (true, true, "Helm Pods ServiceMap"), (false, false, "Helm"), (false, true, "Helm")] {
            let mut b = Bar::new(&["Pods", "Helm"]);
            let (from, to) = (b.row(0), b.row(1));
            b.to(from);
            b.button(from, true);
            b.to(to);
            b.to(to);
            b.a.toggle_fav(if add { "ServiceMap" } else { "Pods" }, "ServiceMap");
            b.frame(if esc { vec![escape()] } else { vec![] });
            b.button(to, false);
            b.frame(vec![]);
            assert_eq!(b.order(), want, "{add} {esc}");
        }
    }


    fn saves() -> u32 {
        SAVES.with(|s| s.get())
    }

    #[test]
    fn a_drag_saves_once_when_it_ends_with_another_order() {
        let mut b = Bar::new(&["Pods", "Helm", "ClusterOverview"]);
        let start = saves();
        let (from, to) = (b.row(0), b.row(2));
        b.to(from);
        b.button(from, true);
        b.to(to);
        b.to(to);
        b.frame(vec![]);
        assert_eq!((b.order().as_str(), saves()), ("Helm ClusterOverview Pods", start));
        b.button(to, false);
        b.frame(vec![]);
        assert_eq!(saves(), start + 1);
        // There and back, given up before anything moved, and a click: nothing to save.
        b.drag(b.row(0), &[b.row(2), b.row(0)]);
        let from = b.row(0);
        b.to(from);
        b.button(from, true);
        b.to(from + egui::vec2(20.0, 0.0));
        b.frame(vec![escape()]);
        b.button(from, false);
        b.drag(b.row(1), &[]);
        assert_eq!(saves(), start + 1);
    }

    /// Something else saves while the row is held: giving up writes the old order over it.
    #[test]
    fn escape_saves_the_old_order_again() {
        for back_first in [false, true] {
            let mut b = Bar::new(&["Pods", "Helm"]);
            let (from, to) = (b.row(0), b.row(1));
            b.to(from);
            b.button(from, true);
            b.to(to);
            b.to(to);
            b.a.save();
            if back_first {
                b.to(from);
                b.to(from);
            }
            let start = saves();
            b.frame(vec![escape()]);
            b.button(to, false);
            b.frame(vec![]);
            assert_eq!((b.order().as_str(), saves()), ("Pods Helm", start + 1), "{back_first}");
        }
    }

    #[test]
    fn a_change_of_clusters_during_a_drag_keeps_the_two_orders_apart() {
        for esc in [false, true] {
            let mut b = Bar::new(&["Pods", "Helm", "ClusterOverview"]);
            // `web` has the same favorites in another order.
            b.a.active = vec!["web".into()];
            b.a.select_layout();
            b.a.move_fav("Helm", "Pods");
            b.a.active = vec!["shop".into()];
            b.a.select_layout();
            let (from, to) = (b.row(0), b.row(2));
            b.to(from);
            b.button(from, true);
            b.to(to);
            b.to(to);
            b.a.active = vec!["web".into()];
            b.a.select_layout();
            b.frame(vec![]);
            b.to(b.row(1));
            b.frame(if esc { vec![escape()] } else { vec![] });
            b.button(b.row(1), false);
            b.frame(vec![]);
            assert_eq!(b.order(), "Helm Pods ClusterOverview", "{esc}");
            b.a.active = vec!["shop".into()];
            b.a.select_layout();
            assert_eq!(b.order(), "Helm ClusterOverview Pods", "{esc}");
        }
    }

    /// The whole window, drawn as the app draws it.
    struct Window {
        ctx: egui::Context,
        a: KubedogApp,
        /// Where the two favorites are.
        rows: Vec<egui::Pos2>,
    }

    impl Window {
        fn new() -> Window {
            let ctx = egui::Context::default();
            let mut a = KubedogApp::new(ctx.clone(), Some("none".into()));
            a.enter_demo();
            a.connected = true;
            *a.favorites_mut() = vec![("Pods".into(), "First favorite".into()), ("Helm".into(), "Second favorite".into())];
            let mut w = Window { ctx, a, rows: vec![] };
            w.frame(vec![]);
            let shapes = w.frame(vec![]);
            for name in ["First favorite", "Second favorite"] {
                let at = shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == name => Some(t.visual_bounding_rect().center()),
                    _ => None,
                });
                w.rows.push(at.expect(name));
            }
            w
        }
        fn frame(&mut self, events: Vec<egui::Event>) -> Vec<egui::epaint::ClippedShape> {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))), events, ..Default::default() };
            let mut out = self.ctx.clone().run_ui(input, |ui| eframe::App::ui(&mut self.a, ui, &mut eframe::Frame::_new_kittest()));
            out.textures_delta.clear();
            out.shapes
        }
        fn button(&mut self, pos: egui::Pos2, pressed: bool) {
            self.frame(vec![egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }]);
        }
        /// Holds the first favorite over the second.
        fn hold(&mut self) {
            let (from, to) = (self.rows[0], self.rows[1]);
            self.frame(vec![egui::Event::PointerMoved(from)]);
            self.button(from, true);
            self.frame(vec![egui::Event::PointerMoved(to)]);
            self.frame(vec![egui::Event::PointerMoved(to)]);
            assert_eq!(self.a.favorites()[0].0, "Helm");
        }
        /// Escape while it is held, alone or in the frame that lets go.
        fn give_up(&mut self, release_too: bool) {
            self.hold();
            let pos = self.rows[1];
            let mut events = vec![escape()];
            if release_too {
                events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
            }
            self.frame(events);
            self.button(pos, false);
            self.frame(vec![]);
            assert_eq!(self.a.favorites()[0].0, "Pods");
        }
    }

    #[test]
    fn escape_during_a_drag_only_ends_the_drag() {
        for release_too in [false, true] {
            // An object's page with its YAML being edited.
            let mut w = Window::new();
            let sel = Selected { ctx: "demo-cluster".into(), kind: Kind::Pods, ns: "default".into(), name: "web".into() };
            w.a.navigate(View::Resource(Kind::Pods), Some(sel));
            w.a.tab = Tab::Yaml;
            w.a.yaml_edit = Some(("key".into(), "typed: here".into()));
            w.give_up(release_too);
            assert!(w.a.selected.is_some(), "{release_too}");
            assert_eq!(w.a.yaml_edit.as_ref().map(|e| e.1.as_str()), Some("typed: here"), "{release_too}");
            // Without a drag it does what it did before.
            w.frame(vec![escape()]);
            assert!(w.a.selected.is_none() && w.a.yaml_edit.is_none());

            // A log filter.
            let mut w = Window::new();
            let sel = Selected { ctx: "demo-cluster".into(), kind: Kind::Pods, ns: "default".into(), name: "web".into() };
            w.a.navigate(View::Resource(Kind::Pods), Some(sel));
            w.a.tab = Tab::Logs;
            w.a.log_prefs.filter = "error".into();
            w.give_up(release_too);
            assert!(w.a.selected.is_some(), "{release_too}");
            assert_eq!(w.a.log_prefs.filter, "error", "{release_too}");
            w.frame(vec![escape()]);
            assert_eq!(w.a.log_prefs.filter, "");
        }
    }

    #[test]
    fn a_star_on_keda_s_old_page_keeps_working() {
        let mut a = KubedogApp::new(egui::Context::default(), Some("none".into()));
        let keda = View::Op(powers::op_index("keda").unwrap());
        // Not found: not there. On: there, and opens the KEDA tab of Autoscaling. Off: gone.
        assert_eq!(a.fav_view("op:keda"), None);
        a.prefs.powers.insert("keda".into(), "on".into());
        assert_eq!(a.fav_view("op:keda"), Some(keda));
        a.go_page(keda);
        assert_eq!((a.view, a.scaling_tab()), (View::Autoscaling, scaling::ScaleTab::Keda));
        a.prefs.powers.insert("keda".into(), "off".into());
        assert_eq!(a.fav_view("op:keda"), None);
        assert_eq!(a.fav_view("Autoscaling"), Some(View::Autoscaling));
    }
}
