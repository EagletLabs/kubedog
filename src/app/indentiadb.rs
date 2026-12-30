//! IndentiaDB, also called IndentiaGraph (a graph database, run as pods): which there are, of which edition
//! (Enterprise, Community Edition or a Trial), whether they're up, and why one isn't. Found by the image of its pods or
//! by the `indentiagraph serve` command, whether its operator made them or not. Only after the person agrees are its
//! pods asked, without a login, for what they tell anyone: the licence, whether they're ready and why not, and the
//! metrics where those are open. Nothing that's stored in it is read, and no key or password.
//!
//! This file finds the instances, asks them, and gathers what a page needs. `judge` decides, `view` draws.

use super::pg::PgId;
use super::redis::{self, judge::Svc};
use super::*;

mod config;
mod end;
mod judge;
mod view;

use judge::{Edition, Finding, Licence, Verdict};

/// How many answers are kept for the charts (one every 15 seconds or so).
pub(super) const TRAIL: usize = 120;

/// Instances asked at once on the front page, and at most this many are looked after there.
const FRONT_BUSY: usize = 3;
const FRONT_MAX: usize = 12;

/// The ports it listens on when nothing says otherwise.
const HTTP: u16 = 7001;
const SEARCH: u16 = 9200;

const PROGRAMS: [&str; 2] = ["indentiagraph", "indentiadb"];

/// One pod of an instance.
#[derive(Clone, Debug, PartialEq)]
struct Pod {
    p: redis::Pod,
    /// What the scheduler says when no node takes it.
    note: String,
    /// When its database last stopped (seconds), when it was started again after that.
    stopped: Option<i64>,
    /// Why it stopped then, when its server said so.
    end: Option<end::End>,
}

/// One instance: the pods of one workload.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Found {
    id: PgId,
    image: String,
    pods: Vec<Pod>,
    /// The pods its workload asks for, when that's read.
    want: Option<usize>,
    /// The port of its own API; None when it only serves the Elasticsearch-compatible one.
    http: Option<u16>,
    https: bool,
    /// The port of its Elasticsearch-compatible API, when it names one.
    search: Option<u16>,
    memory_limit: Option<f64>,
    /// The operator's object that made it.
    made_by: Option<(String, String)>,
    /// Where its configuration is, the settings its pod gives it, and what they make it: one node or a cluster.
    source: config::Source,
    env: config::Conf,
    mode: config::Mode,
}

impl Found {
    fn up(&self) -> usize {
        self.pods.iter().filter(|p| p.p.ready).count()
    }
    /// How many pods there should be.
    fn all(&self) -> usize {
        self.want.unwrap_or(self.pods.len())
    }
}

/// Whether a container runs the database: `Some(true)` when it says so, `Some(false)` when it runs another command of
/// the same program (a router, a backup), None when it says neither.
fn serves(c: &Value) -> Option<bool> {
    let w = redis::tokens(c);
    let program = |t: &String| PROGRAMS.contains(&t.rsplit('/').next().unwrap_or(""));
    let word = |t: &str| !t.is_empty() && t.chars().all(|c| c.is_ascii_lowercase() || c == '-') && !t.starts_with('-');
    let mut said: Vec<&str> = w.windows(2).filter(|x| program(&x[0])).map(|x| x[1].as_str()).filter(|t| word(t)).collect();
    // Only arguments: they go to the image's own program, so another image's `serve` says nothing here.
    if judge::edition_of(c["image"].as_str().unwrap_or("")).is_some() && c["command"].as_array().map(|a| a.is_empty()).unwrap_or(true) {
        said.extend(w.first().map(|t| t.as_str()).filter(|t| word(t)));
    }
    if said.is_empty() { None } else { Some(said.contains(&"serve")) }
}

/// The container that runs the database, in a pod or in a workload's template. Of several with its image (a helper
/// next to it), the one that says it serves, else the one with ports.
fn server(p: &Value) -> Option<&Value> {
    let mine: Vec<(&Value, Option<bool>)> = p["spec"]["containers"].as_array().into_iter().flatten().map(|c| (c, serves(c))).filter(|(c, s)| *s == Some(true) || (*s != Some(false) && judge::edition_of(c["image"].as_str().unwrap_or("")).is_some())).collect();
    let ports = |c: &Value| c["ports"].as_array().map(|a| !a.is_empty()).unwrap_or(false);
    mine.iter().find(|x| x.1 == Some(true)).or(mine.iter().find(|x| ports(x.0))).or(mine.first()).map(|x| x.0)
}

/// Its ports: (its own API, over TLS, the Elasticsearch-compatible one).
fn ports_of(c: &Value) -> (Option<u16>, bool, Option<u16>) {
    let list: Vec<(&str, u16)> = c["ports"].as_array().into_iter().flatten().filter_map(|p| Some((p["name"].as_str().unwrap_or(""), p["containerPort"].as_u64()? as u16))).collect();
    let find = |names: &[&str], port: u16| list.iter().find(|p| names.contains(&p.0)).or(list.iter().find(|p| p.1 == port)).map(|p| p.1);
    let search = find(&["es", "elasticsearch"], SEARCH);
    let http = find(&["http", "https"], HTTP).or(if list.is_empty() { Some(HTTP) } else { None });
    let https = ["readinessProbe", "livenessProbe", "startupProbe"].iter().any(|p| c[*p]["httpGet"]["scheme"] == "HTTPS") || list.iter().any(|p| p.0 == "https" && Some(p.1) == http);
    (http, https, search)
}

/// The addresses a service gives: one for each of its ports, the database's own APIs first, and what answers there. A
/// headless service leads straight to the pod, so there the pod's port counts.
fn doors(s: &Value, f: &Found) -> Vec<(String, String)> {
    let (name, ns) = (s["metadata"]["name"].as_str().unwrap_or(""), s["metadata"]["namespace"].as_str().unwrap_or(""));
    let headless = s["spec"]["clusterIP"] == "None";
    let mut out: Vec<(u8, String, String)> = vec![];
    for p in s["spec"]["ports"].as_array().into_iter().flatten() {
        let Some(port) = p["port"].as_u64().map(|x| x as u16) else { continue };
        let to = match (p["targetPort"].as_u64(), p["targetPort"].as_str()) {
            (Some(n), _) => Some(n as u16),
            (_, Some("http" | "https")) => f.http,
            (_, Some("es" | "elasticsearch")) => f.search,
            (_, Some(_)) => None,
            _ => Some(port),
        };
        let (rank, what) = if to.is_some() && to == f.http {
            (0, "Graph API (SPARQL)".to_string())
        } else if to.is_some() && to == f.search {
            (1, "Elasticsearch-compatible API".to_string())
        } else {
            (2, p["name"].as_str().unwrap_or("another port").to_string())
        };
        out.push((rank, format!("{name}.{ns}.svc:{}", if headless { to.unwrap_or(port) } else { port }), what));
    }
    out.sort_by_key(|x| x.0);
    out.into_iter().map(|x| (x.1, x.2)).collect()
}

fn pod_of(p: &Value, c: &Value) -> Pod {
    let note = p["status"]["conditions"].as_array().into_iter().flatten().find(|c| c["type"] == "PodScheduled" && c["status"] == "False").and_then(|c| c["message"].as_str()).unwrap_or("").to_string();
    let status = p["status"]["containerStatuses"].as_array().into_iter().flatten().find(|s| s["name"] == c["name"]);
    let stopped = status.and_then(|s| s["lastState"]["terminated"]["finishedAt"].as_str()).and_then(kube::parse_time);
    Pod { p: redis::pod_of(p, c, redis::Role::Server), note, stopped, end: status.and_then(end::of) }
}

fn new_found(id: PgId, spec: &Value, c: &Value, want: Option<usize>, made_by: Option<(String, String)>) -> Found {
    let (http, https, search) = ports_of(c);
    Found {
        id,
        image: c["image"].as_str().unwrap_or("").to_string(),
        pods: vec![],
        want,
        http,
        https,
        search,
        memory_limit: c["resources"]["limits"]["memory"].as_str().map(resources::mem_bytes).filter(|m| *m > 0.0),
        made_by,
        source: config::source(spec, c),
        env: config::env(c),
        mode: Default::default(),
    }
}

/// The instances of a cluster: the pods of one workload together, and the workloads that have no pod (switched off by
/// 0 replicas, or none could be made). `owners` are the StatefulSets and Deployments.
fn find(ctx: &str, pods: &[Value], owners: &[&Value]) -> Vec<Found> {
    let mut out: Vec<Found> = vec![];
    let id = |ns: &str, name: &str| PgId { ctx: ctx.into(), ns: ns.into(), name: name.into() };
    let owner = |ns: &str, name: &str| owners.iter().find(|w| w["metadata"]["name"] == name && w["metadata"]["namespace"] == ns);
    for p in pods.iter().filter(|p| !matches!(p["status"]["phase"].as_str(), Some("Succeeded" | "Failed"))) {
        let Some(c) = server(p) else { continue };
        let m = &p["metadata"];
        let (ns, name) = (m["namespace"].as_str().unwrap_or(""), m["name"].as_str().unwrap_or(""));
        let o = &m["ownerReferences"][0];
        let on = o["name"].as_str().unwrap_or(name);
        let workload = match o["kind"].as_str() {
            Some("ReplicaSet") => on.rsplit_once('-').map(|x| x.0).unwrap_or(on),
            Some("Job") => continue,
            _ => on,
        };
        let id = id(ns, workload);
        let at = out.iter().position(|f| f.id == id).unwrap_or_else(|| {
            let want = owner(ns, workload).map(|w| w["spec"]["replicas"].as_u64().unwrap_or(1) as usize);
            out.push(new_found(id, &p["spec"], c, want, redis::made_by(p, workload, owners)));
            out.len() - 1
        });
        out[at].pods.push(pod_of(p, c));
    }
    for w in owners {
        let m = &w["metadata"];
        let (ns, name) = (m["namespace"].as_str().unwrap_or(""), m["name"].as_str().unwrap_or(""));
        let Some(c) = server(&w["spec"]["template"]) else { continue };
        let id = id(ns, name);
        if !out.iter().any(|f| f.id == id) {
            let made = m["ownerReferences"].as_array().into_iter().flatten().find(|o| o["controller"] == true).and_then(|o| Some((o["kind"].as_str()?.to_string(), o["name"].as_str()?.to_string())));
            out.push(new_found(id, &w["spec"]["template"]["spec"], c, Some(w["spec"]["replicas"].as_u64().unwrap_or(1) as usize), made));
        }
    }
    for f in &mut out {
        f.pods.sort_by(|a, b| a.p.name.cmp(&b.p.name));
    }
    out.sort_by(|a, b| (&a.id.ns, &a.id.name).cmp(&(&b.id.ns, &b.id.name)));
    out
}

// ---------- what its pods say ----------

/// A pod's answers: (status, body) of the licence, of readiness and of the metrics.
type Answers = Vec<(u16, String)>;

/// What's kept of them: a line for each pod, and the totals. The licence key isn't in any of these answers.
fn digest(per_pod: &[(&str, Answers)]) -> Value {
    let mut pods: Vec<Value> = vec![];
    for (name, a) in per_pod {
        let body = |i: usize| a.get(i).map(|x| (x.0, serde_json::from_str::<Value>(&x.1).unwrap_or(Value::Null))).unwrap_or((0, Value::Null));
        let (code, l) = body(0);
        let licence = (code == 200 && l["type"].is_string()).then(|| serde_json::json!({ "type": l["type"], "edition": l["edition"], "expires_at": l["expires_at"], "days_remaining": l["days_remaining"], "issued_to": l["issued_to"] }));
        let (code, r) = body(1);
        // Only its own two answers count: an older server may not know the address, or ask for a login.
        let ready = match (code, r["status"].as_str()) {
            (200, _) => Some(true),
            (503, Some("not_ready")) => Some(false),
            _ => None,
        };
        let asked = a.get(2).map(|x| x.0).unwrap_or(0);
        let ms = if asked == 200 { silo::metrics(&a[2].1) } else { vec![] };
        // Its own names carry the prefix once or twice, by version.
        let plain = |n: &str| n.trim_start_matches("indentiagraph_").to_string();
        let get = |n: &str| ms.iter().find(|m| plain(&m.0) == n).map(|m| m.2);
        let colour = |c: &str| ms.iter().find(|m| m.0 == "ig_cluster_shards_health" && silo::label(m, "color") == c).map(|m| m.2);
        pods.push(serde_json::json!({
            "name": name, "licence": licence, "ready": ready, "reasons": r["reasons"], "disk_full": r["storage"] == "disk_full", "metrics": asked,
            "leader": get("is_leader"), "size": get("cluster_size"), "lag": get("replication_lag"), "uptime": get("uptime_seconds"),
            "queries": get("queries_total"), "failed": get("queries_failed_total"), "updates": get("updates_total"),
            "green": colour("green"), "yellow": colour("yellow"), "red": colour("red"), "dead": get("ig_cluster_dead_nodes"),
        }));
    }
    let all = |k: &str| pods.iter().filter_map(|p| p[k].as_f64()).collect::<Vec<_>>();
    let sum = |k: &str| Some(all(k)).filter(|v| !v.is_empty()).map(|v| v.iter().sum::<f64>());
    let most = |k: &str| all(k).into_iter().fold(None, |a: Option<f64>, x| Some(a.map_or(x, |a| a.max(x))));
    serde_json::json!({
        "licence": pods.iter().map(|p| p["licence"].clone()).find(|l| !l.is_null()),
        "queries": sum("queries"), "failed": sum("failed"), "updates": sum("updates"), "lag": most("lag"),
        "green": most("green"), "yellow": most("yellow"), "red": most("red"), "dead": most("dead"),
        "leaders": sum("leader"),
        "open": pods.iter().any(|p| p["metrics"] == 200),
        "closed": pods.iter().any(|p| matches!(p["metrics"].as_u64(), Some(401 | 403))),
        "pods": pods,
    })
}

/// The pods that can be asked: the ready ones, and the ones that run and say they aren't ready.
fn askable(f: &Found) -> Vec<&Pod> {
    f.pods.iter().filter(|p| f.http.is_some() && (p.p.ready || p.p.state == "Not ready")).collect()
}

/// Asks each pod (six at most), without a login, for what it tells anyone.
fn fetch(k: &Kubectl, f: &Found) -> Result<String, String> {
    let (id, port) = (&f.id, f.http.unwrap_or(HTTP));
    let can = askable(f);
    let asked: Vec<&&Pod> = can.iter().take(6).collect();
    let answers: Vec<Result<Answers, String>> = std::thread::scope(|sc| {
        let hs: Vec<_> = asked
            .iter()
            .map(|p| {
                sc.spawn(move || {
                    let t = login::tunnel(k, &id.ctx, &id.ns, &format!("pod/{}", p.p.name), port)?;
                    let base = format!("{}://{}:{port}", if f.https { "https" } else { "http" }, p.p.name);
                    login::get(&login::Auth::None, &base, &t, &["/_license", "/ready", "/metrics"].map(String::from), None)
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("failed".into()))).collect()
    });
    let mut errors: Vec<String> = vec![];
    let mut got: Vec<(&str, Answers)> = vec![];
    for (p, a) in asked.iter().zip(answers) {
        match a {
            Ok(a) => got.push((p.p.name.as_str(), a)),
            Err(e) => errors.push(format!("{}: {e}", p.p.name)),
        }
    }
    let mut out = digest(&got);
    out["unasked"] = can.len().saturating_sub(asked.len()).into();
    out["errors"] = errors.into();
    Ok(out.to_string())
}

/// For the charts of the older kind: queries so far, and how far a copy is behind.
pub(super) fn reading(v: &Value) -> (f64, f64) {
    (v["queries"].as_f64().unwrap_or(0.0), v["lag"].as_f64().unwrap_or(0.0))
}

// ---------- the page ----------

/// Everything a page says about one instance, gathered once so drawing borrows nothing of the app.
struct Model {
    /// The settings of its configuration file, or why they aren't known.
    conf: Result<config::Conf, String>,
    /// For each of `services`, the addresses it gives: (address, what answers there).
    doors: Vec<Vec<(String, String)>>,
    f: Found,
    edition: Option<Edition>,
    /// What it said of its licence, when it was asked.
    licence: Option<Licence>,
    allowed: bool,
    error: Option<String>,
    data: Option<Value>,
    /// Queries a second: now, and over time.
    rate: Option<f64>,
    rates: Vec<f64>,
    found: Vec<Finding>,
    verdict: Verdict,
    /// The services that pick its pods; None when services aren't read.
    services: Option<Vec<Svc>>,
    refused: bool,
}

impl KubedogApp {
    fn idbs(&self, ctx: &str) -> Vec<Found> {
        let items = |k: Kind| self.lists.get(&Self::list_key(ctx, k)).map(|l| l.items.iter().collect::<Vec<_>>()).unwrap_or_default();
        // Workloads often come in before the pods: without the pods, each would seem to have none.
        let Some(pods) = self.lists.get(&Self::list_key(ctx, Kind::Pods)).filter(|l| l.fetched.is_some()) else { return vec![] };
        let owners: Vec<&Value> = if pods.error.is_some() { vec![] } else { items(Kind::StatefulSets).into_iter().chain(items(Kind::Deployments)).collect() };
        find(ctx, &pods.items, &owners)
    }

    /// Whether the open clusters have an IndentiaDB among their pods.
    pub(super) fn has_idb(&self) -> bool {
        let gen: u64 = self.active.iter().map(|c| self.lists.get(&Self::list_key(c, Kind::Pods)).map(|l| l.gen).unwrap_or(0)).sum::<u64>() + 1;
        let (at, yes) = self.idb_seen.get();
        if at == gen {
            return yes;
        }
        let yes = self.active.iter().any(|c| self.lists.get(&Self::list_key(c, Kind::Pods)).map(|l| l.items.iter().any(|p| server(p).is_some() && !matches!(p["status"]["phase"].as_str(), Some("Succeeded" | "Failed")))).unwrap_or(false));
        self.idb_seen.set((gen, yes));
        yes
    }

    fn idb_key(id: &PgId) -> String {
        format!("idb|{}|{}|{}", id.ctx, id.ns, id.name)
    }

    fn idb_found(&self, id: &PgId) -> Option<Found> {
        self.idbs(&id.ctx).into_iter().find(|f| f.id == *id)
    }

    /// The instances the page shows (the open clusters, the namespaces and the search).
    fn idb_shown(&self) -> Vec<Found> {
        let search = self.search_words();
        let mut out = vec![];
        for c in self.active.iter().filter(|c| self.ctx_shown(c)) {
            out.extend(self.idbs(c).into_iter().filter(|f| {
                let edition = judge::edition_of(&f.image).map(|e| e.word().to_lowercase()).unwrap_or_default();
                self.ns_ok(&f.id.ns) && (search.is_empty() || f.id.name.contains(&search) || f.id.ns.contains(&search) || edition.contains(&search))
            }));
        }
        out
    }

    /// What the AI gets about the page: which instances there are, their edition and what Kubedog's checks say, in
    /// Kubedog's own words. Not who a licence is for, and nothing of what is stored.
    pub(super) fn idb_facts(&self, shown: &[String]) -> Vec<String> {
        let mut out = vec![];
        for f in shown.iter().flat_map(|c| self.idbs(c)) {
            if !self.ns_ok(&f.id.ns) || self.idb_sel.as_ref().map(|i| *i != f.id).unwrap_or(false) {
                continue;
            }
            let m = self.idb_model(f);
            let edition = m.edition.map(|e| format!(" ({})", e.word())).unwrap_or_default();
            out.push(format!("IndentiaDB {}{edition} in {}: {}, {} of {} pods ready{}", m.f.id.name, m.f.id.ns, m.verdict.state.word(), m.f.up(), m.f.all(), m.f.mode.words(m.f.all()).map(|w| format!(", {w}")).unwrap_or_default()));
            out.extend(m.found.iter().filter(|c| matches!(c.tone, Tone::Danger | Tone::Warning)).map(|c| format!("IndentiaDB {}: {}", m.f.id.name, c.title)));
        }
        out
    }

    /// The settings of its configuration file, or why they aren't known.
    fn idb_conf(&self, f: &Found) -> Result<config::Conf, String> {
        match &f.source {
            config::Source::Image => Err("Its configuration is in the image, where Kubedog doesn't look.".into()),
            config::Source::Other => Err("Its configuration isn't in a config map.".into()),
            config::Source::Map { name, key } => match self.refs(&f.id.ctx, Kind::ConfigMaps, &f.id.ns) {
                None => Err(self.missing(&f.id.ctx, Kind::ConfigMaps).map(|w| format!("Not known: {w}.")).unwrap_or_default()),
                Some(l) => l.into_iter().find(|m| m["metadata"]["name"] == name.as_str()).and_then(|m| m["data"][key].as_str()).map(config::read).ok_or_else(|| format!("Config map {name} has no {key}.")),
            },
        }
    }

    fn idb_model(&self, mut f: Found) -> Model {
        let key = Self::idb_key(&f.id);
        let s = self.served.get(&key);
        let trail: &[(i64, Value)] = s.map(|s| &s.trail[..]).unwrap_or(&[]);
        let data = s.and_then(|s| s.data.clone());
        let licence = data.as_ref().and_then(|d| judge::licence(&d["licence"]));
        let edition = licence.as_ref().map(|l| l.edition).or_else(|| judge::edition_of(&f.image));
        let conf = self.idb_conf(&f);
        f.mode = config::mode(edition, conf.as_ref().ok());
        let behind: Option<Vec<&Value>> = self.refs(&f.id.ctx, Kind::Services, &f.id.ns).map(|l| l.into_iter().filter(|s| s["spec"]["selector"].as_object().map(|m| !m.is_empty()).unwrap_or(false) && f.pods.iter().any(|p| podnet::selector_matches(&s["spec"]["selector"], &p.p.labels))).collect());
        let doors = behind.iter().flatten().map(|s| doors(s, &f)).collect();
        let services = behind.map(|l| l.into_iter().map(|s| redis::service_of(s, f.http.or(f.search).unwrap_or(HTTP))).collect::<Vec<_>>());
        let found = judge::findings(&f, edition, licence.as_ref(), data.as_ref(), services.as_deref(), kube::now_secs());
        let verdict = judge::verdict(&f, &found);
        Model {
            conf,
            doors,
            edition,
            licence,
            allowed: self.login_allowed(&key),
            error: s.and_then(|s| s.error.clone()),
            data,
            rate: redis::judge::rate_now(trail, "queries"),
            rates: redis::judge::rate_series(trail, "queries"),
            found,
            verdict,
            refused: services.is_none() && self.refused(&f.id.ctx, Kind::Services),
            services,
            f,
        }
    }

    pub(super) fn refresh_idb(&mut self, force: bool) {
        let open = self.idb_sel.clone().and_then(|id| self.idb_found(&id));
        // A picture asks nothing: made-up answers from the file in KUBEDOG_SHOT_IDB (`{"<name>": answer}`), once.
        if self.screenshot.is_some() {
            let Some(all) = std::env::var("KUBEDOG_SHOT_IDB").ok().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { return };
            for f in open.map(|f| vec![f]).unwrap_or_else(|| self.idb_shown()) {
                let key = Self::idb_key(&f.id);
                if all[&f.id.name].is_object() && !self.served.contains_key(&key) {
                    self.on_served(&key, &Ok(all[&f.id.name].to_string()));
                }
            }
            return;
        }
        if let Some(f) = open {
            if !askable(&f).is_empty() {
                self.serve(&Self::idb_key(&f.id), force, move |k| fetch(k, &f));
            }
            return;
        }
        // The front page: every instance the person allowed, a few at a time and not too often.
        for f in self.idb_shown().into_iter().filter(|f| !askable(f).is_empty() && self.login_allowed(&Self::idb_key(&f.id))).take(FRONT_MAX).collect::<Vec<_>>() {
            let key = Self::idb_key(&f.id);
            let busy = self.served.iter().filter(|(k, s)| k.starts_with("idb|") && s.loading).count();
            let recent = self.served.get(&key).map(|s| s.loading || s.fetched.map(|t| t.elapsed() < Duration::from_secs(30)).unwrap_or(false)).unwrap_or(false);
            if busy < FRONT_BUSY && (!recent || force) {
                self.serve(&key, force, move |k| fetch(k, &f));
            }
        }
    }

    /// The IndentiaDB page: the instances, then the operator's own objects.
    pub(super) fn idb_front(&mut self, ui: &mut Ui, op: &powers::Op) -> Option<podxray::Go> {
        let mut models: Vec<Model> = self.idb_shown().into_iter().map(|f| self.idb_model(f)).collect();
        models.sort_by_key(|m| m.verdict.state.rank());
        if models.is_empty() {
            let why = self.active.iter().filter(|c| self.ctx_shown(c)).find_map(|c| self.missing(c, Kind::Pods)).unwrap_or_else(|| "No pod runs IndentiaDB, in the namespaces that are shown.".into());
            work::said(ui, &why, TEXT_SUBTLE());
        } else if let Some(id) = view::front(ui, &models, self.active.len() > 1) {
            self.idb_sel = Some(id);
            self.refresh_current(false);
        }
        let kinds: Vec<&str> = op.find.iter().chain(op.more).copied().filter(|k| self.kind_items(k).map(|x| !x.2.is_empty()).unwrap_or(false)).collect();
        if kinds.is_empty() {
            return None;
        }
        dash::section(ui, "Made by the operator", "the operator's own objects; the databases it made are on the cards above");
        let mut go = None;
        for k in kinds {
            go = self.kind_table(ui, k).or(go);
        }
        go
    }

    /// An instance's own page.
    pub(super) fn idb_detail(&mut self, ui: &mut Ui, id: &PgId) {
        if self.super_back(ui, id, "IndentiaDB") {
            self.idb_sel = None;
            return;
        }
        let Some(f) = self.idb_found(id) else {
            ui.label(RichText::new("It isn't there any more, or isn't read yet.").color(TEXT_SUBTLE()));
            return;
        };
        let key = Self::idb_key(id);
        let m = self.idb_model(f);
        let mut acts = view::Acts::default();
        view::top(ui, &m, &mut acts);
        if acts.forget {
            self.allow_login(&key, false);
            return;
        }
        ui.add_space(6.0);
        egui::ScrollArea::vertical().id_salt("idb-page").auto_shrink([false, false]).show(ui, |ui| {
            if !m.allowed && !askable(&m.f).is_empty() {
                self.login_card(ui, &key, &id.name, "Kubedog asks its pods, without a login, for what they tell anyone: the edition and licence, whether each is ready and why not, and its metrics where those are open. It never runs a query and never reads what is stored.", false);
            }
            view::body(ui, &m, &mut acts);
            ui.add_space(16.0);
        });
        if let Some(go) = acts.go.take() {
            let sel = Selected { ctx: id.ctx.clone(), kind: Kind::Pods, ns: id.ns.clone(), name: m.f.pods.first().map(|p| p.p.name.clone()).unwrap_or_default() };
            self.follow(go, &sel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pod(name: &str, owner: (&str, &str), containers: Value) -> Value {
        json!({ "metadata": { "name": name, "namespace": "shop", "ownerReferences": [{ "kind": owner.0, "name": owner.1, "apiVersion": "apps/v1" }] }, "spec": { "containers": containers }, "status": { "phase": "Running", "conditions": [{ "type": "Ready", "status": "True" }] } })
    }

    #[test]
    fn found_by_image_or_command_and_not_its_helpers() {
        let pods = [
            pod("graph-0", ("StatefulSet", "graph"), json!([
                { "name": "pruner", "image": "r.example/x/indentiagraph:1", "command": ["sh", "-c", "sleep 1"] },
                { "name": "db", "image": "r.example/x/indentiagraph:1", "args": ["serve", "--config", "/c.toml"], "ports": [{ "name": "http", "containerPort": 7001 }, { "name": "es", "containerPort": 9200 }] },
            ])),
            pod("graph-1", ("StatefulSet", "graph"), json!([{ "name": "db", "image": "r.example/x/indentiagraph:1", "command": ["sh", "-c", "exec indentiagraph serve --config /c.toml"] }])),
            pod("free-5d9-x", ("ReplicaSet", "free-5d9"), json!([{ "name": "db", "image": "ghcr.io/indentiaplatform/indentiadb:2" }])),
            pod("own-0", ("StatefulSet", "own"), json!([{ "name": "db", "image": "r.example/my-graph:1", "command": ["/usr/bin/indentiagraph", "serve"] }])),
            // Not a database: the operator, the documentation, a router and a job.
            pod("op-1-a", ("ReplicaSet", "op-1"), json!([{ "name": "op", "image": "r.example/indentiagraph-operator:1" }])),
            pod("docs-1-a", ("ReplicaSet", "docs-1"), json!([{ "name": "docs", "image": "r.example/indentiadb-docs:1" }])),
            pod("router-1-a", ("ReplicaSet", "router-1"), json!([{ "name": "r", "image": "r.example/indentiagraph:1", "args": ["tenant-router"] }])),
            pod("load-x", ("Job", "load"), json!([{ "name": "l", "image": "r.example/indentiagraph:1" }])),
        ];
        let off = json!({ "metadata": { "name": "off", "namespace": "shop" }, "spec": { "replicas": 0, "template": { "spec": { "containers": [{ "name": "db", "image": "indentiadb-trial:1" }] } } } });
        let graph = json!({ "metadata": { "name": "graph", "namespace": "shop" }, "spec": { "replicas": 3, "template": pods[0].clone() } });
        let f = find("c", &pods, &[&off, &graph]);
        assert_eq!(f.iter().map(|f| f.id.name.as_str()).collect::<Vec<_>>(), ["free", "graph", "off", "own"]);
        assert_eq!((f[1].pods.len(), f[1].want, f[1].http, f[1].search), (2, Some(3), Some(7001), Some(9200)));
        assert_eq!((f[2].pods.len(), f[2].want), (0, Some(0)));
    }

    #[test]
    fn another_programs_serve_is_not_ours() {
        let c = |image: &str, command: &[&str], args: &[&str]| json!({ "image": image, "command": command, "args": args });
        assert_eq!(serves(&c("example/tiles:v1", &[], &["serve", "/"])), None);
        assert_eq!(serves(&c("example/indentiagraph:1", &[], &["serve"])), Some(true));
        assert_eq!(serves(&c("example/indentiagraph:1", &[], &["backup"])), Some(false));
        assert_eq!(serves(&c("example/own-build:1", &["/usr/bin/indentiagraph"], &["serve"])), Some(true));
        assert!(server(&json!({ "spec": { "containers": [c("example/tiles:v1", &[], &["serve", "/"])] } })).is_none());
    }

    #[test]
    fn every_port_of_a_service_is_an_address() {
        let c = json!({ "image": "indentiagraph:1", "ports": [{ "name": "http", "containerPort": 7001 }, { "name": "es", "containerPort": 9200 }, { "name": "raft", "containerPort": 7002 }] });
        let f = new_found(PgId { ctx: "c".into(), ns: "shop".into(), name: "graph".into() }, &Value::Null, &c, Some(1), None);
        let svc = |ip: &str, ports: Value| json!({ "metadata": { "name": "graph", "namespace": "shop" }, "spec": { "clusterIP": ip, "ports": ports } });
        let (graph, search) = ("Graph API (SPARQL)".to_string(), "Elasticsearch-compatible API".to_string());
        assert_eq!(doors(&svc("10.0.0.1", json!([{ "name": "es", "port": 9200, "targetPort": "es" }, { "name": "http", "port": 80, "targetPort": "http" }])), &f), [("graph.shop.svc:80".to_string(), graph.clone()), ("graph.shop.svc:9200".into(), search)]);
        assert_eq!(doors(&svc("None", json!([{ "name": "raft", "port": 7002 }, { "name": "http", "port": 80, "targetPort": 7001 }])), &f), [("graph.shop.svc:7001".to_string(), graph), ("graph.shop.svc:7002".into(), "raft".into())]);
    }

    #[test]
    fn waits_for_the_pods() {
        let mut a = KubedogApp::new(egui::Context::default(), Some("none".into()));
        let w = json!({ "metadata": { "name": "graph", "namespace": "shop" }, "spec": { "replicas": 1, "template": { "spec": { "containers": [{ "name": "db", "image": "indentiagraph:1" }] } } } });
        a.lists.insert(KubedogApp::list_key("c", Kind::StatefulSets), ListState { fetched: Some(Instant::now()), items: vec![w], ..Default::default() });
        a.lists.insert(KubedogApp::list_key("c", Kind::Pods), ListState::default());
        assert!(a.idbs("c").is_empty(), "the pods aren't read yet");
        a.lists.insert(KubedogApp::list_key("c", Kind::Pods), ListState { fetched: Some(Instant::now()), error: Some("forbidden".into()), ..Default::default() });
        assert!(a.idbs("c").is_empty(), "the pods may not be read");
        a.lists.insert(KubedogApp::list_key("c", Kind::Pods), ListState { fetched: Some(Instant::now()), ..Default::default() });
        assert_eq!(a.idbs("c").len(), 1);
    }

    #[test]
    fn ports_and_tls() {
        assert_eq!(ports_of(&json!({})), (Some(7001), false, None));
        assert_eq!(ports_of(&json!({ "ports": [{ "name": "es", "containerPort": 9200 }] })), (None, false, Some(9200)));
        assert_eq!(ports_of(&json!({ "ports": [{ "name": "http", "containerPort": 8080 }], "readinessProbe": { "httpGet": { "scheme": "HTTPS" } } })), (Some(8080), true, None));
    }

    #[test]
    fn what_the_pods_answer() {
        let licence = r#"{"type":"trial","expires_at":"2027-01-10","days_remaining":11,"issued_to":"Shop","edition":"enterprise"}"#;
        let metrics = "indentiagraph_indentiagraph_queries_total 40\nindentiagraph_is_leader 1\nig_cluster_shards_health{color=\"red\"} 2\n";
        let d = digest(&[
            ("a", vec![(200, licence.into()), (200, r#"{"status":"ready"}"#.into()), (200, metrics.into())]),
            ("b", vec![(404, String::new()), (503, r#"{"status":"not_ready","reasons":["index_loading"]}"#.into()), (401, String::new())]),
        ]);
        assert_eq!((d["licence"]["type"].as_str(), d["queries"].as_f64(), d["leaders"].as_f64(), d["red"].as_f64()), (Some("trial"), Some(40.0), Some(1.0), Some(2.0)));
        assert_eq!((&d["open"], &d["closed"], &d["pods"][1]["ready"], &d["pods"][1]["reasons"][0]), (&json!(true), &json!(true), &json!(false), &json!("index_loading")));
    }
}
