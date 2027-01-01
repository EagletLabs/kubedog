//! Readiness > Efficiency: CPU and memory split into in use, reserved but idle, and never reserved; namespaces
//! ranked by what they reserve and don't use; and a request suggested only from a day of history in Prometheus
//! (through the cluster's Grafana, when the person set one up and logged in), for workloads that ask for too much
//! and for those that ask for too little or nothing.

use super::dash::{at, line};
use super::face::many;
use super::grafana::{DayRow, DayState};
use super::ops::{obj, table, Item};
use super::pg::panel;
use super::podxray::Go;
use super::work::{name_of, said};
use super::*;

/// One resource of a cluster, split three ways (CPU in millicores, memory in bytes).
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Split {
    /// What the nodes can give; None when they can't be read.
    pub alloc: Option<f64>,
    pub reserved: f64,
    /// Used by the pods with a reading; None without any reading.
    pub used: Option<f64>,
    /// Reserved but not used, by the pods with a reading.
    pub idle: Option<f64>,
    /// What no pod reserved; None when it isn't known (nodes not read, or only some namespaces seen).
    pub never: Option<f64>,
    /// Pods that reserve some and have no reading.
    pub unread: usize,
}

/// From (reserved, used when read) per pod.
pub(super) fn split(alloc: Option<f64>, pods: &[(f64, Option<f64>)], partial: bool) -> Split {
    let reserved: f64 = pods.iter().map(|p| p.0).sum();
    let read: Vec<(f64, f64)> = pods.iter().filter_map(|p| p.1.map(|u| (p.0, u))).collect();
    let used = (!read.is_empty()).then(|| read.iter().map(|x| x.1).sum());
    let idle = (!read.is_empty()).then(|| read.iter().map(|x| (x.0 - x.1).max(0.0)).sum());
    let never = alloc.filter(|_| !partial).map(|a| (a - reserved).max(0.0));
    let unread = pods.iter().filter(|p| p.0 > 0.0 && p.1.is_none()).count();
    Split { alloc, reserved, used, idle, never, unread }
}

/// A namespace's reserved, used and idle CPU (millicores) and memory (bytes).
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct NsIdle {
    pub ns: String,
    pub cpu: (f64, f64, f64),
    pub mem: (f64, f64, f64),
    pub pods: usize,
    pub unread: usize,
}

/// A pod's figures: namespace, CPU and memory reserved, and its use when read.
pub(super) type PodFig = (String, f64, f64, Option<(f64, f64)>);

/// Namespaces by what they reserve and don't use, the most first: idle CPU and memory each as a share of all that's
/// reserved, added. Those that leave nothing idle aren't listed.
pub(super) fn by_namespace(pods: &[PodFig]) -> Vec<NsIdle> {
    let mut m: Vec<NsIdle> = vec![];
    for (ns, rc, rm, u) in pods {
        let i = match m.iter().position(|x| &x.ns == ns) {
            Some(i) => i,
            None => {
                m.push(NsIdle { ns: ns.clone(), ..Default::default() });
                m.len() - 1
            }
        };
        let e = &mut m[i];
        e.pods += 1;
        e.cpu.0 += rc;
        e.mem.0 += rm;
        match u {
            Some((uc, um)) => {
                e.cpu.1 += uc;
                e.mem.1 += um;
                e.cpu.2 += (rc - uc).max(0.0);
                e.mem.2 += (rm - um).max(0.0);
            }
            None if *rc > 0.0 || *rm > 0.0 => e.unread += 1,
            None => {}
        }
    }
    let (tc, tm) = (m.iter().map(|x| x.cpu.0).sum::<f64>().max(1.0), m.iter().map(|x| x.mem.0).sum::<f64>().max(1.0));
    let score = |x: &NsIdle| x.cpu.2 / tc + x.mem.2 / tm;
    m.retain(|x| x.cpu.2 >= 1.0 || x.mem.2 >= 1048576.0);
    m.sort_by(|a, b| score(b).partial_cmp(&score(a)).unwrap_or(std::cmp::Ordering::Equal).then(a.ns.cmp(&b.ns)));
    m
}

/// Whether a pod was made for this workload, by its name: a deployment's pods are `name-<hash>-<5>`, a stateful
/// set's `name-<n>`, a daemon set's `name-<5>`. Pods of the past day are gone, so their names are all there is.
pub(super) fn pod_of(kind: Kind, workload: &str, pod: &str) -> bool {
    let Some(rest) = pod.strip_prefix(workload).and_then(|r| r.strip_prefix('-')) else { return false };
    let alnum = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    match kind {
        Kind::StatefulSets => !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()),
        Kind::Deployments => match rest.split_once('-') {
            Some((hash, tail)) => alnum(hash) && hash.len() <= 10 && alnum(tail) && tail.len() == 5,
            None => false,
        },
        Kind::DaemonSets => alnum(rest) && rest.len() == 5,
        _ => false,
    }
}

/// New requests for a container: CPU in millicores, memory in Mi; None leaves that one as it is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Want {
    pub cpu: Option<i64>,
    pub mem: Option<i64>,
}

const MI: f64 = 1048576.0;

impl Want {
    /// Only what goes down.
    pub fn less(req: (f64, f64), to: (i64, i64)) -> Want {
        Want { cpu: (req.0 > to.0 as f64).then_some(to.0), mem: (req.1 > to.1 as f64 * MI).then_some(to.1) }
    }

    /// Only what is used more than it's asked for (or isn't asked for), and never above the limit (0 = none): the
    /// API server refuses a request over its limit.
    pub fn more(req: (f64, f64), limit: (f64, f64), used: (f64, f64), to: (i64, i64)) -> Want {
        let up = |req: f64, limit: f64, used: f64, to: i64, unit: f64| {
            let to = if limit > 0.0 { to.min((limit / unit) as i64) } else { to };
            (used > req && to as f64 * unit > req).then_some(to)
        };
        Want { cpu: up(req.0, limit.0, used.0, to.0, 1.0), mem: up(req.1, limit.1, used.1, to.1, MI) }
    }

    pub fn is_none(&self) -> bool {
        self.cpu.is_none() && self.mem.is_none()
    }

    pub fn words(&self) -> String {
        match (self.cpu, self.mem) {
            (Some(c), Some(m)) => format!("{c}m, {m}Mi"),
            (Some(c), None) => format!("CPU {c}m"),
            (None, Some(m)) => format!("memory {m}Mi"),
            (None, None) => String::new(),
        }
    }

    /// For `kubectl set resources`, which leaves what isn't named.
    pub fn arg(&self) -> String {
        let l: Vec<String> = self.cpu.map(|c| format!("cpu={c}m")).into_iter().chain(self.mem.map(|m| format!("memory={m}Mi"))).collect();
        format!("--requests={}", l.join(","))
    }
}

/// Why a workload asks for too little, and how much its pods use beyond what they ask for (CPU, memory); None when
/// it doesn't. CPU comes and goes, so it only counts from a day of history (`day_cpu`); memory from any reading.
pub(super) fn too_little(req: (f64, f64), day_cpu: Option<f64>, peak: (f64, f64), pods: usize) -> Option<(String, (f64, f64))> {
    if pods == 0 {
        return None;
    }
    let over = |used: f64, req: f64| (used - req).max(0.0) * pods as f64;
    let (no_cpu, no_mem) = (req.0 <= 0.0, req.1 <= 0.0);
    let gap = (if no_cpu { over(peak.0, 0.0) } else { day_cpu.map(|c| over(c, req.0)).unwrap_or(0.0) }, over(peak.1, req.1));
    let mut why: Vec<String> = vec![];
    match (no_cpu, no_mem) {
        (true, true) => why.push("no requests".into()),
        (true, false) => why.push("no CPU request".into()),
        (false, true) => why.push("no memory request".into()),
        _ => {}
    }
    // Small differences are left out, as in the table of those that ask for too much.
    let mut short: Vec<String> = vec![];
    if !no_cpu && gap.0 >= 100.0 {
        short.push(format!("{} CPU", hive::cores(gap.0)));
    }
    if !no_mem && gap.1 >= 256.0 * MI {
        short.push(gib(gap.1));
    }
    if !short.is_empty() {
        why.push(format!("short {}", short.join(", ")));
    }
    (!why.is_empty()).then(|| (why.join(", "), gap))
}

/// What the past day says of one container of a workload.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum DayFig {
    /// The 95th percentile of CPU (millicores) and the most memory (bytes) over a whole day.
    Full(f64, f64),
    /// Readings go back only so many hours.
    Short(i64),
    Nothing,
}

/// A day's readings count when the first one is at most half an hour later than a day ago.
pub(super) fn day_of(rows: &[DayRow], kind: Kind, ns: &str, workload: &str, container: &str, now: i64) -> DayFig {
    let mine: Vec<&DayRow> = rows.iter().filter(|r| r.ns == ns && r.container == container && pod_of(kind, workload, &r.pod)).collect();
    let first = mine.iter().filter_map(|r| r.first).min();
    let cpu = mine.iter().filter_map(|r| r.cpu).fold(None, |a: Option<f64>, x| Some(a.map_or(x, |a| a.max(x))));
    let mem = mine.iter().filter_map(|r| r.mem).fold(None, |a: Option<f64>, x| Some(a.map_or(x, |a| a.max(x))));
    match (first, cpu, mem) {
        (Some(f), Some(c), Some(m)) if f <= now - 86400 + 1800 => DayFig::Full(c, m),
        (Some(f), _, _) => DayFig::Short(((now - f) / 3600).max(0)),
        _ => DayFig::Nothing,
    }
}

/// Words for a cluster's day of history when there is no suggestion.
pub(super) fn no_day_words(state: &DayState) -> &'static str {
    match state {
        DayState::Off => "Nodes (Grafana) is switched off in Settings > Superpowers",
        DayState::NoGrafana => "set up a Grafana that reads this cluster's Prometheus in Settings > Superpowers > Nodes (Grafana)",
        DayState::NotLoggedIn => "log in to this cluster's Grafana",
        DayState::Reading => "reading the past day from Prometheus…",
        DayState::Failed(_) => "Prometheus couldn't be asked",
        DayState::Got(_) => "Prometheus has less than a day of it",
    }
}

/// Whether a pod takes room on a node: it's placed on one and isn't over.
fn holds_place(p: &Value) -> bool {
    !p["spec"]["nodeName"].is_null() && !matches!(p["status"]["phase"].as_str(), Some("Succeeded" | "Failed"))
}

fn amount(cpu: bool, x: f64) -> String {
    if cpu { hive::cores(x) } else { gib(x) }
}

impl KubedogApp {
    /// A cluster's pods that hold a place on a node, with what they reserve and their use.
    fn pod_figs(&self, ctx: &str) -> Option<Vec<PodFig>> {
        let pods = self.refs(ctx, Kind::Pods, "")?;
        let m = self.metrics.get(ctx);
        Some(
            pods.into_iter()
                .filter(|p| self.ns_ok(ops::ns_of(p)) && holds_place(p))
                .map(|p| {
                    let w = podplace::wants(p);
                    let ns = ops::ns_of(p).to_string();
                    let u = m.and_then(|m| m.pods.get(&(ns.clone(), name_of(p).to_string()))).copied();
                    (ns, w.get("cpu").copied().unwrap_or(0.0), w.get("memory").copied().unwrap_or(0.0), u)
                })
                .collect(),
        )
    }

    /// CPU (millicores) and memory (bytes) reserved by a cluster's pods that hold a place on a node, in every
    /// namespace that was read.
    pub(super) fn reserved(&self, ctx: &str) -> Option<(f64, f64)> {
        let pods = self.refs(ctx, Kind::Pods, "")?;
        Some(pods.into_iter().filter(|p| holds_place(p)).map(podplace::wants).fold((0.0, 0.0), |s, w| (s.0 + w.get("cpu").unwrap_or(&0.0), s.1 + w.get("memory").unwrap_or(&0.0))))
    }

    /// What's reserved in the clusters shown, to set against what all their nodes can give; None unless every one of
    /// them has its nodes and all its pods read, as a part of either gives a wrong share. The namespace choice
    /// doesn't count: nodes are whole.
    pub(super) fn reserved_all(&self) -> Option<(f64, f64)> {
        let mut sum = (0.0, 0.0);
        for c in self.active.iter().filter(|c| self.ctx_shown(c)) {
            // Read namespace by namespace, it's never known to be all of them.
            let in_parts = self.lists.get(&Self::list_key(c, Kind::Pods)).is_some_and(|l| l.by_ns.is_some());
            if in_parts || self.some_namespaces(c) || self.unread(c, Kind::Pods).is_some() || self.allocatable(c).is_none() {
                return None;
            }
            let r = self.reserved(c)?;
            sum = (sum.0 + r.0, sum.1 + r.1);
        }
        Some(sum)
    }

    fn allocatable(&self, ctx: &str) -> Option<(f64, f64)> {
        let nodes = self.refs(ctx, Kind::Nodes, "")?;
        if nodes.is_empty() {
            return None;
        }
        let a = |n: &Value, k: &str| n["status"]["allocatable"][k].as_str().unwrap_or("").to_string();
        Some(nodes.iter().fold((0.0, 0.0), |s, n| (s.0 + resources::cpu_milli(&a(n, "cpu")), s.1 + resources::mem_bytes(&a(n, "memory")))))
    }

    /// The top of the Efficiency tab: per cluster CPU and memory three ways, then namespaces by what they reserve
    /// and don't use.
    pub(super) fn efficiency_top(&mut self, ui: &mut Ui) -> Option<Go> {
        let mut go = None;
        let multi = self.active.len() > 1;
        let mut ranked: Vec<Item> = vec![];
        for c in self.active.clone().iter().filter(|c| self.ctx_shown(c)) {
            let partial = self.some_namespaces(c);
            let figs = self.pod_figs(c);
            let alloc = self.allocatable(c);
            let metrics_err = self.metrics.get(c).and_then(|m| m.error.clone());
            let title = if multi { format!("{}: CPU and memory", ctx_label(c)) } else { "CPU and memory".to_string() };
            card(ui, |ui| {
                panel(ui, &title, "in use, reserved by pods but idle, and never reserved; use is read now (metrics), not over time");
                let Some(figs) = &figs else {
                    said(ui, &format!("Not known: pods {}.", self.missing(c, Kind::Pods).unwrap_or("aren't read".into())), TEXT_SUBTLE());
                    return;
                };
                for (cpu, a) in [(true, alloc.map(|x| x.0)), (false, alloc.map(|x| x.1))] {
                    let pods: Vec<(f64, Option<f64>)> = figs.iter().map(|f| (if cpu { f.1 } else { f.2 }, f.3.map(|u| if cpu { u.0 } else { u.1 }))).collect();
                    let s = split(a, &pods, partial);
                    stacked(ui, if cpu { "CPU" } else { "Memory" }, &s, cpu);
                }
                let mut why = vec![];
                if partial {
                    why.push("Only some namespaces are read: reserved and in use count those, and what's never reserved isn't known.".to_string());
                } else if alloc.is_none() {
                    why.push(format!("What's never reserved isn't known: nodes {}.", self.missing(c, Kind::Nodes).unwrap_or("can't be read".into())));
                }
                if let Some(e) = &metrics_err {
                    why.push(format!("Use isn't known: {}.", truncate(e, 160)));
                } else {
                    let unread = figs.iter().filter(|f| (f.1 > 0.0 || f.2 > 0.0) && f.3.is_none()).count();
                    if unread > 0 {
                        why.push(format!("{} without a reading yet aren't in \"in use\" or \"idle\".", many(unread as i64, "pod")));
                    }
                }
                for w in why {
                    said(ui, &w, TEXT_SUBTLE());
                }
            });
            ui.add_space(10.0);
            for n in by_namespace(figs.as_deref().unwrap_or(&[])) {
                let pre = if multi { format!("{} · ", ctx_label(c)) } else { String::new() };
                let cell = |t: (f64, f64, f64), cpu: bool| if t.0 <= 0.0 { "-".to_string() } else { format!("{} of {}", amount(cpu, t.2), amount(cpu, t.0)) };
                let pods = if n.unread > 0 { format!("{}, {} without a reading", n.pods, n.unread) } else { n.pods.to_string() };
                let share = (n.cpu.2 / n.cpu.0.max(1.0)).max(n.mem.2 / n.mem.0.max(1.0));
                let tone = if share >= 0.7 { Tone::Warning } else { Tone::Info };
                ranked.push(Item::new(tone, vec![format!("{pre}{}", n.ns), cell(n.cpu, true), cell(n.mem, false), pods]).go(Some(obj(c, Kind::Namespaces, "", &n.ns))));
            }
        }
        let ranked = self.op_filter(ranked);
        go = table(ui, &format!("Namespaces that reserve and don't use ({})", ranked.len()), "idle of reserved, the most first", &[("Namespace", 0.3), ("CPU idle", 0.22), ("Memory idle", 0.22), ("Pods", 0.26)], &ranked, 40, "None, or no use read yet.").or(go);
        go
    }

    /// The suggestion for one container of a workload, from a day of history; or why there's none.
    pub(super) fn day_suggestion(&self, ctx: &str, kind: Kind, ns: &str, workload: &str, container: &str, now: i64) -> Result<(f64, f64), String> {
        let state = self.grafana_day_state(ctx);
        let DayState::Got(rows) = &state else { return Err(no_day_words(&state).into()) };
        match day_of(rows, kind, ns, workload, container, now) {
            DayFig::Full(c, m) => Ok((c, m)),
            DayFig::Short(h) => Err(format!("Prometheus has {} of it", many(h, "hour"))),
            DayFig::Nothing => Err("Prometheus has no readings of it".into()),
        }
    }

    /// Where the day of history stands, under the requests' table: with the Grafana login when that's what's missing.
    pub(super) fn day_note(&mut self, ui: &mut Ui) {
        let shown: Vec<String> = self.active.iter().filter(|c| self.ctx_shown(c)).cloned().collect();
        for c in &shown {
            let pre = if self.active.len() > 1 { format!("{}: ", ctx_label(c)) } else { String::new() };
            match self.grafana_day_state(c) {
                DayState::Got(rows) => {
                    let n = rows.len();
                    said(ui, &format!("{pre}requests are suggested from the past day in Prometheus (through Grafana): the 95th percentile of CPU and the most memory, with half as much again ({} read).", many(n as i64, "container")), TEXT_SUBTLE());
                }
                DayState::Failed(e) => said(ui, &format!("{pre}needs a day of history from Prometheus: {}", truncate(&e, 200)), WARNING()),
                DayState::NotLoggedIn => {
                    said(ui, &format!("{pre}needs a day of history from Prometheus: log in to this cluster's Grafana to read it."), TEXT_SUBTLE());
                    self.grafana_login_row(ui, c);
                }
                s => said(ui, &format!("{pre}needs a day of history from Prometheus: {}.", no_day_words(&s)), TEXT_SUBTLE()),
            }
        }
    }
}

/// A bar in three parts, and under it what each part is.
fn stacked(ui: &mut Ui, label: &str, s: &Split, cpu: bool) {
    let (r, resp) = line(ui, u(20.0), false);
    at(ui, r, 0.0, 0.12, label, 12.5, TEXT_MUTED());
    let b = egui::Rect::from_min_size(egui::pos2(r.left() + r.width() * 0.12, r.center().y - u(5.0)), egui::vec2(r.width() * 0.88, u(10.0)));
    let used = s.used.unwrap_or(0.0);
    let idle = s.idle.unwrap_or(0.0);
    // Reserved by pods without a reading.
    let unread = (s.reserved - s.used.map(|u| u.min(s.reserved)).unwrap_or(0.0) - idle).max(0.0);
    let total = s.alloc.filter(|a| *a > 0.0).unwrap_or(used + idle + unread + s.never.unwrap_or(0.0)).max(used.max(s.reserved)).max(1e-9);
    let parts = [(used, PRIMARY()), (idle, WARNING()), (unread, mix(WARNING(), BG_MUTED(), 0.6))];
    {
        let p = ui.painter();
        p.rect_filled(b, CornerRadius::same(4), BG_MUTED());
        let mut x = b.left();
        for (v, col) in parts {
            let w = (b.width() as f64 * (v / total)).min((b.right() - x) as f64) as f32;
            if w > 0.5 {
                p.rect_filled(egui::Rect::from_min_size(egui::pos2(x, b.top()), egui::vec2(w, b.height())), CornerRadius::same(2), col);
                x += w;
            }
        }
    }
    let known = |v: Option<f64>| v.map(|v| amount(cpu, v)).unwrap_or("not known".into());
    // The legend: a dot in each part's colour, then its words; it wraps in a narrow window.
    let mut items = vec![(PRIMARY(), format!("in use {}", known(s.used))), (WARNING(), format!("reserved, idle {}", known(s.idle)))];
    if unread > 0.0 {
        items.push((mix(WARNING(), BG_MUTED(), 0.6), format!("reserved, no reading {}", amount(cpu, unread))));
    }
    items.push((BG_STRONG(), format!("never reserved {}", known(s.never))));
    let of = s.alloc.map(|a| format!("of {}", amount(cpu, a)));
    ui.horizontal_wrapped(|ui| {
        ui.add_space(r.width() * 0.12);
        ui.spacing_mut().item_spacing.x = u(4.0);
        for (col, t) in &items {
            // A dot and its words stay together.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = u(4.0);
                ui.add(egui::Label::new(RichText::new("●").size(z(12.0)).color(*col)).extend());
                ui.add(egui::Label::new(RichText::new(t).size(z(12.0)).color(TEXT_DEFAULT())).extend());
            });
            ui.add_space(u(8.0));
        }
        if let Some(of) = &of {
            ui.add(egui::Label::new(RichText::new(of).size(z(12.0)).color(TEXT_MUTED())).extend());
        }
    });
    let tip = format!(
        "{label}\nIn use now: {}\nReserved by pods (requests): {}\nReserved but idle: {}\nNever reserved: {}\nThe nodes can give: {}",
        known(s.used),
        amount(cpu, s.reserved),
        known(s.idle),
        known(s.never),
        known(s.alloc)
    );
    resp.on_hover_text(tip);
    ui.add_space(u(4.0));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(cpu: &str, mem: &str) -> Value {
        json!({"metadata": {"name": "n1"}, "spec": {}, "status": {"conditions": [{"type": "Ready", "status": "True"}], "allocatable": {"cpu": cpu, "memory": mem}}})
    }

    fn pod(name: &str, cpu: &str, mem: &str) -> Value {
        json!({"metadata": {"name": name, "namespace": "shop"}, "spec": {"nodeName": "n1", "containers": [{"name": "app", "resources": {"requests": {"cpu": cpu, "memory": mem}}}]}, "status": {"phase": "Running"}})
    }

    fn put(a: &mut KubedogApp, c: &str, k: Kind, items: Vec<Value>, error: Option<&str>) {
        let rows = items.iter().map(|o| make_row(k, o)).collect();
        a.lists.insert(KubedogApp::list_key(c, k), ListState { gen: 1, items, rows, fetched: Some(Instant::now()), error: error.map(String::from), ..Default::default() });
    }

    /// Clusters of one node (4 cores, 8Gi), half of it reserved by one pod.
    fn half(cs: &[&str]) -> KubedogApp {
        let mut a = KubedogApp::new(egui::Context::default(), Some("none".into()));
        for c in cs {
            a.active.push(c.to_string());
            put(&mut a, c, Kind::Nodes, vec![node("4", "8Gi")], None);
            put(&mut a, c, Kind::Pods, vec![pod("web-1", "2", "4Gi")], None);
        }
        a
    }

    /// The "N% reserved" lines on the overview's tiles, and whether each is amber.
    fn reserved_lines(a: &KubedogApp) -> Vec<(String, bool)> {
        let ctx = a.egui_ctx.clone();
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 1200.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            a.cluster_dashboard(ui, &mut None, &mut None);
        });
        out.textures_delta.clear();
        out.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text().ends_with("% reserved") => Some((t.galley.text().to_string(), t.galley.job.sections[0].format.color == WARNING())),
                _ => None,
            })
            .collect()
    }

    fn says(a: &KubedogApp, cpu: &str, mem: &str) {
        assert_eq!(reserved_lines(a).into_iter().map(|l| l.0).collect::<Vec<_>>(), vec![format!("{cpu}% reserved"), format!("{mem}% reserved")]);
    }

    fn silent(a: &KubedogApp) {
        assert_eq!(reserved_lines(a), vec![]);
    }

    #[test]
    fn reserved_counts_what_holds_a_place() {
        says(&half(&["east"]), "50", "50");
        says(&half(&["east", "west"]), "50", "50");
        let mut a = half(&["east"]);
        // Nodes are whole, whatever namespace is chosen.
        a.ns_filter = Some("other".into());
        says(&a, "50", "50");
        // A pod without a node and one that's done hold no place.
        let mut waits = pod("web-2", "1", "1Gi");
        waits["spec"].as_object_mut().unwrap().remove("nodeName");
        let mut done = pod("job-1", "1", "1Gi");
        done["status"]["phase"] = json!("Succeeded");
        put(&mut a, "east", Kind::Pods, vec![pod("web-1", "2", "9Gi"), waits, done], None);
        says(&a, "50", "112");
        put(&mut a, "east", Kind::Pods, vec![], None);
        says(&a, "0", "0");
    }

    #[test]
    fn reserved_needs_the_nodes_of_every_cluster_shown() {
        for error in [Some("Error from server (Forbidden): nodes is forbidden"), Some("Unable to connect to the server: i/o timeout"), None] {
            let mut a = half(&["east", "west"]);
            match error {
                Some(_) => put(&mut a, "west", Kind::Nodes, vec![], error),
                None => {
                    a.lists.remove(&KubedogApp::list_key("west", Kind::Nodes));
                }
            }
            silent(&a);
            // Only the cluster that's known is shown.
            a.ns_ctx = Some("east".into());
            says(&a, "50", "50");
        }
        // A later read that failed keeps the nodes there were.
        let mut a = half(&["east", "west"]);
        put(&mut a, "west", Kind::Nodes, vec![node("4", "8Gi")], Some("i/o timeout"));
        says(&a, "50", "50");
    }

    #[test]
    fn reserved_needs_all_pods() {
        let mut a = half(&["east"]);
        for error in ["Unable to connect to the server: i/o timeout", "Error from server (Forbidden): pods is forbidden"] {
            put(&mut a, "east", Kind::Pods, vec![], Some(error));
            silent(&a);
        }
        a.lists.remove(&KubedogApp::list_key("east", Kind::Pods));
        silent(&a);
        // Namespaces listed for the cluster.
        let mut a = half(&["east"]);
        a.prefs.ctx_namespaces.insert("east".into(), vec!["shop".into()]);
        silent(&a);
    }

    /// Read namespace by namespace, while it isn't known whether the account may read all.
    #[test]
    fn reserved_needs_every_namespace() {
        let mut a = half(&["east"]);
        a.lists.get_mut(&KubedogApp::list_key("east", Kind::Pods)).unwrap().by_ns = Some(NsRead { names: vec!["shop".into(), "closed".into()], failed: vec![("closed".into(), "Forbidden".into())], own_only: false });
        silent(&a);
    }

    #[test]
    fn reserved_is_amber_from_what_it_says() {
        for (cpu, line, amber) in [("3579m", "89% reserved", false), ("3580m", "90% reserved", true), ("3600m", "90% reserved", true)] {
            let mut a = half(&["east"]);
            put(&mut a, "east", Kind::Pods, vec![pod("web-1", cpu, "1Gi")], None);
            assert_eq!(reserved_lines(&a)[0], (line.to_string(), amber), "{cpu}");
        }
    }

    /// "Requests / Allocatable", lower on the same page, adds up the same: a sidecar counts, a pod without a node
    /// doesn't.
    #[test]
    fn the_card_says_the_same_as_the_tiles() {
        let mut a = half(&["east"]);
        let mut side = pod("web-1", "1", "1Gi");
        side["spec"]["initContainers"] = json!([{"name": "mesh", "restartPolicy": "Always", "resources": {"requests": {"cpu": "1", "memory": "1Gi"}}}]);
        let mut waits = pod("web-2", "500m", "512Mi");
        waits["spec"].as_object_mut().unwrap().remove("nodeName");
        put(&mut a, "east", Kind::Pods, vec![side, waits], None);
        says(&a, "50", "25");
        let ctx = a.egui_ctx.clone();
        let mut texts = vec![];
        for _ in 0..2 {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 3000.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| a.cluster_overview(ui));
            out.textures_delta.clear();
            texts = out.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some(t.galley.text().to_string()) } else { None }).collect();
        }
        let gi = 1073741824.0;
        for want in ["2.0 / 4.0".to_string(), format!("{} / {}", gib(2.0 * gi), gib(8.0 * gi))] {
            assert!(texts.contains(&want), "no {want} in {texts:?}");
        }
    }

    /// As the app reads it, through a stand-in kubectl: pods that time out, and pods that can only be read in one of
    /// two namespaces while the question what the account may do got no answer.
    #[cfg(unix)]
    #[test]
    fn reserved_through_a_stand_in_kubectl() {
        use std::os::unix::fs::PermissionsExt;
        let (n, p) = (node("4", "8Gi"), pod("web-1", "2", "4Gi"));
        let refused = "echo 'Error from server (Forbidden): pods is forbidden' >&2; exit 1";
        let each = format!("case \"$* \" in *'-n shop '*) echo '{{\"items\":[{p}]}}';; *) {refused};; esac");
        let cases = [
            ("all", "echo yes", format!("echo '{{\"items\":[{p}]}}'"), true),
            ("slow", "echo yes", "echo 'Unable to connect to the server: i/o timeout' >&2; exit 1".to_string(), false),
            ("part", "echo 'i/o timeout' >&2; exit 1", each, false),
        ];
        for (what, may, pods, known) in cases {
            let path = std::env::temp_dir().join(format!("kubedog-reserved-{what}-{}", std::process::id()));
            std::fs::write(&path, format!("#!/bin/sh\ncase \"$* \" in\n *'auth can-i'*) {may};;\n *'get namespaces '*) echo '{{\"items\":[{{\"metadata\":{{\"name\":\"shop\"}}}},{{\"metadata\":{{\"name\":\"closed\"}}}}]}}';;\n *'get nodes '*) echo '{{\"items\":[{n}]}}';;\n *'get pods '*) {pods};;\n *) echo '{{\"items\":[]}}';;\nesac\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            let mut a = KubedogApp::new(egui::Context::default(), Some("none".into()));
            a.kubectl.bin = Some(path.clone());
            a.active.push("east".into());
            for k in [Kind::Nodes, Kind::Pods] {
                a.fetch_list("east", k);
                let began = Instant::now();
                while a.lists[&KubedogApp::list_key("east", k)].loading {
                    assert!(began.elapsed() < Duration::from_secs(20), "{what}");
                    std::thread::sleep(Duration::from_millis(5));
                    a.handle_messages();
                }
            }
            let _ = std::fs::remove_file(&path);
            if known { says(&a, "50", "50") } else { silent(&a) }
        }
    }

    #[test]
    fn three_ways() {
        // 8 cores; one pod asks 2 and uses 0.5, one asks 1 and uses 1.5 (above its request), one isn't read yet.
        let s = split(Some(8000.0), &[(2000.0, Some(500.0)), (1000.0, Some(1500.0)), (500.0, None)], false);
        assert_eq!(s, Split { alloc: Some(8000.0), reserved: 3500.0, used: Some(2000.0), idle: Some(1500.0), never: Some(4500.0), unread: 1 });
        // Only some namespaces seen: never reserved isn't known; nodes not read: neither.
        assert_eq!(split(Some(8000.0), &[(2000.0, Some(500.0))], true).never, None);
        assert_eq!(split(None, &[(2000.0, Some(500.0))], false).never, None);
        // No readings at all: use and idle not known.
        let s = split(Some(8000.0), &[(2000.0, None)], false);
        assert_eq!((s.used, s.idle), (None, None));
        // More reserved than there is: never reserved is none, not below.
        assert_eq!(split(Some(1000.0), &[(2000.0, None)], false).never, Some(0.0));
    }

    #[test]
    fn namespaces_ranked() {
        let gi = 1073741824.0;
        let pods: Vec<PodFig> = vec![
            ("shop".into(), 4000.0, 8.0 * gi, Some((500.0, 2.0 * gi))),
            ("shop".into(), 1000.0, 1.0 * gi, None),
            ("web".into(), 1000.0, 1.0 * gi, Some((900.0, 0.9 * gi))),
            ("busy".into(), 1000.0, 1.0 * gi, Some((2000.0, 2.0 * gi))),
        ];
        let r = by_namespace(&pods);
        assert_eq!(r.iter().map(|x| x.ns.as_str()).collect::<Vec<_>>(), vec!["shop", "web"]);
        assert_eq!(r[0].cpu, (5000.0, 500.0, 3500.0));
        assert_eq!((r[0].pods, r[0].unread), (2, 1));
    }

    #[test]
    fn pods_by_name() {
        assert!(pod_of(Kind::Deployments, "web", "web-7d9f8c6b5d-x2k4p"));
        assert!(!pod_of(Kind::Deployments, "web", "web-api-7d9f8c6b5d-x2k4p"));
        assert!(pod_of(Kind::Deployments, "web-api", "web-api-7d9f8c6b5d-x2k4p"));
        assert!(!pod_of(Kind::Deployments, "web", "web-0"));
        assert!(pod_of(Kind::StatefulSets, "db", "db-12"));
        assert!(!pod_of(Kind::StatefulSets, "db", "db-x"));
        assert!(!pod_of(Kind::StatefulSets, "db", "dbx-1"));
        assert!(pod_of(Kind::DaemonSets, "agent", "agent-x2k4p"));
        assert!(!pod_of(Kind::DaemonSets, "agent", "agent-7d9f8c6b5d-x2k4p"));
    }

    #[test]
    fn new_requests_only_for_what_changes() {
        // Down: memory already asks for less than the suggestion, so it stays.
        let w = Want::less((1000.0, 100.0 * MI), (200, 160));
        assert_eq!((w.words().as_str(), w.arg().as_str()), ("CPU 200m", "--requests=cpu=200m"));
        // A CPU request that isn't there isn't made 0.
        assert_eq!(Want::less((0.0, 900.0 * MI), (200, 160)).arg(), "--requests=memory=160Mi");
        // Up: both, then only memory, as CPU asks for enough.
        assert_eq!(Want::more((0.0, 0.0), (0.0, 0.0), (100.0, 200.0 * MI), (150, 304)).arg(), "--requests=cpu=150m,memory=304Mi");
        assert_eq!(Want::more((500.0, 100.0 * MI), (0.0, 0.0), (100.0, 200.0 * MI), (150, 304)).words(), "memory 304Mi");
        // Used less than asked for: not raised, even if the margin would.
        assert!(Want::more((120.0, 0.0), (0.0, 0.0), (100.0, 0.0), (150, 32)).is_none());
        // Never above the limit, and nothing when the limit is what it asks for.
        assert_eq!(Want::more((50.0, 100.0 * MI), (120.0, 256.0 * MI), (100.0, 200.0 * MI), (150, 304)).words(), "120m, 256Mi");
        assert!(Want::more((100.0, 0.0), (100.0, 0.0), (110.0, 0.0), (170, 32)).is_none());
    }

    #[test]
    fn asks_for_too_little() {
        let gi = 1024.0 * MI;
        let why = |r, d, p, n| too_little(r, d, p, n).map(|x| x.0);
        assert_eq!(why((0.0, 0.0), None, (0.0, 0.0), 2).as_deref(), Some("no requests"));
        assert_eq!(why((100.0, 0.0), None, (50.0, gi), 1).as_deref(), Some("no memory request"));
        assert_eq!(why((0.0, gi), None, (50.0, 2.0 * gi), 1).as_deref(), Some(format!("no CPU request, short {}", gib(gi)).as_str()));
        // Over two pods.
        assert_eq!(too_little((100.0, gi), Some(600.0), (900.0, 2.0 * gi), 2).unwrap().1, (1000.0, 2.0 * gi));
        // A burst of CPU without a day of history says nothing; nor does a small difference.
        assert_eq!(why((100.0, gi), None, (900.0, gi), 1), None);
        assert_eq!(why((100.0, gi), Some(150.0), (150.0, gi + 10.0 * MI), 1), None);
        // Scaled to zero.
        assert_eq!(why((0.0, 0.0), None, (0.0, 0.0), 0), None);
    }

    #[test]
    fn a_whole_day_or_nothing() {
        let now = 1_000_000;
        let row = |pod: &str, c: f64, m: f64, first: i64| DayRow { ns: "shop".into(), pod: pod.into(), container: "app".into(), cpu: Some(c), mem: Some(m), first: Some(first) };
        // Two pods over the day (one replaced the other): the highest of both, from the first reading.
        let rows = vec![row("web-5f7d8-abcde", 120.0, 300.0, now - 86400), row("web-6a8e9-fghij", 200.0, 250.0, now - 3600), row("web-api-6a8e9-fghij", 900.0, 900.0, now - 90000)];
        assert_eq!(day_of(&rows, Kind::Deployments, "shop", "web", "app", now), DayFig::Full(200.0, 300.0));
        // Readings of only five hours: no suggestion.
        assert_eq!(day_of(&rows[1..2], Kind::Deployments, "shop", "web", "app", now), DayFig::Short(1));
        assert_eq!(day_of(&[row("web-5f7d8-abcde", 1.0, 1.0, now - 5 * 3600)], Kind::Deployments, "shop", "web", "app", now), DayFig::Short(5));
        // Another namespace or container: nothing.
        assert_eq!(day_of(&rows, Kind::Deployments, "other", "web", "app", now), DayFig::Nothing);
        assert_eq!(day_of(&rows, Kind::Deployments, "shop", "web", "sidecar", now), DayFig::Nothing);
    }
}
