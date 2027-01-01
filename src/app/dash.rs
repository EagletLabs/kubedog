//! Dashboard sections for the Cluster and Workloads overview pages,
//! drawn under the health bars.

use super::pg::label_at;
use super::*;

/// Sweep of a ring chart: (fraction, colour) segments around a circle.
pub(super) fn ring(ui: &mut Ui, size: f32, thickness: f32, segments: &[(f32, Color32)], center_text: &str, sub: &str) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), Sense::hover());
    let c = rect.center();
    let r = size / 2.0 - thickness / 2.0 - 1.0;
    let p = ui.painter();
    p.circle_stroke(c, r, Stroke::new(thickness, BG_MUTED()));
    let mut start = -std::f32::consts::FRAC_PI_2;
    for (frac, col) in segments {
        if *frac <= 0.0 {
            continue;
        }
        let sweep = frac.min(1.0) * std::f32::consts::TAU;
        let steps = ((sweep / 0.05).ceil() as usize).max(2);
        let pts: Vec<egui::Pos2> = (0..=steps)
            .map(|i| {
                let a = start + sweep * i as f32 / steps as f32;
                c + egui::vec2(a.cos(), a.sin()) * r
            })
            .collect();
        p.add(egui::Shape::line(pts, Stroke::new(thickness, *col)));
        start += sweep;
    }
    p.text(c - egui::vec2(0.0, 6.0), egui::Align2::CENTER_CENTER, center_text, FontId::proportional(size * 0.2), TEXT_DEFAULT());
    p.text(c + egui::vec2(0.0, size * 0.14), egui::Align2::CENTER_CENTER, sub, FontId::proportional(z(11.0)), TEXT_SUBTLE());
}

/// How many columns of at least `min` fit, for `n` boxes, keeping the rows as even as they get.
fn columns_for(avail: f32, min: f32, gap: f32, n: usize) -> usize {
    let n = n.max(1);
    let fit = (((avail + gap) / (min + gap)).floor() as usize).clamp(1, n);
    n.div_ceil(n.div_ceil(fit))
}

/// Boxes of the same size that fill the width.
pub(super) fn grid(ui: &mut Ui, n: usize, min: f32, h: f32, gap: f32, mut draw: impl FnMut(&mut Ui, usize, egui::Rect)) {
    if n == 0 {
        return;
    }
    let avail = ui.available_width();
    let cols = columns_for(avail, min, gap, n);
    let rows = n.div_ceil(cols);
    let w = (avail - gap * (cols - 1) as f32) / cols as f32;
    let (area, _) = ui.allocate_exact_size(egui::vec2(avail, rows as f32 * (h + gap) - gap), Sense::hover());
    for i in 0..n {
        let at = area.min + egui::vec2((i % cols) as f32 * (w + gap), (i / cols) as f32 * (h + gap));
        draw(ui, i, egui::Rect::from_min_size(at, egui::vec2(w, h)));
    }
}

/// A page to open from a tile, and the column to sort it by (highest first).
pub(super) type Page = (View, Option<&'static str>);

/// A dashboard tile: a label, a big number and a hint line.
pub(super) fn tile(ui: &Ui, r: egui::Rect, label: &str, value: &str, hint: &str, accent: Color32) {
    tile_on(ui, r, label, value, hint, None, accent, BG_CARD());
}

/// A tile that opens the page behind its number: lit under the mouse, true when clicked.
fn tile_link(ui: &Ui, r: egui::Rect, id: egui::Id, label: &str, value: &str, hint: &str, more: Option<(&str, Color32)>, accent: Color32, tip: &str) -> bool {
    let resp = ui.interact(r, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    tile_on(ui, r, label, value, hint, more, accent, if resp.hovered() { BG_HOVER() } else { BG_CARD() });
    resp.on_hover_text(tip).clicked()
}

/// `more` is a second line under the hint, in its own colour.
fn tile_on(ui: &Ui, r: egui::Rect, label: &str, value: &str, hint: &str, more: Option<(&str, Color32)>, accent: Color32, fill: Color32) {
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(8), fill);
    p.rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0, BORDER_SUBTLE()), egui::StrokeKind::Inside);
    p.rect_filled(egui::Rect::from_min_size(r.min, egui::vec2(3.0, r.height())), CornerRadius { nw: 8, sw: 8, ne: 0, se: 0 }, accent);
    let x = r.left() + 15.0;
    let max = r.width() - 24.0;
    label_at(ui, p, egui::pos2(x, r.top() + r.height() * 0.2), label, 12.0, TEXT_SUBTLE(), max);
    label_at(ui, p, egui::pos2(x, r.top() + r.height() * 0.5), value, 26.0, TEXT_DEFAULT(), max);
    label_at(ui, p, egui::pos2(x, r.top() + r.height() * if more.is_some() { 0.74 } else { 0.81 }), hint, 11.5, accent, max);
    if let Some((text, col)) = more {
        label_at(ui, p, egui::pos2(x, r.top() + r.height() * 0.89), text, 11.5, col, max);
    }
}

/// A line of a list: full width, its own height, lit when it can be clicked.
pub(super) fn line(ui: &mut Ui, h: f32, click: bool) -> (egui::Rect, egui::Response) {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), if click { Sense::click() } else { Sense::hover() });
    if click && resp.hovered() {
        ui.painter().rect_filled(r.expand2(egui::vec2(6.0, 0.0)), CornerRadius::same(5), BG_HOVER());
    }
    let resp = if click { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    (r, resp)
}

/// Text from `x` (a share of the line) that's at most `w` wide.
pub(super) fn at(ui: &Ui, r: egui::Rect, x: f32, w: f32, text: &str, size: f32, col: Color32) {
    label_at(ui, ui.painter(), egui::pos2(r.left() + r.width() * x, r.center().y), text, size, col, (r.width() * w - 10.0).max(8.0));
}

/// Text ending at `x` (a share of the line).
pub(super) fn at_end(ui: &Ui, r: egui::Rect, x: f32, text: &str, size: f32, col: Color32) {
    ui.painter().text(egui::pos2(r.left() + r.width() * x, r.center().y), egui::Align2::RIGHT_CENTER, text, FontId::proportional(z(size)), col);
}

/// A bar from `x`, `w` wide (shares of the line).
pub(super) fn bar(ui: &Ui, r: egui::Rect, x: f32, w: f32, frac: f64, col: Color32) {
    let b = egui::Rect::from_min_size(egui::pos2(r.left() + r.width() * x, r.center().y - 3.5), egui::vec2(r.width() * w, 7.0));
    ui.painter().rect_filled(b, CornerRadius::same(3), BG_MUTED());
    ui.painter().rect_filled(egui::Rect::from_min_size(b.min, egui::vec2((b.width() * frac.clamp(0.0, 1.0) as f32).max(2.0), b.height())), CornerRadius::same(3), col);
}

/// Two titled cards side by side with the same height, or under each other when it's narrow.
/// Heights are what each needs; the lists say how high they are.
pub(super) fn pair<T>(ui: &mut Ui, state: &mut T, (ta, ha): (&str, f32), (tb, hb): (&str, f32), a: impl FnOnce(&mut Ui, &mut T), b: impl FnOnce(&mut Ui, &mut T)) {
    let gap = 16.0;
    let avail = ui.available_width();
    let side = avail >= u(820.0);
    let w = if side { (avail - gap) / 2.0 } else { avail };
    let h = if side { ha.max(hb) } else { 0.0 };
    let col = |ui: &mut Ui, title: &str, f: &mut dyn FnMut(&mut Ui)| {
        ui.allocate_ui_with_layout(egui::vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(w);
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 5.0);
            ui.label(RichText::new(title).size(z(17.0)).color(TEXT_DEFAULT()));
            ui.add_space(3.0);
            card(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.set_min_height(h);
                f(ui);
            });
        });
    };
    let (mut a, mut b) = (Some(a), Some(b));
    ui.add_space(26.0);
    if side {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            col(ui, ta, &mut |ui| if let Some(f) = a.take() { f(ui, state) });
            col(ui, tb, &mut |ui| if let Some(f) = b.take() { f(ui, state) });
        });
    } else {
        col(ui, ta, &mut |ui| if let Some(f) = a.take() { f(ui, state) });
        ui.add_space(22.0);
        col(ui, tb, &mut |ui| if let Some(f) = b.take() { f(ui, state) });
    }
}

/// "Nothing to show" in the middle of a card.
pub(super) fn nothing(ui: &mut Ui, h: f32, text: &str, col: Color32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ui.available_height().max(h)), Sense::hover());
    let g = ui.painter().layout(text.to_string(), FontId::proportional(z(14.0)), col, r.width());
    ui.painter().galley(r.center() - g.size() / 2.0, g, col);
}

/// "quay.io/a/b@sha256:0123..." → ("quay.io/a/b", "sha256:0123456789ab").
fn image_parts(img: &str) -> (String, String) {
    if let Some((repo, d)) = img.split_once('@') {
        let repo = repo.rsplit_once(':').filter(|x| !x.1.contains('/')).map(|x| x.0).unwrap_or(repo);
        let (alg, hex) = d.split_once(':').unwrap_or(("", d));
        return (repo.to_string(), format!("{alg}:{}", hex.chars().take(12).collect::<String>()));
    }
    match img.rsplit_once(':').filter(|(_, t)| !t.contains('/')) {
        Some((r, t)) => (r.to_string(), t.to_string()),
        None => (img.to_string(), "latest".to_string()),
    }
}

pub(super) fn load_color(frac: f64) -> Color32 {
    if frac >= 0.9 {
        DANGER()
    } else if frac >= 0.75 {
        WARNING()
    } else {
        SUCCESS()
    }
}

/// A tiny bar chart of counts (oldest left).
pub(super) fn sparkline(ui: &Ui, r: egui::Rect, counts: &[f64], color: Color32) {
    let max = counts.iter().cloned().fold(0.0, f64::max).max(1.0);
    let w = r.width() / counts.len().max(1) as f32;
    for (i, c) in counts.iter().enumerate() {
        let h = (r.height() * (*c / max) as f32).max(if *c > 0.0 { 2.0 } else { 1.0 });
        let bar = egui::Rect::from_min_max(egui::pos2(r.left() + i as f32 * w + 1.0, r.bottom() - h), egui::pos2(r.left() + (i + 1) as f32 * w - 1.0, r.bottom()));
        ui.painter().rect_filled(bar, CornerRadius::same(1), if *c > 0.0 { color } else { BG_MUTED() });
    }
}

pub(super) fn section(ui: &mut Ui, title: &str, hint: &str) {
    ui.add_space(26.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(z(17.0)).color(TEXT_DEFAULT()));
        if !hint.is_empty() {
            ui.label(RichText::new(hint).size(z(12.0)).color(TEXT_PLACEHOLDER()));
        }
    });
    ui.add_space(8.0);
}

impl KubedogApp {
    fn rows_all(&self, k: Kind) -> Option<Vec<(String, Row)>> {
        let mut out = vec![];
        let mut any = false;
        for c in self.active.iter().filter(|c| self.ctx_shown(c)) {
            if let Some(l) = self.lists.get(&Self::list_key(c, k)) {
                if l.fetched.is_some() {
                    any = true;
                    out.extend(
                        l.rows
                            .iter()
                            .filter(|r| !k.namespaced() || self.ns_ok(&r.ns))
                            .cloned()
                            .map(|r| (c.clone(), r)),
                    );
                }
            }
        }
        any.then_some(out)
    }

    fn items_all(&self, k: Kind) -> Vec<(String, Value)> {
        let mut out = vec![];
        for c in self.active.iter().filter(|c| self.ctx_shown(c)) {
            if let Some(l) = self.lists.get(&Self::list_key(c, k)) {
                out.extend(l.items.iter().cloned().map(|o| (c.clone(), o)));
            }
        }
        out
    }

    /// What of the Events shown (the chosen namespaces of the shown clusters) wasn't read, and why; None when all
    /// of it was, so that only then no warnings means quiet.
    fn events_unread(&self) -> Option<String> {
        let shown: Vec<&String> = self.active.iter().filter(|c| self.ctx_shown(c)).collect();
        let many = shown.len() > 1;
        let chosen = self.ns_chosen();
        let place = |c: &str, ns: &str| {
            if many {
                format!("{ns} ({})", ctx_label(c))
            } else {
                ns.to_string()
            }
        };
        // A cluster as a whole; with one shown it needs no name.
        let whole = |c: &str| {
            if many {
                format!("cluster {}", ctx_label(c))
            } else {
                String::new()
            }
        };
        let (mut refused, mut failed, mut unread, mut pending) = (vec![], vec![], vec![], vec![]);
        // Chosen namespaces that no cluster has been found to answer for.
        let mut nowhere = chosen.clone();
        for c in shown {
            let list = self
                .lists
                .get(&Self::list_key(c, Kind::Events))
                .filter(|l| l.fetched.is_some() || l.error.is_some());
            let Some(l) = list else {
                pending.push(whole(c));
                nowhere.clear();
                continue;
            };
            let Some(by_ns) = &l.by_ns else {
                if let Some(e) = &l.error {
                    if is_refusal(e) {
                        &mut refused
                    } else {
                        &mut failed
                    }
                    .push(whole(c));
                }
                nowhere.clear();
                continue;
            };
            for (ns, e) in by_ns.failed.iter().filter(|f| self.ns_ok(&f.0)) {
                if is_refusal(e) {
                    &mut refused
                } else {
                    &mut failed
                }
                .push(place(c, ns));
            }
            // Namespaces it has that this read didn't ask for: chosen since, or too many to read.
            let missed = self
                .namespaces
                .get(c)
                .into_iter()
                .flatten()
                .filter(|n| self.ns_ok(n) && !by_ns.names.contains(n));
            for ns in missed {
                if l.loading { &mut pending } else { &mut unread }.push(place(c, ns));
                nowhere.retain(|n| n != ns);
            }
            nowhere.retain(|n| !by_ns.names.contains(n));
            // The list of Events says the same of such an account (`scope_note`).
            if chosen.is_empty() && by_ns.own_only {
                unread.push(place(c, "other namespaces"));
            }
        }
        unread.append(&mut nowhere);
        let said = |what: &str, places: &[String], end: &str| {
            let named: Vec<&str> = places
                .iter()
                .map(|p| p.as_str())
                .filter(|p| !p.is_empty())
                .collect();
            let more = if named.len() > 3 {
                format!(" and {} more", named.len() - 3)
            } else {
                String::new()
            };
            let at = if named.is_empty() {
                String::new()
            } else {
                format!(" in {}{more}", named[..named.len().min(3)].join(", "))
            };
            (!places.is_empty()).then(|| format!("{what}{at}{end}"))
        };
        let notes: Vec<String> = [
            said("your account can't see Events", &refused, ""),
            said("Events couldn't be read", &failed, ""),
            said("Events weren't read", &unread, ""),
            said("Loading events", &pending, "…"),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!notes.is_empty()).then(|| notes.join(" · "))
    }

    /// Headline tiles, pod health ring, per-node load, failing events and top consumers.
    pub(super) fn cluster_dashboard(&self, ui: &mut Ui, open_node: &mut Option<String>, open_page: &mut Option<Page>) -> Option<Selected> {
        let mut open: Option<Selected> = None;
        let nodes = self.rows_all(Kind::Nodes).unwrap_or_default();
        let pods = self.rows_all(Kind::Pods).unwrap_or_default();
        let events = self.rows_all(Kind::Events).unwrap_or_default();
        let event_note = self.events_unread();
        let deps = self.rows_all(Kind::Deployments).unwrap_or_default();
        let status = |r: &Row| r.cells.get(1).map(|c| c.text.clone()).unwrap_or_default();
        let running = pods.iter().filter(|(_, r)| status(r) == "Running").count();
        let completed = pods.iter().filter(|(_, r)| status(r) == "Completed").count();
        let pending = pods.iter().filter(|(_, r)| matches!(status(r).as_str(), "Pending" | "ContainerCreating" | "PodInitializing") || status(r).starts_with("Init:")).count();
        let failing = pods.len().saturating_sub(running + completed + pending);
        let ready_nodes = nodes.iter().filter(|(_, r)| r.cells.first().map(|c| c.text == "Ready").unwrap_or(false)).count();
        // Scaled to zero (grey) is how it was asked to be, so it counts as healthy.
        let healthy_deps = deps.iter().filter(|(_, r)| r.cells.first().map(|c| c.tone != Tone::Danger).unwrap_or(false)).count();
        let hour = 3600.0;
        let warn_hour: Vec<&(String, Row)> = events
            .iter()
            .filter(|(_, r)| r.cells.get(3).map(|c| c.text == "Warning").unwrap_or(false) && matches!(r.cells.get(5).map(|c| &c.sort), Some(SortKey::Num(x)) if *x < hour))
            .collect();
        // Cluster CPU and memory from node metrics vs allocatable.
        let mut used = (0.0f64, 0.0f64);
        let mut alloc = (0.0f64, 0.0f64);
        let mut have_metrics = false;
        for (c, r) in &nodes {
            alloc.0 += r.req[1];
            alloc.1 += r.req[3];
            if let Some(u) = self.metrics.get(c).and_then(|m| m.nodes.get(&r.name)) {
                used.0 += u.0;
                used.1 += u.1;
                have_metrics = true;
            }
        }

        section(ui, "At a glance", "");
        let cpu_frac = if alloc.0 > 0.0 { used.0 / alloc.0 } else { 0.0 };
        let mem_frac = if alloc.1 > 0.0 { used.1 / alloc.1 } else { 0.0 };
        let share = |f: f64| if have_metrics { format!("{:.0}%", f * 100.0) } else { "–".into() };
        let of = |t: String| if have_metrics { t } else { "no metrics".into() };
        let good = |ok: bool, bad: Color32| if ok { SUCCESS() } else { bad };
        let refused = self.nodes_refused();
        let mut tiles: Vec<(&str, String, String, Color32)> = vec![
            ("Nodes ready", format!("{ready_nodes}/{}", nodes.len()), if ready_nodes == nodes.len() { "all healthy".into() } else { format!("{} not ready", nodes.len() - ready_nodes) }, good(ready_nodes == nodes.len(), DANGER())),
            ("Pods running", running.to_string(), format!("{failing} failing · {pending} pending"), if failing > 0 { DANGER() } else if pending > 0 { WARNING() } else { SUCCESS() }),
            ("Deployments healthy", format!("{healthy_deps}/{}", deps.len()), if healthy_deps == deps.len() { "all available".into() } else { format!("{} degraded", deps.len() - healthy_deps) }, good(healthy_deps == deps.len(), WARNING())),
            ("CPU in use", share(cpu_frac), of(format!("{:.1} of {:.0} cores", used.0 / 1000.0, alloc.0 / 1000.0)), load_color(cpu_frac)),
            ("Memory in use", share(mem_frac), of(format!("{} of {}", gib(used.1), gib(alloc.1))), load_color(mem_frac)),
            ("Warnings, last hour", warn_hour.len().to_string(), if warn_hour.is_empty() { "quiet".into() } else { "see below".into() }, good(warn_hour.is_empty(), WARNING())),
        ];
        // The page behind each tile, sorted so that what the tile counts comes first.
        let mut pages: [Page; 6] = [
            (View::Resource(Kind::Nodes), None),
            (View::Resource(Kind::Pods), None),
            (View::Resource(Kind::Deployments), None),
            (View::Resource(Kind::Nodes), Some("CPU Usage")),
            (View::Resource(Kind::Nodes), Some("Memory Usage")),
            (View::Resource(Kind::Events), Some("Type")),
        ];
        if let Some(note) = &event_note {
            // Warnings that were read still count, as in the list; without any it isn't known whether it's quiet.
            tiles[5].2 = note.clone();
            if warn_hour.is_empty() {
                tiles[5].1 = "–".into();
                tiles[5].3 = TEXT_SUBTLE();
            }
        }
        if refused {
            pages[3].0 = View::Resource(Kind::Pods);
            pages[4].0 = View::Resource(Kind::Pods);
            let (n, cu, mu, ca, ma) = self.pods_summary();
            let of = |a: f64, b: f64| if b > 0.0 { format!("{:.0}% of what they ask for", a / b * 100.0) } else { "from pod usage".into() };
            tiles[0] = ("Nodes under your pods", n.to_string(), "no access to nodes themselves".into(), TEXT_SUBTLE());
            tiles[3] = ("CPU of your pods", format!("{:.1} cores", cu / 1000.0), of(cu, ca), PRIMARY_TEXT());
            tiles[4] = ("Memory of your pods", gib(mu), of(mu, ma), PRIMARY_TEXT());
            let seen: Vec<&grafana::Node> = self.active.iter().filter(|c| self.ctx_shown(c)).flat_map(|c| self.grafana_nodes(c)).collect();
            if !seen.is_empty() {
                let (cores, used) = seen.iter().fold((0.0, 0.0), |a, n| (a.0 + n.cores, a.1 + n.cpu.unwrap_or(0.0) * n.cores));
                let (mt, ma) = seen.iter().fold((0.0, 0.0), |a, n| (a.0 + n.mem_total, a.1 + n.mem_avail));
                let down = seen.iter().filter(|n| n.ready == Some(false)).count();
                tiles[0] = ("Nodes, from Grafana", seen.len().to_string(), if down > 0 { format!("{down} not ready") } else { format!("{n} under your pods") }, if down > 0 { DANGER() } else { SUCCESS() });
                pages[0] = (View::Observatory, None);
                if cores > 0.0 {
                    pages[3] = (View::Observatory, None);
                    tiles[3] = ("CPU in use, whole nodes", format!("{:.0}%", used / cores * 100.0), format!("{used:.1} of {cores:.0} cores"), load_color(used / cores));
                }
                if mt > 0.0 {
                    pages[4] = (View::Observatory, None);
                    tiles[4] = ("Memory in use, whole nodes", format!("{:.0}%", (mt - ma) / mt * 100.0), format!("{} of {}", gib(mt - ma), gib(mt)), load_color((mt - ma) / mt));
                }
            }
        } else if nodes.is_empty() {
            tiles[0] = ("Nodes ready", "–".into(), "reading…".into(), TEXT_SUBTLE());
        }
        // What pods reserve, next to what they use: a cluster can be full for the scheduler and hardly busy.
        let reserved = if refused { None } else { self.reserved_all() };
        let asked = |i: usize| match (i, reserved) {
            (3, Some((c, _))) if alloc.0 > 0.0 => Some((c / alloc.0, format!("{:.1} of {:.0} cores", c / 1000.0, alloc.0 / 1000.0))),
            (4, Some((_, m))) if alloc.1 > 0.0 => Some((m / alloc.1, format!("{} of {}", gib(m), gib(alloc.1)))),
            _ => None,
        };
        grid(ui, tiles.len(), u(170.0), u(112.0), 14.0, |ui, i, r| {
            let t = &tiles[i];
            let asked = asked(i);
            // Amber from what it says, so "90%" always is.
            let more = asked.as_ref().map(|(f, _)| (f * 100.0).round_ties_even()).map(|n| (format!("{n:.0}% reserved"), if n >= 90.0 { WARNING() } else { TEXT_MUTED() }));
            let mut tip = match pages[i].0 {
                // The tile may be too narrow for all of it.
                View::Resource(Kind::Events) if event_note.is_some() => {
                    format!("Open Events\n{}", event_note.as_deref().unwrap_or_default())
                }
                View::Resource(k) => format!("Open {}", k.label()),
                _ => "Open the nodes in Grafana's numbers".to_string(),
            };
            if let Some((_, of)) = &asked {
                tip = format!("Reserved by pods (requests): {of}\nA new pod needs room in what isn't reserved, however little is in use.\n{tip}");
            }
            if tile_link(ui, r, egui::Id::new(("dash-tile", i)), t.0, &t.1, &t.2, more.as_ref().map(|(s, c)| (s.as_str(), *c)), t.3, &tip) {
                *open_page = Some(pages[i]);
            }
        });

        section(ui, "Pods and nodes", "");
        let mut sorted = nodes.clone();
        // With several clusters open, each cluster's nodes together, each card with its cluster's colour.
        let multi = self.active.len() > 1;
        sorted.sort_by(|a, b| if multi { ctx_label(&a.0).cmp(&ctx_label(&b.0)) } else { std::cmp::Ordering::Equal }.then_with(|| a.1.name.cmp(&b.1.name)));
        let (gap, node_h, ring_w) = (12.0, u(96.0), u(330.0));
        let side = ui.available_width() > ring_w + u(380.0);
        let room = ui.available_width() - if side { ring_w + gap } else { 0.0 };
        let gone: Vec<String> = self.active.iter().filter(|c| self.ctx_shown(c) && self.refused(c, Kind::Nodes)).cloned().collect();
        let n_nodes = if refused { self.pod_nodes(&gone).len().min(24) } else { sorted.len() };
        let rows = n_nodes.div_ceil(columns_for(room, u(190.0), gap, n_nodes)).max(1);
        let h = (rows as f32 * (node_h + gap) - gap).max(u(152.0));
        let draw_ring = |ui: &mut Ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(if side { ring_w } else { ui.available_width() }, if side { h } else { u(152.0) }), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(8), BG_CARD());
            ui.painter().rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0, BORDER_SUBTLE()), egui::StrokeKind::Inside);
            let size = u(124.0);
            let total = pods.len().max(1) as f32;
            let spot = egui::Rect::from_min_size(egui::pos2(r.left() + 14.0, r.center().y - size / 2.0), egui::vec2(size, size));
            ring(&mut ui.new_child(egui::UiBuilder::new().max_rect(spot)), size, u(14.0), &[(running as f32 / total, SUCCESS()), (completed as f32 / total, TEXT_PLACEHOLDER()), (pending as f32 / total, WARNING()), (failing as f32 / total, DANGER())], &pods.len().to_string(), "pods");
            for (i, (label, n, col)) in [("Running", running, SUCCESS()), ("Completed", completed, TEXT_SUBTLE()), ("Pending", pending, WARNING()), ("Failing", failing, DANGER())].iter().enumerate() {
                let pos = egui::pos2(spot.right() + u(24.0), r.center().y + u(26.0) * (i as f32 - 1.5));
                ui.painter().circle_filled(pos, u(4.0), *col);
                label_at(ui, ui.painter(), pos + egui::vec2(u(14.0), 0.0), &format!("{n}  {label}"), 14.0, TEXT_MUTED(), u(150.0));
            }
        };
        // Per-node load: a card per node, coloured by the busier of CPU and memory.
        let mut draw_nodes = |ui: &mut Ui| {
            let node_h = if side { (h + gap) / rows as f32 - gap } else { node_h };
            if refused {
                let w = ui.available_width();
                ui.allocate_ui_with_layout(egui::vec2(w, h), Layout::top_down(Align::Min), |ui| {
                    if let Some(n) = self.nodes_from_pods(ui, &gone, node_h) {
                        *open_node = Some(n);
                    }
                });
                return;
            }
            grid(ui, sorted.len(), u(190.0), node_h, gap, |ui, i, r| {
                let (c, n) = &sorted[i];
                let use_ = self.metrics.get(c).and_then(|m| m.nodes.get(&n.name)).copied();
                let cf = use_.map(|x| x.0 / n.req[1].max(1.0)).unwrap_or(0.0);
                let mf = use_.map(|x| x.1 / n.req[3].max(1.0)).unwrap_or(0.0);
                let hot = load_color(cf.max(mf));
                let resp = ui.interact(r, egui::Id::new(("dash-node", i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                ui.painter().rect_filled(r, CornerRadius::same(8), if resp.hovered() { BG_HOVER() } else { BG_CARD() });
                ui.painter().rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0, if use_.is_some() { hot.gamma_multiply(0.6) } else { BORDER_SUBTLE() }), egui::StrokeKind::Inside);
                if multi {
                    ui.painter().rect_filled(egui::Rect::from_min_size(egui::pos2(r.left() + 4.0, r.top() + 8.0), egui::vec2(u(4.0), r.height() - 16.0)), CornerRadius::same(2), context_color(c));
                }
                let inner = r.shrink2(egui::vec2(if multi { 16.0 } else { 12.0 }, 0.0)).translate(egui::vec2(if multi { 4.0 } else { 0.0 }, 0.0));
                let part = |f: f32| egui::Rect::from_center_size(egui::pos2(inner.center().x, r.top() + r.height() * f), egui::vec2(inner.width(), u(18.0)));
                let ready = n.cells.first().map(|x| x.text == "Ready").unwrap_or(false);
                let top = part(0.22);
                ui.painter().circle_filled(egui::pos2(top.left() + u(4.0), top.center().y), u(4.0), if ready { SUCCESS() } else { DANGER() });
                label_at(ui, ui.painter(), egui::pos2(top.left() + u(15.0), top.center().y), &n.name, 12.5, TEXT_DEFAULT(), top.width() - u(16.0));
                for (f, label, x, col) in [(0.52, "CPU", cf, CPU_BAR()), (0.8, "Mem", mf, MEM_BAR())] {
                    let l = part(f);
                    at(ui, l, 0.0, 0.24, label, 11.0, TEXT_SUBTLE());
                    bar(ui, l, 0.22, 0.52, x, col);
                    at_end(ui, l, 1.0, &if use_.is_some() { format!("{:.0}%", x * 100.0) } else { "–".into() }, 11.0, TEXT_MUTED());
                }
                if resp.on_hover_text(if multi { format!("Open {} ({})", n.name, ctx_label(c)) } else { format!("Open {}", n.name) }).clicked() {
                    open = Some(Selected { ctx: c.clone(), kind: Kind::Nodes, ns: String::new(), name: n.name.clone() });
                }
            });
        };
        if side {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                draw_ring(ui);
                draw_nodes(ui);
            });
        } else {
            draw_ring(ui);
            ui.add_space(gap);
            draw_nodes(ui);
        }

        // Failing events grouped by reason, with a one-hour timeline.
        section(ui, "Failing events", "warnings grouped by reason · bars show the last hour in 5-minute steps");
        let mut groups: Vec<(String, f64, Vec<f64>, HashSet<String>, String, f64)> = vec![];
        for (_, r) in events.iter().filter(|(_, r)| r.cells.get(3).map(|c| c.text == "Warning").unwrap_or(false)) {
            let reason = r.cells.get(1).map(|c| c.text.clone()).unwrap_or_default();
            let count = match r.cells.get(4).map(|c| &c.sort) {
                Some(SortKey::Num(n)) => *n,
                _ => 1.0,
            };
            let age = match r.cells.get(5).map(|c| &c.sort) {
                Some(SortKey::Num(n)) => *n,
                _ => f64::MAX,
            };
            let g = match groups.iter_mut().position(|g| g.0 == reason) {
                Some(i) => &mut groups[i],
                None => {
                    groups.push((reason.clone(), 0.0, vec![0.0; 12], HashSet::new(), String::new(), f64::MAX));
                    groups.last_mut().unwrap()
                }
            };
            g.1 += count;
            if age < hour {
                let bucket = 11 - ((age / 300.0).floor() as usize).min(11);
                g.2[bucket] += 1.0;
            }
            g.3.insert(r.cells.first().map(|c| c.text.clone()).unwrap_or_default());
            if age < g.5 {
                g.5 = age;
                g.4 = r.cells.get(2).map(|c| c.text.clone()).unwrap_or_default();
            }
        }
        groups.sort_by(|a, b| a.5.partial_cmp(&b.5).unwrap_or(std::cmp::Ordering::Equal));
        if groups.is_empty() {
            empty_box(ui, 90.0, |ui| {
                let note = event_note.as_deref().unwrap_or("No warning events. All quiet.");
                ui.label(RichText::new(note).size(z(14.5)).color(TEXT_SUBTLE()));
            });
        } else {
            if let Some(note) = &event_note {
                ui.label(RichText::new(note).size(z(12.5)).color(TEXT_SUBTLE()));
                ui.add_space(4.0);
            }
            card(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let wide = ui.available_width() >= u(760.0);
                let (x1, x2, x3, x4) = if wide { (0.19, 0.25, 0.31, 0.42) } else { (0.34, 0.46, 0.58, 0.78) };
                let (r, _) = line(ui, u(24.0), false);
                for (x, h) in [(0.0, "Reason"), (x1, "Times"), (x2, "Objects"), (x3, "Last hour"), (x4, "Latest message")] {
                    at(ui, r, x, 0.2, h, 12.0, TEXT_SUBTLE());
                }
                for (reason, count, timeline, objs, msg, age) in groups.iter().take(12) {
                    let (r, resp) = line(ui, u(28.0), false);
                    at(ui, r, 0.0, x1, reason, 13.5, WARNING());
                    at(ui, r, x1, x2 - x1, &format!("{count:.0}"), 13.5, TEXT_DEFAULT());
                    at(ui, r, x2, x3 - x2, &objs.len().to_string(), 13.5, TEXT_MUTED());
                    let w = (r.width() * (x4 - x3) - 16.0).min(u(110.0));
                    let spot = egui::Rect::from_center_size(egui::pos2(r.left() + r.width() * x3 + w / 2.0, r.center().y), egui::vec2(w, u(18.0)));
                    sparkline(ui, spot, timeline, WARNING());
                    at(ui, r, x4, 1.0 - x4, &format!("{} ago  ·  {msg}", kube::human_duration(*age as i64)), 12.5, TEXT_MUTED());
                    let mut names: Vec<&String> = objs.iter().collect();
                    names.sort();
                    let some = names.iter().take(12).map(|x| x.as_str()).collect::<Vec<_>>().join("\n");
                    resp.on_hover_text(format!("{msg}\n\n{some}"));
                }
            });
        }

        // Top consumers.
        section(ui, "Top consumers", "pods using the most CPU and memory right now");
        let usage: Vec<(String, Row, (f64, f64))> = pods
            .iter()
            .filter_map(|(c, r)| self.metrics.get(c).and_then(|m| m.pods.get(&(r.ns.clone(), r.name.clone()))).map(|u| (c.clone(), r.clone(), *u)))
            .collect();
        if usage.is_empty() {
            empty_box(ui, 70.0, |ui| {
                ui.label(RichText::new("No pod metrics yet (the cluster needs the metrics API).").size(z(14.0)).color(TEXT_SUBTLE()));
            });
        } else {
            let top = |cpu: bool| {
                let v = |x: &(f64, f64)| if cpu { x.0 } else { x.1 };
                let mut l: Vec<&(String, Row, (f64, f64))> = usage.iter().collect();
                l.sort_by(|a, b| v(&b.2).partial_cmp(&v(&a.2)).unwrap_or(std::cmp::Ordering::Equal));
                l.truncate(8);
                l
            };
            let show = |ui: &mut Ui, cpu: bool, open: &mut Option<Selected>| {
                let list = top(cpu);
                let v = |x: &(f64, f64)| if cpu { x.0 } else { x.1 };
                let max = list.first().map(|x| v(&x.2)).unwrap_or(1.0).max(1.0);
                for (c, row, x) in list {
                    let (r, resp) = line(ui, u(27.0), true);
                    at(ui, r, 0.0, 0.56, &format!("{}/{}", row.ns, row.name), 12.5, PRIMARY_TEXT());
                    bar(ui, r, 0.57, 0.29, v(x) / max, if cpu { CPU_BAR() } else { MEM_BAR() });
                    let (n, unit) = if cpu { resources::fmt_cpu(x.0) } else { resources::fmt_mem(x.1) };
                    at_end(ui, r, 1.0, &format!("{n}{unit}"), 12.0, TEXT_MUTED());
                    if resp.on_hover_text(format!("{}/{}", row.ns, row.name)).clicked() {
                        *open = Some(Selected { ctx: c.clone(), kind: Kind::Pods, ns: row.ns.clone(), name: row.name.clone() });
                    }
                }
            };
            let h = u(27.0) * usage.len().min(8) as f32;
            ui.add_space(-26.0);
            pair(ui, &mut open, ("CPU", h), ("Memory", h), |ui, o| show(ui, true, o), |ui, o| show(ui, false, o));
        }
        open
    }

    /// Rollouts in progress, restart leaderboard, images in use, usage by namespace.
    pub(super) fn workloads_dashboard(&self, ui: &mut Ui, ns: &Option<String>) -> Option<Selected> {
        let mut open: Option<Selected> = None;
        let _ = ns;
        let pods = self.rows_all(Kind::Pods).unwrap_or_default();

        // Deployments and StatefulSets not yet at their desired state, if any.
        let mut rolling: Vec<(String, Kind, Value)> = vec![];
        for kind in [Kind::Deployments, Kind::StatefulSets] {
            for (c, o) in self.items_all(kind) {
                if self.ns_ok(o["metadata"]["namespace"].as_str().unwrap_or("")) {
                    let want = o["spec"]["replicas"].as_i64().unwrap_or(1);
                    let st = &o["status"];
                    let ready = st["readyReplicas"].as_i64().unwrap_or(0);
                    let updated = st["updatedReplicas"].as_i64().unwrap_or(0);
                    if want > 0 && (ready < want || updated < want) {
                        rolling.push((c, kind, o));
                    }
                }
            }
        }
        if !rolling.is_empty() {
            section(ui, "Rollouts in progress", "workloads whose pods are still being replaced or aren't all ready");
            card(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (c, kind, o) in rolling.iter().take(15) {
                    let want = o["spec"]["replicas"].as_i64().unwrap_or(1).max(1);
                    let ready = o["status"]["readyReplicas"].as_i64().unwrap_or(0);
                    let updated = o["status"]["updatedReplicas"].as_i64().unwrap_or(0);
                    let name = o["metadata"]["name"].as_str().unwrap_or("").to_string();
                    let nsn = o["metadata"]["namespace"].as_str().unwrap_or("").to_string();
                    let (r, resp) = line(ui, u(28.0), true);
                    at(ui, r, 0.0, 0.34, &format!("{nsn}/{name}"), 13.0, PRIMARY_TEXT());
                    at(ui, r, 0.35, 0.12, kind.label(), 11.5, TEXT_PLACEHOLDER());
                    at(ui, r, 0.47, 0.08, "updated", 11.5, TEXT_SUBTLE());
                    bar(ui, r, 0.55, 0.14, updated as f64 / want as f64, INFO());
                    at(ui, r, 0.72, 0.07, "ready", 11.5, TEXT_SUBTLE());
                    bar(ui, r, 0.79, 0.14, ready as f64 / want as f64, if ready >= want { SUCCESS() } else { WARNING() });
                    at_end(ui, r, 1.0, &format!("{ready}/{want}"), 13.0, TEXT_MUTED());
                    if resp.on_hover_text(format!("{nsn}/{name}")).clicked() {
                        open = Some(Selected { ctx: c.clone(), kind: *kind, ns: nsn, name });
                    }
                }
                if rolling.len() > 15 {
                    let (r, _) = line(ui, u(24.0), false);
                    at(ui, r, 0.0, 1.0, &format!("and {} more", rolling.len() - 15), 12.0, TEXT_SUBTLE());
                }
            });
        }

        let mut restarts: Vec<&(String, Row)> = pods.iter().filter(|(_, r)| matches!(r.cells.get(4).map(|c| &c.sort), Some(SortKey::Num(n)) if *n > 0.0)).collect();
        restarts.sort_by(|a, b| b.1.cells[4].sort.partial_cmp(&a.1.cells[4].sort).unwrap_or(std::cmp::Ordering::Equal));
        let mut images: HashMap<String, usize> = HashMap::new();
        for (_, o) in self.items_all(Kind::Pods) {
            if self.ns_ok(o["metadata"]["namespace"].as_str().unwrap_or("")) {
                for c in o["spec"]["containers"].as_array().into_iter().flatten() {
                    if let Some(i) = c["image"].as_str() {
                        *images.entry(i.to_string()).or_default() += 1;
                    }
                }
            }
        }
        let mut images: Vec<(String, usize)> = images.into_iter().collect();
        images.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let lh = u(27.0);
        let title = format!("Images in use ({})", images.len());
        pair(
            ui,
            &mut open,
            ("Most restarts", lh * restarts.len().clamp(1, 10) as f32),
            (&title, lh * images.len().min(10) as f32),
            |ui, open| {
                if restarts.is_empty() {
                    nothing(ui, lh, "No restarts.", SUCCESS());
                }
                for (c, row) in restarts.iter().take(10) {
                    let (r, resp) = line(ui, lh, true);
                    let num = egui::Rect::from_min_size(r.min, egui::vec2(u(40.0), r.height()));
                    at_end(ui, num, 1.0, &row.cells[4].text, 13.5, tone_color(row.cells[4].tone));
                    let rest = egui::Rect::from_min_max(egui::pos2(num.right() + 14.0, r.top()), r.max);
                    let why = if row.cells[6].text == "-" { "" } else { &row.cells[6].text };
                    at(ui, rest, 0.0, if why.is_empty() { 1.0 } else { 0.68 }, &format!("{}/{}", row.ns, row.name), 12.5, PRIMARY_TEXT());
                    at_end(ui, rest, 1.0, &fit(ui, why, rest.width() * 0.31, z(11.5)), 11.5, WARNING());
                    if resp.on_hover_text(format!("{}/{}\n{why}", row.ns, row.name)).clicked() {
                        *open = Some(Selected { ctx: c.clone(), kind: Kind::Pods, ns: row.ns.clone(), name: row.name.clone() });
                    }
                }
            },
            |ui, _| {
                if images.is_empty() {
                    nothing(ui, lh, "No images yet.", TEXT_SUBTLE());
                }
                for (img, n) in images.iter().take(10) {
                    let (r, resp) = line(ui, lh, false);
                    let num = egui::Rect::from_min_size(r.min, egui::vec2(u(40.0), r.height()));
                    at_end(ui, num, 1.0, &format!("×{n}"), 13.5, TEXT_MUTED());
                    let rest = egui::Rect::from_min_max(egui::pos2(num.right() + 14.0, r.top()), r.max);
                    let (repo, tag) = image_parts(img);
                    let latest = tag == "latest";
                    at(ui, rest, 0.0, 0.6, &repo, 12.5, TEXT_DEFAULT());
                    at_end(ui, rest, 1.0, &fit(ui, &tag, rest.width() * 0.38, z(11.5)), 11.5, if latest { WARNING() } else { TEXT_SUBTLE() });
                    resp.on_hover_text(if latest { format!("{img}\nThe “latest” tag can change under you; pin a version.") } else { img.clone() });
                }
            },
        );

        // Usage by namespace.
        section(ui, "Usage by namespace", "from live pod metrics");
        let mut by_ns: HashMap<String, (f64, f64, usize)> = HashMap::new();
        for (c, r) in &pods {
            if let Some(u) = self.metrics.get(c).and_then(|m| m.pods.get(&(r.ns.clone(), r.name.clone()))) {
                let e = by_ns.entry(r.ns.clone()).or_default();
                e.0 += u.0;
                e.1 += u.1;
                e.2 += 1;
            }
        }
        let mut by_ns: Vec<(String, (f64, f64, usize))> = by_ns.into_iter().collect();
        by_ns.sort_by(|a, b| b.1 .1.partial_cmp(&a.1 .1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.0.cmp(&b.0)));
        if by_ns.is_empty() {
            empty_box(ui, 70.0, |ui| {
                ui.label(RichText::new("No pod metrics yet.").size(z(14.0)).color(TEXT_SUBTLE()));
            });
        } else {
            let top_cpu = by_ns.iter().map(|x| x.1 .0).fold(1.0, f64::max);
            let top_mem = by_ns.iter().map(|x| x.1 .1).fold(1.0, f64::max);
            card(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let (r, _) = line(ui, u(24.0), false);
                for (x, h) in [(0.0, "Namespace"), (0.28, "Pods"), (0.36, "CPU"), (0.69, "Memory")] {
                    at(ui, r, x, 0.2, h, 12.0, TEXT_SUBTLE());
                }
                for (n, (cpu, mem, count)) in by_ns.iter().take(12) {
                    let (r, resp) = line(ui, u(27.0), false);
                    let name = if self.is_starred(n) { format!("★ {n}") } else { n.clone() };
                    at(ui, r, 0.0, 0.27, &name, 13.5, TEXT_DEFAULT());
                    at(ui, r, 0.28, 0.08, &count.to_string(), 13.5, TEXT_MUTED());
                    let (v, unit) = resources::fmt_cpu(*cpu);
                    bar(ui, r, 0.36, 0.21, cpu / top_cpu, CPU_BAR());
                    at_end(ui, r, 0.655, &format!("{v}{unit}"), 12.0, TEXT_MUTED());
                    bar(ui, r, 0.69, 0.21, mem / top_mem, MEM_BAR());
                    at_end(ui, r, 1.0, &gib(*mem), 12.0, TEXT_MUTED());
                    resp.on_hover_text(n);
                }
                if by_ns.len() > 12 {
                    let (r, _) = line(ui, u(24.0), false);
                    at(ui, r, 0.0, 1.0, &format!("and {} more namespaces", by_ns.len() - 12), 12.0, TEXT_SUBTLE());
                }
            });
        }
        open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overview_tiles_follow_the_list_namespace() {
        let mut app = KubedogApp::new(egui::Context::default(), Some("none".into()));
        app.load_demo();
        app.ns_filter = Some("default".into());
        for kind in [Kind::Events, Kind::Pods, Kind::Deployments, Kind::Nodes] {
            let rows = app.rows_all(kind).unwrap();
            let list = app.build_list_cache(kind, String::new(), "Name", true);
            assert_eq!(rows.len(), list.rows.len(), "{kind:?}");
        }
        app.ns_toggle("shop");
        assert_eq!(app.rows_all(Kind::Events).unwrap().len(), 2);
    }

    #[test]
    fn overview_tiles_sort_by_hidden_columns() {
        let ctx = egui::Context::default();
        let mut app = KubedogApp::new(ctx.clone(), Some("none".into()));
        app.load_demo();
        let nodes = &mut app.metrics.entry("demo-cluster".into()).or_default().nodes;
        nodes.insert("control-plane".into(), (200.0, 300.0));
        nodes.insert("worker-1".into(), (100.0, 100.0));
        // Make the normal event older so Last Seen descending would put it first.
        let key = KubedogApp::list_key("demo-cluster", Kind::Events);
        app.lists.get_mut(&key).unwrap().rows[1].cells[5].sort = SortKey::Num(120.0);
        for (kind, column, first) in [
            (Kind::Nodes, "CPU Usage", "control-plane"),
            (Kind::Nodes, "Memory Usage", "control-plane"),
            (Kind::Events, "Type", "e1"),
        ] {
            app.prefs
                .columns
                .insert(format!("{kind:?}"), vec![kind.columns()[0].into()]);
            assert!(!app.column_on(kind, column));
            app.open_page((View::Resource(kind), Some(column)));
            let mut out = ctx.run_ui(Default::default(), |ui| app.resource_view(ui, kind));
            out.textures_delta.clear();
            assert_eq!(
                app.list_cache.as_ref().unwrap().rows[0].1.name,
                first,
                "{column}"
            );
        }
    }

    #[test]
    fn overview_grafana_tile_opens_all_nodes() {
        let mut app = KubedogApp::new(egui::Context::default(), Some("none".into()));
        app.view = View::Observatory;
        app.grafana.sel = Some(("demo-cluster".into(), "worker-1".into()));
        app.set_view(View::ClusterOverview);
        app.open_page((View::Observatory, None));
        assert_eq!(app.view, View::Observatory);
        assert!(app.grafana.sel.is_none());
    }

    #[test]
    fn overview_sort_survives_back_and_forward() {
        let mut app = KubedogApp::new(egui::Context::default(), Some("none".into()));
        app.view = View::ClusterOverview;
        app.open_page((View::Resource(Kind::Events), Some("Type")));
        app.go_back();
        assert_eq!(app.view, View::ClusterOverview);
        app.go_forward();
        assert_eq!(app.view, View::Resource(Kind::Events));
        assert_eq!(app.sort, (Some("Type".into()), false));
    }

    #[test]
    fn overview_empty_events_follow_the_read_state() {
        let ctx = egui::Context::default();
        let mut app = KubedogApp::new(ctx.clone(), Some("none".into()));
        app.load_demo();
        app.ns_filter = Some("kube-system".into());
        let key = KubedogApp::list_key("demo-cluster", Kind::Events);
        for (fetched, error, expected) in [
            (true, None, "No warning events. All quiet."),
            (false, None, "Loading events…"),
            (true, Some("Forbidden"), "your account can't see Events"),
            (true, Some("timeout"), "Events couldn't be read"),
        ] {
            let list = app.lists.get_mut(&key).unwrap();
            list.fetched = fetched.then(Instant::now);
            list.error = error.map(String::from);
            let mut out = ctx.run_ui(Default::default(), |ui| {
                app.cluster_dashboard(ui, &mut None, &mut None);
            });
            out.textures_delta.clear();
            let shown = out
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == expected));
            assert!(shown, "{expected}");
        }
    }

    /// An app that reads Events with a stand-in kubectl: namespace "denied" is refused, "slow" times out, "warned"
    /// has a warning, any other has no events. Cluster "wide" refuses Events for the whole cluster only, "closed"
    /// everywhere, "down" gives no answer, and in "own" and "alone" the account may only read its context's
    /// namespace: "own" says so when asked, "alone" only when Events are read.
    #[cfg(unix)]
    fn events_app(name: &str, clusters: &[(&str, &[&str])]) -> KubedogApp {
        use std::os::unix::fs::PermissionsExt;
        let mut app = KubedogApp::new(egui::Context::default(), Some("none".into()));
        let path =
            std::env::temp_dir().join(format!("kubedog-events-{name}-{}", std::process::id()));
        let script = r#"#!/bin/sh
case "$* " in
  *"--context own auth can-i"*) echo no;;
  *"auth can-i"*) echo yes;;
  *"--context alone get namespaces "*|*"--context alone get projects"*|*"--context alone "*"--all-namespaces"*) echo 'Error from server (Forbidden)' >&2; exit 1;;
  *"get namespaces "*) echo '{"items":[{"metadata":{"name":"default"}},{"metadata":{"name":"denied"}}]}';;
  *"--context down "*) echo 'Unable to connect to the server: i/o timeout' >&2; exit 1;;
  *"--context closed "*|*"--context wide "*"--all-namespaces"*|*"-n denied "*) echo 'Error from server (Forbidden): events is forbidden' >&2; exit 1;;
  *"-n slow "*) echo 'Unable to connect to the server: i/o timeout' >&2; exit 1;;
  *"-n warned "*) echo '{"items":[{"metadata":{"name":"e","namespace":"warned"},"type":"Warning","reason":"BackOff","count":1,"involvedObject":{"kind":"Pod","name":"p"},"lastTimestamp":"'$(date -u +%Y-%m-%dT%H:%M:%SZ)'"}]}';;
  *) echo '{"items":[]}';;
esac
"#;
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        app.kubectl.bin = Some(path);
        for (c, names) in clusters {
            app.active.push(c.to_string());
            events_in(&mut app, c, names);
        }
        app
    }

    /// Lists these namespaces for a cluster, as its settings do; none is the whole cluster.
    #[cfg(unix)]
    fn events_in(app: &mut KubedogApp, c: &str, names: &[&str]) {
        let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        if !names.is_empty() {
            app.namespaces.insert(c.into(), names.clone());
            app.prefs.ctx_namespaces.insert(c.into(), names);
        }
    }

    #[cfg(unix)]
    fn read_events(app: &mut KubedogApp, c: &str) {
        app.fetch_list(c, Kind::Events);
        let start = Instant::now();
        while app.lists[&KubedogApp::list_key(c, Kind::Events)].loading {
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
            app.handle_messages();
        }
    }

    /// The warnings tile and Failing events with these namespaces chosen: the number, and what's said in both
    /// places. The number is the list's, or a dash.
    #[cfg(unix)]
    fn events_said(app: &mut KubedogApp, chosen: &[&str]) -> String {
        app.set_ns_choice(chosen.iter().map(|n| n.to_string()).collect());
        let ctx = app.egui_ctx.clone();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            app.cluster_dashboard(ui, &mut None, &mut None);
        });
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|s| {
                if let egui::Shape::Text(t) = &s.shape {
                    Some(t.galley.text().to_string())
                } else {
                    None
                }
            })
            .collect();
        let at = texts
            .iter()
            .position(|t| t == "Warnings, last hour")
            .unwrap();
        let (number, hint) = (&texts[at + 1], &texts[at + 2]);
        let listed = app
            .build_list_cache(Kind::Events, String::new(), "Name", true)
            .rows
            .len();
        assert!(
            number == "–" || *number == listed.to_string(),
            "{number} on the tile, {listed} in the list"
        );
        let quiet = texts.iter().any(|t| t == "No warning events. All quiet.");
        assert_eq!(quiet, hint == "quiet", "{hint}");
        if hint != "quiet" && hint != "see below" {
            assert_eq!(
                texts.iter().filter(|t| *t == hint).count(),
                2,
                "{hint}: on the tile and under Failing events"
            );
        }
        format!("{number} {hint}")
    }

    /// Says all that differs at once, so one wrong mix doesn't hide the next.
    #[cfg(unix)]
    fn events_check(app: &mut KubedogApp, mixes: &[(&[&str], &str)]) {
        let wrong: Vec<String> = mixes
            .iter()
            .filter_map(|(chosen, want)| {
                let got = events_said(app, chosen);
                (got != *want).then(|| format!("{chosen:?}: \"{got}\" instead of \"{want}\""))
            })
            .collect();
        if let Some(p) = &app.kubectl.bin {
            let _ = std::fs::remove_file(p);
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[cfg(unix)]
    #[test]
    fn overview_events_say_which_namespaces_were_refused() {
        let mut app = events_app("refused", &[("east", &["default", "denied"])]);
        read_events(&mut app, "east");
        events_check(
            &mut app,
            &[
                (&["denied"], "– your account can't see Events in denied"),
                (&["default"], "0 quiet"),
                (&[], "– your account can't see Events in denied"),
                (
                    &["default", "denied"],
                    "– your account can't see Events in denied",
                ),
            ],
        );
    }

    #[cfg(unix)]
    #[test]
    fn overview_events_count_warnings_next_to_a_failure() {
        let mut app = events_app(
            "mixed",
            &[("east", &["default", "denied", "slow", "warned"])],
        );
        read_events(&mut app, "east");
        events_check(
            &mut app,
            &[
                (&["slow"], "– Events couldn't be read in slow"),
                (&["default", "slow"], "– Events couldn't be read in slow"),
                (&["warned"], "1 see below"),
                (&["slow", "warned"], "1 Events couldn't be read in slow"),
                (
                    &[],
                    "1 your account can't see Events in denied · Events couldn't be read in slow",
                ),
            ],
        );
    }

    #[cfg(unix)]
    #[test]
    fn overview_events_when_no_namespace_could_be_read() {
        let mut app = events_app("none", &[("east", &["denied", "slow"])]);
        read_events(&mut app, "east");
        events_check(
            &mut app,
            &[
                (&["slow"], "– Events couldn't be read in slow"),
                (&["denied"], "– your account can't see Events in denied"),
                (
                    &[],
                    "– your account can't see Events in denied · Events couldn't be read in slow",
                ),
            ],
        );
    }

    #[cfg(unix)]
    #[test]
    fn overview_events_of_a_namespace_not_read_yet() {
        let mut app = events_app("pending", &[("east", &["default"])]);
        read_events(&mut app, "east");
        events_in(&mut app, "east", &["default", "denied", "shop"]);
        let asked = [
            (&["shop"][..], "– Events weren't read in shop"),
            (&["default"], "0 quiet"),
            (&["elsewhere"], "– Events weren't read in elsewhere"),
        ];
        let first: Vec<String> = asked.iter().map(|a| events_said(&mut app, a.0)).collect();
        // Being read now: no answer is taken before the check.
        app.fetch_list("east", Kind::Events);
        let reading: Vec<String> = [&["shop"][..], &["default"], &[]]
            .iter()
            .map(|c| events_said(&mut app, c))
            .collect();
        while app.lists[&KubedogApp::list_key("east", Kind::Events)].loading {
            std::thread::sleep(Duration::from_millis(5));
            app.handle_messages();
        }
        events_check(
            &mut app,
            &[
                (&["shop"], "0 quiet"),
                (&[], "– your account can't see Events in denied"),
            ],
        );
        assert_eq!(first, asked.map(|a| a.1));
        assert_eq!(
            reading,
            [
                "– Loading events in shop…",
                "0 quiet",
                "– Loading events in denied, shop…"
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn overview_events_of_several_clusters() {
        let mut app = events_app(
            "clusters",
            &[
                ("east", &["default", "denied"]),
                ("west", &["default", "warned"]),
                ("closed", &[]),
            ],
        );
        read_events(&mut app, "east");
        let mut got = vec![events_said(&mut app, &["default"])];
        read_events(&mut app, "west");
        app.active.pop();
        got.push(events_said(&mut app, &["default"]));
        got.push(events_said(&mut app, &["denied"]));
        got.push(events_said(&mut app, &["warned"]));
        got.push(events_said(&mut app, &[]));
        app.active.push("closed".into());
        read_events(&mut app, "closed");
        got.push(events_said(&mut app, &["default"]));
        got.push(events_said(&mut app, &[]));
        app.active[2] = "down".into();
        read_events(&mut app, "down");
        got.push(events_said(&mut app, &["denied"]));
        app.ns_ctx = Some("west".into());
        got.push(events_said(&mut app, &["default"]));
        app.ns_ctx = Some("east".into());
        got.push(events_said(&mut app, &[]));
        events_check(&mut app, &[]);
        assert_eq!(got, [
            "– Loading events in cluster west, cluster closed…",
            "0 quiet",
            "– your account can't see Events in denied (east)",
            "1 see below",
            "1 your account can't see Events in denied (east)",
            "– your account can't see Events in default (closed)",
            "1 your account can't see Events in denied (east), denied (closed), default (closed)",
            "– your account can't see Events in denied (east) · Events couldn't be read in cluster down",
            "0 quiet",
            "– your account can't see Events in denied",
        ]);
    }

    #[cfg(unix)]
    #[test]
    fn overview_events_where_only_the_whole_cluster_is_refused() {
        let mut app = events_app("wide", &[("wide", &[])]);
        app.namespaces.insert(
            "wide".into(),
            vec!["default".into(), "denied".into(), "later".into()],
        );
        read_events(&mut app, "wide");
        events_check(
            &mut app,
            &[
                (&["default"], "0 quiet"),
                (&["denied"], "– your account can't see Events in denied"),
                (&["later"], "– Events weren't read in later"),
            ],
        );
    }

    #[cfg(unix)]
    #[test]
    fn overview_events_of_an_account_with_one_namespace() {
        for c in ["own", "alone"] {
            let mut app = events_app(c, &[(c, &[])]);
            app.namespaces.insert(c.into(), vec!["default".into()]);
            read_events(&mut app, c);
            events_check(
                &mut app,
                &[
                    (&["default"], "0 quiet"),
                    (&[], "– Events weren't read in other namespaces"),
                ],
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn overview_events_forget_a_failure_that_is_over() {
        let mut app = events_app("again", &[("east", &["default", "denied"])]);
        read_events(&mut app, "east");
        let before = events_said(&mut app, &[]);
        // The right was given.
        let bin = app.kubectl.bin.clone().unwrap();
        let text = std::fs::read_to_string(&bin)
            .unwrap()
            .replace("-n denied", "-n other");
        std::fs::write(&bin, text).unwrap();
        read_events(&mut app, "east");
        let given = events_said(&mut app, &[]);
        // Then the cluster refuses it all.
        std::fs::write(&bin, "#!/bin/sh\necho Forbidden >&2; exit 1\n").unwrap();
        read_events(&mut app, "east");
        events_check(
            &mut app,
            &[
                (&["default"], "– your account can't see Events in default"),
                (&[], "– your account can't see Events in default, denied"),
            ],
        );
        assert_eq!(
            [before.as_str(), given.as_str()],
            ["– your account can't see Events in denied", "0 quiet"]
        );
    }

    #[test]
    fn layout_helpers() {
        assert_eq!(columns_for(1500.0, 170.0, 14.0, 6), 6);
        assert_eq!(columns_for(1300.0, 150.0, 12.0, 9), 5);
        assert_eq!(columns_for(100.0, 170.0, 14.0, 6), 1);
        assert_eq!(columns_for(1000.0, 170.0, 14.0, 0), 1);
        assert_eq!(image_parts("q.io/a/b@sha256:0123456789abcdef"), ("q.io/a/b".into(), "sha256:0123456789ab".into()));
        assert_eq!(image_parts("r:5000/a:v1"), ("r:5000/a".into(), "v1".into()));
        assert_eq!(image_parts("r:5000/a"), ("r:5000/a".into(), "latest".into()));
    }
}
