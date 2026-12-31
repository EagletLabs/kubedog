//! IndentiaDB: drawing. A card for every instance on the front page; on an instance's page the verdict first, then its
//! edition and licence, how busy it is, its pods and how it's reached. Nothing is decided here (see `judge`).

use super::config::{self, Mode};
use super::judge::{self, State};
use super::*;
use crate::app::pg::pill;
use crate::app::redis::judge::{bytes, per_second, spaced, version_of};
use crate::app::redis::view::{check_list, paint_pill, setting_row, text_at, wrapped};

/// What a click on the page asks the app to do.
#[derive(Default)]
pub(super) struct Acts {
    pub go: Option<podxray::Go>,
    pub forget: bool,
}

fn edition_word(m: &Model) -> &'static str {
    m.edition.map(|e| e.word()).unwrap_or("Edition not known")
}

fn edition_color(m: &Model) -> Color32 {
    match m.edition {
        Some(Edition::Trial) => WARNING(),
        Some(Edition::Community) => SUCCESS(),
        Some(Edition::Enterprise) => INFO(),
        None => TEXT_MUTED(),
    }
}

/// The image with a digest cut short: the whole one is in the pod.
fn image(m: &Model) -> String {
    match m.f.image.split_once("@sha256:") {
        Some((name, d)) => format!("{name}@sha256:{}…", d.chars().take(12).collect::<String>()),
        None => m.f.image.clone(),
    }
}

/// What its image says of the version; a digest alone says nothing.
fn version(m: &Model) -> Option<String> {
    version_of(&m.f.image).map(|v| if v == "latest" { "latest, not pinned".into() } else { v })
}

/// Summary tiles and a card for every instance. Returns the one clicked.
pub(super) fn front(ui: &mut Ui, models: &[Arc<Model>], multi: bool) -> Option<Id> {
    let count = |f: &dyn Fn(&Model) -> bool| models.iter().filter(|m| f(m)).count();
    let words = |l: &[(usize, &str)]| l.iter().filter(|x| x.0 > 0).map(|x| format!("{} {}", x.0, x.1)).collect::<Vec<_>>().join(" · ");
    let state = |s: State| count(&|m| m.verdict.state == s);
    let edition = |e: Edition| count(&|m| m.edition == Some(e));
    let (down, look) = (state(State::Broken) + state(State::Partly), state(State::Look));
    let said = words(&[(state(State::Running), "running"), (look, "to look at"), (down, "down"), (state(State::Starting), "starting"), (state(State::Off), "switched off"), (state(State::Unknown), "not known")]);
    let (up, all) = models.iter().filter(|m| !m.f.membership_unknown).fold((0, 0), |a, m| (a.0 + m.f.up(), a.1 + m.f.all()));
    let kinds = words(&[(edition(Edition::Enterprise), "Enterprise"), (edition(Edition::Community), "Community"), (edition(Edition::Trial), "Trial"), (count(&|m| m.edition.is_none()), "not known")]);
    let modes = words(&[(count(&|m| m.f.mode == Mode::Cluster && m.f.all() > 2), "HA"), (count(&|m| m.f.mode == Mode::Cluster && m.f.all() < 3), "cluster, no HA"), (count(&|m| m.f.mode == Mode::Single), "single")]);
    let asked = models.iter().filter(|m| m.licence.is_some()).count();
    // The licence that ends first.
    let next = models
        .iter()
        .filter_map(|m| {
            Some((
                m.licence.as_ref()?.expiry?,
                m.licence.as_ref()?.days?,
                &m.f.id.name,
            ))
        })
        .min();
    let (value, sub, col) = match next {
        Some((_, d, name)) if d < 0 => ("Ended".to_string(), name.clone(), DANGER()),
        Some((_, 0, name)) => ("Under a day".into(), format!("until {name}'s ends"), WARNING()),
        Some((_, d, name)) => (face::many(d, "day"), format!("until {name}'s ends"), if d <= 14 { WARNING() } else { SUCCESS() }),
        None if models.iter().filter_map(|m| m.licence.as_ref()).any(|l| l.edition != Edition::Community) => ("Not known".into(), "no confirmed end date".into(), TEXT_SUBTLE()),
        None if asked > 0 => ("No end date".into(), format!("of the {asked} looked inside"), SUCCESS()),
        None => ("-".into(), "look inside one to see".into(), TEXT_SUBTLE()),
    };
    let tiles = [
        ("Instances", models.len().to_string(), said, if down > 0 { DANGER() } else if look > 0 { WARNING() } else { SUCCESS() }),
        ("Pods ready", format!("{up} of {all}"), modes, if up < all { WARNING() } else { SUCCESS() }),
        ("Editions", [Edition::Enterprise, Edition::Community, Edition::Trial].iter().filter(|e| edition(**e) > 0).count().to_string(), kinds, INFO()),
        ("First licence to end", value, sub, col),
    ];
    dash::grid(ui, tiles.len(), u(210.0), u(86.0), 12.0, |ui, i, r| dash::tile(ui, r, tiles[i].0, &tiles[i].1, &tiles[i].2, tiles[i].3));
    ui.add_space(14.0);
    let mut open = None;
    dash::grid(ui, models.len(), u(360.0), u(172.0), 14.0, |ui, i, r| {
        let m = &models[i];
        let resp = ui.interact(r, ui.id().with(("idb-card", i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        card_face(ui, r, m, multi, resp.hovered());
        if resp.clicked() {
            open = Some(m.f.id.clone());
        }
    });
    open
}

fn card_face(ui: &Ui, r: egui::Rect, m: &Model, multi: bool, hovered: bool) {
    let col = tone_color(m.verdict.tone);
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(10), if hovered { BG_HOVER() } else { BG_CARD() });
    p.rect_stroke(r, CornerRadius::same(10), Stroke::new(1.0, if hovered { PRIMARY_TEXT() } else { BORDER_SUBTLE() }), egui::StrokeKind::Inside);
    p.rect_filled(egui::Rect::from_min_size(r.min, egui::vec2(4.0, r.height())), CornerRadius { nw: 10, sw: 10, ne: 0, se: 0 }, col);
    let (x, right) = (r.left() + u(20.0), r.right() - u(16.0));
    let w = right - x;
    let left = paint_pill(ui, right, r.top() + u(24.0), m.verdict.state.word(), col);
    text_at(ui, x, r.top() + u(24.0), &m.f.id.name, 16.0, TEXT_DEFAULT(), left - x - u(10.0));
    let place = if multi { format!("{} · {}", m.f.id.ns, ctx_label(&m.f.id.ctx)) } else { m.f.id.ns.clone() };
    text_at(ui, x, r.top() + u(46.0), &format!("{} · {place}", m.f.id.kind), 12.0, TEXT_SUBTLE(), w);
    let left = paint_pill(ui, right, r.top() + u(50.0), edition_word(m), edition_color(m));
    let mut facts = if m.f.membership_unknown {
        vec!["Readiness not known".into()]
    } else {
        vec![format!("{} of {} ready", m.f.up(), m.f.all())]
    };
    facts.extend(m.f.mode.words(m.f.all()));
    if let Some(v) = version(m) {
        facts.push(v);
    }
    let restarts: i64 = m.f.pods.iter().map(|p| p.p.restarts).sum();
    if restarts > 0 {
        facts.push(face::many(restarts, "restart"));
    }
    if let Some(q) = m.rate {
        facts.push(format!("{} queries a second", per_second(q)));
    }
    text_at(ui, x, r.top() + u(68.0), &facts.join(" · "), 12.0, TEXT_MUTED(), left - x - u(10.0));
    let mut y = r.top() + u(86.0);
    y += wrapped(ui, x, y, &m.verdict.headline, 13.5, col, w, 2) + u(4.0);
    if !m.verdict.why.is_empty() {
        wrapped(ui, x, y, &m.verdict.why, 12.0, TEXT_MUTED(), w, 2);
    } else if let Some(l) = &m.licence {
        text_at(ui, x, y + u(8.0), &format!("Licence: {}", judge::licence_words(l).0), 12.0, TEXT_MUTED(), w);
    }
}

/// The top line: where it is, what it is, and the way to stop looking.
pub(super) fn top(ui: &mut Ui, m: &Model, acts: &mut Acts) {
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(format!("{} /", m.f.id.ns))
                .size(z(20.0))
                .color(TEXT_SUBTLE()),
        );
        ui.label(
            RichText::new(format!("{} {}", m.f.id.kind, m.f.id.name))
                .size(z(20.0))
                .color(TEXT_DEFAULT()),
        );
        pill(
            ui,
            &format!("IndentiaDB {}", edition_word(m)),
            edition_color(m),
        );
        if m.can_stop() {
            acts.forget = button(ui, "Stop looking", false, false);
        }
    });
    ui.label(RichText::new(match &m.f.made_by {
        Some((kind, name)) => format!("Made by the operator's {kind} {name}"),
        None => format!("Found by its image or command: {}", image(m)),
    }).size(z(13.5)).color(TEXT_MUTED()));
}

/// Everything under the top line.
pub(super) fn body(ui: &mut Ui, m: &Model, acts: &mut Acts) {
    if let Some(e) = &m.error {
        ui.label(RichText::new(format!("Couldn't look inside: {e}")).size(z(12.5)).color(WARNING()));
        ui.add_space(6.0);
    } else if m.allowed && m.data.is_none() && !askable(&m.f).is_empty() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Asking its pods…").color(TEXT_SUBTLE()));
        });
        ui.add_space(6.0);
    }
    hero(ui, m);
    load(ui, m);
    if !m.f.pods.is_empty() {
        ui.add_space(14.0);
        pods(ui, m, acts);
    }
    ui.add_space(14.0);
    let checks: Vec<pg::Check> = m.found.iter().map(|f| f.check()).collect();
    pg::two(
        ui,
        |ui| {
            reached(ui, m, acts);
            ui.add_space(14.0);
            check_list(ui, &checks);
        },
        |ui| {
            running(ui, m);
            ui.add_space(14.0);
            setup(ui, m);
        },
    );
}

fn hero(ui: &mut Ui, m: &Model) {
    let (v, col) = (&m.verdict, tone_color(m.verdict.tone));
    Frame::new().fill(col.gamma_multiply(0.08)).stroke(Stroke::new(1.0, col.gamma_multiply(0.4))).corner_radius(CornerRadius::same(10)).inner_margin(Margin::symmetric(18, 14)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 5.0;
        pill(ui, v.state.word(), col);
        ui.add(egui::Label::new(RichText::new(&v.headline).size(z(19.0)).strong().color(TEXT_DEFAULT())).wrap());
        for (t, c) in [(&v.why, TEXT_MUTED()), (&v.todo, TEXT_DEFAULT())] {
            if !t.is_empty() {
                ui.add(egui::Label::new(RichText::new(t).size(z(13.5)).color(c)).wrap());
            }
        }
    });
}

/// How busy it is; only where its metrics are open.
fn load(ui: &mut Ui, m: &Model) {
    let Some(d) = m.data.as_ref() else { return };
    dash::section(ui, "Load", if m.f.membership_unknown { "the pods that are known, together" } else { "all its pods together" });
    if d["open"] != true {
        let t = if d["closed"] == true { "Its metrics ask for an administrator's login, which Kubedog doesn't use. A Prometheus that may read them shows how busy it is." } else { "Its metrics weren't given." };
        ui.label(RichText::new(t).size(z(13.0)).color(TEXT_SUBTLE()));
        return;
    }
    let n = |k: &str| d[k].as_f64();
    let all = |k: &str| n(k).map(spaced).unwrap_or_else(|| "not known".into());
    let mut tiles = vec![
        ("Queries a second", m.rate.map(per_second).unwrap_or_else(|| "measuring".into()), format!("{} since it started", all("queries")), INFO()),
        ("Failed queries", all("failed"), "since it started".into(), TEXT_SUBTLE()),
        ("Updates", all("updates"), "since it started".into(), TEXT_SUBTLE()),
    ];
    if m.f.all() > 1 {
        let lag = n("lag").unwrap_or(0.0);
        tiles.push(("Furthest behind", all("lag"), "changes a copy still has to take".into(), if lag > 1000.0 { WARNING() } else { SUCCESS() }));
    }
    if let (Some(g), y, r) = (n("green"), n("yellow").unwrap_or(0.0), n("red").unwrap_or(0.0)) {
        tiles.push(("Shards", spaced(g + y + r), format!("{g:.0} green · {y:.0} yellow · {r:.0} red"), if r > 0.0 { DANGER() } else if y > 0.0 { WARNING() } else { SUCCESS() }));
    }
    dash::grid(ui, tiles.len(), u(190.0), u(86.0), 12.0, |ui, i, r| {
        dash::tile(ui, r, tiles[i].0, &tiles[i].1, &tiles[i].2, tiles[i].3);
        if i == 0 && m.rates.len() > 1 {
            let c = egui::Rect::from_min_max(egui::pos2(r.center().x + u(20.0), r.top() + u(14.0)), egui::pos2(r.right() - u(12.0), r.top() + u(46.0)));
            pg::spark_in(ui, c, &m.rates, m.rates.iter().copied().fold(1e-9, f64::max) * 1.15, INFO());
        }
    });
    let more = d["unasked"].as_u64().unwrap_or(0);
    if more > 0 {
        ui.label(RichText::new(format!("{more} more pods weren't asked.")).size(z(12.0)).color(TEXT_PLACEHOLDER()));
    }
}

fn pods(ui: &mut Ui, m: &Model, acts: &mut Acts) {
    let f = &m.f;
    let items: Vec<ops::Item> = f
        .pods
        .iter()
        .map(|p| {
            let d = m.data.as_ref().and_then(|d| d["pods"].as_array()).and_then(|a| a.iter().find(|x| x["name"] == p.p.name.as_str()));
            let waits = matches!(p.p.state.as_str(), "Pending" | "ContainerCreating" | "PodInitializing");
            let tone = if p.p.ready { Tone::Success } else if waits { Tone::Warning } else { Tone::Danger };
            let state = match (p.p.ready, p.p.state.as_str()) {
                (true, _) => "Ready",
                (_, "Unschedulable") => "Not placed",
                (_, "") => "Not ready",
                (_, s) => s,
            };
            let says = match d.map(|d| (d["ready"].as_bool(), judge::reason_words(d))) {
                _ if d.map(|d| d["disk_full"] == true).unwrap_or(false) => "disk full".to_string(),
                Some((Some(true), _)) => "ready".to_string(),
                Some((Some(false), why)) if !why.is_empty() => why,
                Some((Some(false), _)) => "not ready".into(),
                _ => p.end.filter(|_| !p.p.ready).map(|e| e.title()).unwrap_or("-".into()),
            };
            let role = match d.and_then(|d| d["leader"].as_f64()).filter(|_| f.all() > 1) {
                Some(l) => if l > 0.0 { "leader" } else { "follower" },
                None => "-",
            };
            let claims = if p.p.claims.is_empty() { "none".to_string() } else { p.p.claims.join(", ") };
            let node = if p.p.node.is_empty() { "no node yet".to_string() } else { p.p.node.clone() };
            ops::Item::new(tone, vec![p.p.name.clone(), node, state.into(), p.p.restarts.to_string(), role.into(), says, claims]).tip(p.note.clone()).go(Some(ops::obj(&f.id.ctx, Kind::Pods, &f.id.ns, &p.p.name)))
        })
        .collect();
    if let Some(go) = ops::table(ui, "Pods", "click one for its logs and events", &[("Pod", 2.0), ("Node", 1.5), ("State", 1.2), ("Restarts", 0.7), ("Role", 0.8), ("It says", 1.6), ("Volume", 1.8)], &items, 40, "No pods.") {
        acts.go = Some(go);
    }
}

/// One node or a cluster, and the settings that go with it. A setting that isn't given is said to be so: the image may
/// have its own.
fn running(ui: &mut Ui, m: &Model) {
    let f = &m.f;
    let all = f.all();
    pg::panel(ui, "Mode and settings", "from its configuration and its pod");
    let why = m.conf.as_ref().err().cloned().unwrap_or_default();
    setting_row(ui, "Mode", "", f.mode.words(all).as_deref().unwrap_or("not known"), &if f.mode == Mode::Unknown { why } else { f.mode.meaning(all) });
    let yes = |v: bool| if v { "on" } else { "off" };
    if let Ok(c) = &m.conf {
        let n = |k: &str, d: u32| c.get(k).and_then(|v| v.parse::<u32>().ok()).unwrap_or(d);
        if f.mode == Mode::Cluster {
            let shards = n("cluster.num_shards", 1);
            setting_row(ui, "Shards", "", &shards.to_string(), if shards == 1 { "All data in one group, copied to every voting node." } else { "" });
            if shards > 1 {
                setting_row(
                    ui,
                    "Copies of a shard",
                    "",
                    &config::copies(c).map_or_else(|| "not known".into(), |n| n.to_string()),
                    "The leader's included, when there are enough nodes.",
                );
            }
        }
        let is = |k: &str| c.get(k).map(|v| v == "true").unwrap_or(false);
        let tls = match (is("security.tls_enabled"), is("security.mtls_enabled")) {
            (true, true) => "on, with client certificates",
            (true, false) => "on",
            _ => "off",
        };
        setting_row(ui, "Its own TLS", "", tls, if tls == "off" { "A route or proxy in front of it may still add it." } else { "" });
    }
    let e = |k: &str| f.env.get(k).map(|v| v.as_str());
    if f.mode == Mode::Single && m.edition != Some(Edition::Community) {
        let kept = e("IG_RDF_WAL_DIR").is_some() || e(config::ON_DISK).is_some();
        setting_row(ui, "Updates kept at a restart", "", if kept { "yes, on disk" } else { "not set in its pod" }, if kept { "" } else { "Without IG_RDF_WAL_DIR or a store on disk, updates are only in memory." });
    }
    setting_row(ui, "Production mode", "", e("IG_PRODUCTION").map(|v| yes(config::on(v))).unwrap_or("not set"), "When it's on, it refuses to start without a login.");
    if let Some(v) = e("IG_ES_ACL_ENFORCE") {
        setting_row(ui, "Access rules in search", "", yes(config::on(v)), "For the Elasticsearch-compatible API.");
    }
    if let Some(v) = e("ES_TEXT_ENGINE") {
        setting_row(ui, "Text search engine", "", v, "");
    }
    if let Some(v) = e("IG_RAFT_LOG_RECOVERY").filter(|_| f.mode == Mode::Cluster) {
        setting_row(ui, "When its log is damaged", "", v, if v == "truncate" { "It drops the damaged end, and only what wasn't committed." } else { "" });
    }
    if let config::Source::Map { name, .. } = &f.source {
        setting_row(ui, "Configuration", "", &format!("config map {name}"), "");
    }
}

fn setup(ui: &mut Ui, m: &Model) {
    let f = &m.f;
    pg::panel(ui, "Edition and setup", "from its pods, and its licence when it's asked");
    setting_row(ui, "Edition", "", edition_word(m), match (&m.licence, m.edition) {
        (Some(_), _) => "It said so itself.",
        (None, Some(_)) => "Told by the name of its image. Look inside to be sure.",
        _ => "Its image has a name of its own. Look inside to see.",
    });
    if let Some(l) = &m.licence {
        let meaning = if l.key { "A licence key is in use." } else if l.edition == Edition::Enterprise { "This build has no licence check." } else { "" };
        setting_row(ui, "Licence", "", &judge::licence_words(l).0, meaning);
        if let Some(to) = &l.to {
            setting_row(ui, "Licensed to", "", to, "");
        }
    }
    setting_row(ui, "Version", "", version(m).as_deref().unwrap_or("not known"), &format!("From its image, {}", image(m)));
    setting_row(ui, "Pods asked for", "", &f.want.map(|w| w.to_string()).unwrap_or_else(|| "not known".into()), "");
    setting_row(ui, "Memory limit", "", &f.memory_limit.map(bytes).unwrap_or_else(|| "none".into()), "What a pod may use before Kubernetes kills it.");
    setting_row(ui, "Graph API (SPARQL)", "", &f.http.map(|p| format!("port {p}{}", if f.https { ", HTTPS" } else { "" })).unwrap_or_else(|| "no port named".into()), if f.http.is_none() { "Without it Kubedog can't ask for the licence." } else { "" });
    setting_row(ui, "Elasticsearch-compatible API", "", &f.search.map(|p| format!("port {p}")).unwrap_or_else(|| "no port named".into()), "");
}

fn reached(ui: &mut Ui, m: &Model, acts: &mut Acts) {
    pg::panel(ui, "How it's reached", "the services that pick its pods");
    if m.f.membership_unknown {
        ui.label(
            RichText::new("Not all pods behind this Deployment are known.")
                .size(z(13.0))
                .color(TEXT_MUTED()),
        );
        if m.f.pods.is_empty() {
            return;
        }
    }
    let Some(list) = &m.services else {
        ui.label(RichText::new(if m.refused { "Not known: your account may not read services." } else { "Reading services…" }).size(z(13.0)).color(TEXT_PLACEHOLDER()));
        return;
    };
    if list.is_empty() {
        ui.label(RichText::new(if m.f.pods.is_empty() { "It has no pods to reach." } else if m.f.membership_unknown { "No service sends traffic to the pods that are known." } else { "No service sends it traffic." }).size(z(13.0)).color(TEXT_MUTED()));
    }
    for (s, doors) in list.iter().zip(&m.doors).take(6) {
        let t = ui.add(egui::Label::new(RichText::new(format!("Service {}", s.name)).size(z(12.0)).color(TEXT_SUBTLE())).sense(Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand);
        if t.on_hover_text("Open the service").clicked() {
            acts.go = Some(ops::obj(&m.f.id.ctx, Kind::Services, &m.f.id.ns, &s.name));
        }
        for (address, what) in doors {
            ui.horizontal_wrapped(|ui| {
                link::address(ui, address, address, false, link::Style::new(15.0).plain(PRIMARY_TEXT()));
                ui.label(RichText::new(what).size(z(12.0)).color(TEXT_MUTED()));
            });
        }
        if let Some(o) = &s.outside {
            ui.label(RichText::new(format!("{} from outside the cluster: {o}", s.kind)).size(z(12.0)).color(WARNING()));
        }
    }
}
