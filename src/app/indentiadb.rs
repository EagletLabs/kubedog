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
use std::sync::{Arc, Weak};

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
    uid: String,
    owner: Option<Value>,
    api: Api,
    /// The run of its server: another one after a restart. The count is in `p`.
    run: Option<String>,
    /// It's being deleted.
    leaving: bool,
    /// What the scheduler says when no node takes it.
    note: String,
    /// When its database last stopped (seconds), when it was started again after that.
    stopped: Option<i64>,
    /// Why it stopped then, when its server said so.
    end: Option<end::End>,
}

/// Keep the display name separate from the identity that grants access.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Id {
    object: PgId,
    kind: String,
    uid: String,
}

impl std::ops::Deref for Id {
    type Target = PgId;
    fn deref(&self) -> &PgId {
        &self.object
    }
}

fn controller(m: &Value) -> Option<&Value> {
    m["ownerReferences"]
        .as_array()?
        .iter()
        .find(|r| r["controller"] == true)
}

/// One instance: the pods of one workload.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Found {
    id: Id,
    image: String,
    pods: Vec<Pod>,
    /// The pods its workload asks for, when that's read.
    want: Option<usize>,
    membership_unknown: bool,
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
    let explicit = c["command"].as_array().is_some_and(|a| !a.is_empty());
    if explicit && !w.first().is_some_and(program) {
        // A shell may launch the server. An arbitrary command mentioning it (echo, sleep, etc.) is a helper.
        let shell = w
            .first()
            .is_some_and(|s| matches!(s.rsplit('/').next(), Some("sh" | "bash" | "ash")));
        return Some(
            shell
                && w.windows(2).enumerate().any(|(i, pair)| {
                    i > 0
                        && matches!(
                            w[i - 1].as_str(),
                            "-c" | "-ec" | "-lc" | "exec" | "&&" | ";"
                        )
                        && program(&pair[0])
                        && pair[1] == "serve"
                }),
        );
    }
    let word = |t: &str| !t.is_empty() && t.chars().all(|c| c.is_ascii_lowercase() || c == '-') && !t.starts_with('-');
    let mut said: Vec<&str> = w.windows(2).filter(|x| program(&x[0])).map(|x| x[1].as_str()).filter(|t| word(t)).collect();
    // Only arguments: they go to the image's own program, so another image's `serve` says nothing here.
    if !explicit && judge::edition_of(c["image"].as_str().unwrap_or("")).is_some() {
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
    let list: Vec<(&str, u16)> = c["ports"].as_array().into_iter().flatten().filter(|p| tcp(p)).filter_map(|p| Some((p["name"].as_str().unwrap_or(""), u16::try_from(p["containerPort"].as_u64()?).ok()?))).collect();
    let find = |names: &[&str], port: u16| list.iter().find(|p| names.contains(&p.0)).or(list.iter().find(|p| p.1 == port)).map(|p| p.1);
    let search = find(&["es", "elasticsearch"], SEARCH);
    let http = find(&["http", "https"], HTTP).or(if list.is_empty() { Some(HTTP) } else { None });
    let https = ["readinessProbe", "livenessProbe", "startupProbe"].iter().any(|p| c[*p]["httpGet"]["scheme"] == "HTTPS") || list.iter().any(|p| p.0 == "https" && Some(p.1) == http);
    (http, https, search)
}

#[derive(Clone, Debug, PartialEq)]
struct Api {
    http: Option<u16>,
    https: bool,
    search: Option<u16>,
    names: HashMap<String, u16>,
}

impl Api {
    fn new(c: &Value) -> Self {
        let (http, https, search) = ports_of(c);
        let names = c["ports"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| tcp(p))
            .filter_map(|p| {
                Some((
                    p["name"].as_str()?.to_owned(),
                    u16::try_from(p["containerPort"].as_u64()?).ok()?,
                ))
            })
            .collect();
        Self {
            http,
            https,
            search,
            names,
        }
    }

    fn target(&self, port: &Value) -> Option<u16> {
        if !tcp(port) {
            return None;
        }
        let target = &port["targetPort"];
        let n = if let Some(name) = target.as_str() {
            *self.names.get(name)?
        } else {
            u16::try_from(if target.is_null() {
                port["port"].as_u64()?
            } else {
                target.as_u64()?
            })
            .ok()?
        };
        (Some(n) == self.http || Some(n) == self.search).then_some(n)
    }
}

fn tcp(p: &Value) -> bool {
    p["protocol"].is_null() || p["protocol"] == "TCP"
}

/// Addresses that target a database API on this pod, with the graph API first. A
/// headless service leads straight to the pod, so there the pod's port counts.
fn doors(s: &Value, f: &Api) -> Vec<(String, String)> {
    let (name, ns) = (s["metadata"]["name"].as_str().unwrap_or(""), s["metadata"]["namespace"].as_str().unwrap_or(""));
    let headless = s["spec"]["clusterIP"] == "None";
    let mut out: Vec<(u8, String, String)> = vec![];
    for p in s["spec"]["ports"].as_array().into_iter().flatten() {
        let Some(port) = p["port"].as_u64().map(|x| x as u16) else { continue };
        let Some(target) = f.target(p) else { continue };
        let (rank, what) = if Some(target) == f.http {
            (0, "Graph API (SPARQL)".to_string())
        } else {
            (1, "Elasticsearch-compatible API".to_string())
        };
        out.push((
            rank,
            format!("{name}.{ns}.svc:{}", if headless { target } else { port }),
            what,
        ));
    }
    out.sort_by_key(|x| x.0);
    out.into_iter().map(|x| (x.1, x.2)).collect()
}

fn pod_of(p: &Value, c: &Value) -> Pod {
    let note = p["status"]["conditions"].as_array().into_iter().flatten().find(|c| c["type"] == "PodScheduled" && c["status"] == "False").and_then(|c| c["message"].as_str()).unwrap_or("").to_string();
    let status = p["status"]["containerStatuses"].as_array().into_iter().flatten().find(|s| s["name"] == c["name"]);
    let stopped = status.and_then(|s| s["lastState"]["terminated"]["finishedAt"].as_str()).and_then(kube::parse_time);
    Pod {
        uid: p["metadata"]["uid"].as_str().unwrap_or_default().into(),
        owner: controller(&p["metadata"]).cloned(),
        api: Api::new(c),
        run: status
            .and_then(|s| s["containerID"].as_str())
            .map(String::from),
        leaving: !p["metadata"]["deletionTimestamp"].is_null(),
        p: redis::pod_of(p, c, redis::Role::Server),
        note,
        stopped,
        end: status.and_then(end::of),
    }
}

fn new_found(
    id: Id,
    spec: &Value,
    c: &Value,
    want: Option<usize>,
    made_by: Option<(String, String)>,
) -> Found {
    let (http, https, search) = ports_of(c);
    Found {
        id,
        image: c["image"].as_str().unwrap_or("").to_string(),
        pods: vec![],
        want,
        membership_unknown: false,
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

/// Follow only controller references. An unread ReplicaSet stays separate, even if its name looks generated.
fn find(ctx: &str, pods: &[Value], owners: &[(&str, &Value)]) -> Vec<Found> {
    let mut out: Vec<Found> = vec![];
    let id = |ns: &str, kind: &str, m: &Value| Id {
        object: PgId {
            ctx: ctx.into(),
            ns: ns.into(),
            name: m["name"].as_str().unwrap_or_default().into(),
        },
        kind: kind.into(),
        uid: m["uid"].as_str().unwrap_or_default().into(),
    };
    let mut by_id = HashMap::new();
    for &(kind, w) in owners {
        let m = &w["metadata"];
        by_id.insert(id(m["namespace"].as_str().unwrap_or_default(), kind, m), w);
    }
    let parent = |ns: &str, m: &Value| {
        let r = controller(m)?;
        let kind = r["kind"].as_str()?;
        if !r["apiVersion"].as_str()?.starts_with("apps/")
            || !matches!(
                kind,
                "ReplicaSet" | "StatefulSet" | "Deployment" | "DaemonSet"
            )
        {
            return None;
        }
        r["uid"].as_str().filter(|s| !s.is_empty())?;
        r["name"].as_str()?;
        Some(id(ns, kind, r))
    };
    let replicas = |w: &Value| w["spec"]["replicas"].as_u64().unwrap_or(1) as usize;
    let made = |w: &Value| {
        controller(&w["metadata"])
            .and_then(|o| Some((o["kind"].as_str()?.into(), o["name"].as_str()?.into())))
    };
    let mut index = HashMap::new();
    for p in pods.iter().filter(|p| !matches!(p["status"]["phase"].as_str(), Some("Succeeded" | "Failed"))) {
        let m = &p["metadata"];
        if controller(m).is_some_and(|o| o["kind"] == "Job") {
            continue;
        }
        let Some(c) = server(p) else { continue };
        let ns = m["namespace"].as_str().unwrap_or_default();
        let mut workload = parent(ns, m).unwrap_or_else(|| id(ns, "Pod", m));
        if workload.kind == "ReplicaSet" {
            if let Some(dep) = by_id
                .get(&workload)
                .and_then(|rs| parent(ns, &rs["metadata"]))
                .filter(|o| o.kind == "Deployment")
            {
                workload = dep;
            }
        }
        let at = *index.entry(workload.clone()).or_insert_with(|| {
            let w = by_id.get(&workload).copied();
            out.push(new_found(
                workload,
                &p["spec"],
                c,
                w.map(replicas),
                w.and_then(made),
            ));
            out.len() - 1
        });
        out[at].pods.push(pod_of(p, c));
    }
    for (id, w) in by_id {
        if index.contains_key(&id)
            || (id.kind == "ReplicaSet" && controller(&w["metadata"]).is_some())
        {
            continue;
        }
        if let Some(c) = server(&w["spec"]["template"]) {
            out.push(new_found(
                id,
                &w["spec"]["template"]["spec"],
                c,
                Some(replicas(w)),
                made(w),
            ));
        }
    }
    for f in &mut out {
        f.pods.sort_by(|a, b| a.p.name.cmp(&b.p.name));
    }
    out.sort_by(|a, b| {
        (&a.id.ns, &a.id.name, &a.id.kind, &a.id.uid)
            .cmp(&(&b.id.ns, &b.id.name, &b.id.kind, &b.id.uid))
    });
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
        let licence = (code == 200 && judge::licence(&l).is_some()).then(|| serde_json::json!({ "type": l["type"], "edition": l["edition"], "expires_at": l["expires_at"], "days_remaining": l["days_remaining"], "issued_to": l["issued_to"] }));
        let (code, r) = body(1);
        // Only its own two answers count: an older server may not know the address, or ask for a login.
        let ready = match (code, r["status"].as_str()) {
            (200, Some("ready")) => Some(true),
            (503, Some("not_ready")) => Some(false),
            _ => None,
        };
        let asked = a.get(2).map(|x| x.0).unwrap_or(0);
        let ms = if asked == 200 && !a[2].1.trim_start().starts_with('<') {
            silo::metrics(&a[2].1)
        } else {
            vec![]
        };
        let ms: Vec<_> = ms
            .into_iter()
            .filter(|(name, _, v)| {
                v.is_finite()
                    && *v >= 0.0
                    && (matches!(
                        name.as_str(),
                        "ig_cluster_shards_health" | "ig_cluster_dead_nodes"
                    ) || name.strip_prefix("indentiagraph_").is_some_and(|n| {
                        matches!(
                            n.trim_start_matches("indentiagraph_"),
                            "is_leader"
                                | "cluster_size"
                                | "replication_lag"
                                | "uptime_seconds"
                                | "queries_total"
                                | "queries_failed_total"
                                | "updates_total"
                        )
                    }))
            })
            .collect();
        let asked = (asked != 200 || !ms.is_empty()).then_some(asked);
        let r = if ready.is_some() { r } else { Value::Null };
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
        "licence": pods.iter().map(|p| &p["licence"]).filter(|l| !l.is_null()).min_by_key(|l| judge::licence(l).and_then(|l| l.expiry).unwrap_or(i64::MAX)),
        "queries": sum("queries"), "failed": sum("failed"), "updates": sum("updates"), "lag": most("lag"),
        "green": most("green"), "yellow": most("yellow"), "red": most("red"), "dead": most("dead"),
        "leaders": sum("leader"),
        "open": pods.iter().any(|p| p["metrics"] == 200).then_some(true),
        "closed": pods.iter().any(|p| matches!(p["metrics"].as_u64(), Some(401 | 403))),
        "pods": pods,
    })
}

impl Pod {
    /// A ready one, or one that runs and says it isn't ready.
    fn askable(&self) -> bool {
        !self.uid.is_empty()
            && !self.leaving
            && self.api.http.is_some()
            && (self.p.ready || self.p.state == "Not ready")
    }

    /// Whether what one of them said still holds for the other: the same run of the same server, at the same address,
    /// that can still be asked (or still can't).
    fn same_target(&self, o: &Pod) -> bool {
        self.uid == o.uid
            && self.p.name == o.p.name
            && self.owner == o.owner
            && self.api == o.api
            && self.p.container == o.p.container
            && self.run == o.run
            && self.p.restarts == o.p.restarts
            && self.askable() == o.askable()
    }
}

/// The pods that can be asked.
fn askable(f: &Found) -> Vec<&Pod> {
    f.pods
        .iter()
        .filter(|p| !f.id.uid.is_empty() && p.askable())
        .collect()
}

// Port-forward takes a name only. Check both sides of tunnel setup, before sending any HTTP.
fn check_target(
    id: &Id,
    pod: &Pod,
    mut read: impl FnMut(&str, &str) -> Result<Value, String>,
) -> Result<(), String> {
    let changed = "The pod or its controller changed. Refresh the list.";
    let current = read("pods", &pod.p.name)?;
    let meta = &current["metadata"];
    if !server(&current)
        .map(|c| pod_of(&current, c))
        .is_some_and(|now| now.askable() && now.same_target(pod))
    {
        return Err(changed.into());
    }
    if id.kind == "Pod" {
        return (id.uid == pod.uid)
            .then_some(())
            .ok_or_else(|| changed.into());
    }
    let mut owner = controller(meta).ok_or(changed)?.clone();
    if owner["kind"] == "ReplicaSet" {
        let rs = read("replicasets.apps", owner["name"].as_str().ok_or(changed)?)?;
        let m = &rs["metadata"];
        if m["uid"] != owner["uid"] || !m["deletionTimestamp"].is_null() {
            return Err(changed.into());
        }
        if let Some(parent) = controller(m) {
            if parent["kind"] != "Deployment"
                || !parent["apiVersion"]
                    .as_str()
                    .is_some_and(|v| v.starts_with("apps/"))
            {
                return Err(changed.into());
            }
            owner = parent.clone();
        }
    }
    if owner["kind"] != id.kind || owner["name"] != id.name || owner["uid"] != id.uid {
        return Err(changed.into());
    }
    let kind = match id.kind.as_str() {
        "ReplicaSet" => return Ok(()),
        "StatefulSet" => "statefulsets.apps",
        "Deployment" => "deployments.apps",
        "DaemonSet" => "daemonsets.apps",
        _ => return Err(changed.into()),
    };
    let root = read(kind, &id.name)?;
    let m = &root["metadata"];
    if m["uid"] != id.uid || !m["deletionTimestamp"].is_null() {
        return Err(changed.into());
    }
    Ok(())
}

/// One request after the other, each only while `alive` says yes. One that gives nothing counts as status 0; it's an
/// error when none gives anything.
fn ask_each(
    paths: &[&str],
    alive: &dyn Fn() -> bool,
    mut get: impl FnMut(&str) -> Result<Answers, String>,
) -> Result<Answers, String> {
    let mut out: Answers = vec![];
    let mut why = None;
    for p in paths {
        if !alive() {
            return Err(login::ENDED.into());
        }
        let got = get(p).and_then(|a| a.into_iter().next().ok_or_else(|| "no answer".into()));
        out.push(got.unwrap_or_else(|e| {
            why.get_or_insert(e);
            (0, String::new())
        }));
    }
    match why {
        _ if !alive() => Err(login::ENDED.into()),
        Some(e) if out.iter().all(|a| a.0 == 0) => Err(e),
        _ => Ok(out),
    }
}

/// Asks each pod (six at most), without a login, for what it tells anyone.
fn fetch(k: &Kubectl, f: &Found, ticket: &Weak<()>) -> Result<String, String> {
    let id = &f.id;
    let can = askable(f);
    let asked: Vec<&&Pod> = can.iter().take(6).collect();
    // The app drops the ticket when access ends or what's asked isn't the same any more.
    let alive = &|| ticket.strong_count() > 0;
    let answers: Vec<Result<Answers, String>> = std::thread::scope(|sc| {
        let hs: Vec<_> = asked
            .iter()
            .map(|p| {
                sc.spawn(move || {
                    let verify = || {
                        check_target(id, p, |kind, name| {
                            if !alive() {
                                return Err(login::ENDED.into());
                            }
                            let args = [
                                "--context",
                                &id.ctx,
                                "-n",
                                &id.ns,
                                "get",
                                kind,
                                name,
                                "-o",
                                "json",
                                "--request-timeout=10s",
                            ]
                            .map(String::from);
                            let text = k.run(&args)?;
                            serde_json::from_str(&text)
                                .map_err(|_| "Could not verify pod ownership.".into())
                        })
                    };
                    verify()?;
                    if !alive() {
                        return Err(login::ENDED.into());
                    }
                    let port = p.api.http.ok_or("No graph API")?;
                    let t = login::tunnel_while(k, &id.ctx, &id.ns, &format!("pod/{}", p.p.name), port, alive)?;
                    verify()?;
                    let base = format!("{}://{}:{port}", if p.api.https { "https" } else { "http" }, p.p.name);
                    ask_each(&["/_license", "/ready", "/metrics"], alive, |path| {
                        login::get_while(
                            &login::Auth::None,
                            &base,
                            &t,
                            &[path.to_string()],
                            None,
                            alive,
                        )
                    })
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

// Include the fetch time as well as the generation: a reopened list starts counting again.
type Stamp = Option<(u64, Option<Instant>, bool)>;

#[derive(PartialEq)]
struct ModelStamp {
    inputs: [Stamp; 2],
    answer: Option<Instant>,
    allowed: bool,
    now: i64,
}

// Only this cache owns a strong ticket. Dropping a reading also cancels pending
// checks and prevents a delayed reply from recreating it, even after re-consent.
#[derive(Default)]
struct Reading {
    ticket: Arc<()>,
    answer: login::Served,
}

fn same_targets(a: &Found, b: &Found) -> bool {
    a.id == b.id
        && a.pods.len() == b.pods.len()
        && a.pods.iter().zip(&b.pods).all(|(p, q)| p.same_target(q))
}

pub(super) struct Cache {
    readings: HashMap<String, Reading>,
    inputs: [Stamp; 4],
    instances: Arc<Vec<Arc<Found>>>,
    models: HashMap<Id, (ModelStamp, Arc<Model>)>,
}

impl Model {
    fn can_stop(&self) -> bool {
        self.allowed
    }
}

impl KubedogApp {
    pub(super) fn reset_idb(&mut self, ctx: &str) {
        self.idb_cache.get_mut().remove(ctx);
        // A reconnected context must obtain a new snapshot, including fresh controller references.
        for kind in [
            Kind::Pods,
            Kind::StatefulSets,
            Kind::Deployments,
            Kind::ReplicaSets,
        ] {
            let key = Self::list_key(ctx, kind);
            self.live.remove(&key);
            self.lists.remove(&key);
        }
    }

    fn idb_stamp(&self, ctx: &str, kind: Kind) -> Stamp {
        self.lists
            .get(&Self::list_key(ctx, kind))
            .map(|l| (l.gen, l.fetched, l.error.is_some()))
    }

    fn idbs(&self, ctx: &str) -> Arc<Vec<Arc<Found>>> {
        let inputs = [
            Kind::Pods,
            Kind::StatefulSets,
            Kind::Deployments,
            Kind::ReplicaSets,
        ]
        .map(|k| self.idb_stamp(ctx, k));
        if let Some(cache) = self
            .idb_cache
            .borrow()
            .get(ctx)
            .filter(|c| c.inputs == inputs)
        {
            return cache.instances.clone();
        }
        let instances = Arc::new(
            self.discover_idbs(ctx)
                .into_iter()
                .map(Arc::new)
                .collect::<Vec<_>>(),
        );
        let mut caches = self.idb_cache.borrow_mut();
        caches.retain(|c, _| self.active.contains(c));
        let mut readings = HashMap::new();
        if let Some(mut old) = caches.remove(ctx) {
            for f in instances.iter() {
                let key = Self::idb_key(&f.id);
                if let Some(r) = old.readings.remove(&key) {
                    if self.login_allowed(&key) && old.instances.iter().any(|o| same_targets(o, f))
                    {
                        readings.insert(key, r);
                    }
                }
            }
        }
        caches.insert(
            ctx.into(),
            Cache {
                readings,
                inputs,
                instances: instances.clone(),
                models: HashMap::new(),
            },
        );
        instances
    }

    fn discover_idbs(&self, ctx: &str) -> Vec<Found> {
        // Workloads often come in before the pods: without the pods, each would seem to have none.
        let Some(pods) = self
            .lists
            .get(&Self::list_key(ctx, Kind::Pods))
            .filter(|l| l.fetched.is_some() && l.error.is_none())
        else {
            return vec![];
        };
        let mut owners = vec![];
        for (kind, name) in [
            (Kind::StatefulSets, "StatefulSet"),
            (Kind::Deployments, "Deployment"),
            (Kind::ReplicaSets, "ReplicaSet"),
        ] {
            if let Some(l) = self.readable_list(ctx, kind).filter(|l| l.error.is_none()) {
                owners.extend(l.items.iter().map(|w| (name, w)));
            }
        }
        let mut groups = find(ctx, &pods.items, &owners);
        // A missing parent during a rollout is also inconclusive. Never infer it from a name. A ReplicaSet that is
        // read has said whose it is: a Deployment's pods are with it already, another owner's or its own aren't.
        let read: HashSet<_> = owners
            .iter()
            .filter(|(kind, w)| {
                *kind == "ReplicaSet"
                    && controller(&w["metadata"]).is_none_or(|o| o["kind"] != "Deployment")
            })
            .filter_map(|(_, w)| w["metadata"]["uid"].as_str())
            .collect();
        let unresolved: Vec<(String, Value)> = groups
            .iter()
            .filter(|f| f.id.kind == "ReplicaSet" && !read.contains(f.id.uid.as_str()))
            .flat_map(|f| f.pods.iter().map(|p| (f.id.ns.clone(), p.p.labels.clone())))
            .collect();
        let selectors: HashMap<_, _> = owners
            .iter()
            .filter(|(kind, _)| *kind == "Deployment")
            .filter_map(|(_, w)| Some((w["metadata"]["uid"].as_str()?, &w["spec"]["selector"])))
            .collect();
        for f in &mut groups {
            // Kubernetes gives a Deployment no pod that its selector doesn't match.
            let maybe = |labels: &Value| {
                selectors
                    .get(f.id.uid.as_str())
                    .is_none_or(|s| podnet::selector_matches(s, labels))
            };
            f.membership_unknown = f.id.kind == "Deployment"
                && f.all() > f.pods.len()
                && unresolved.iter().any(|(ns, labels)| *ns == f.id.ns && maybe(labels));
        }
        groups
    }

    /// Auto uses the same server pods and workload templates as the page.
    pub(super) fn has_idb(&self) -> bool {
        self.active.iter().any(|c| !self.idbs(c).is_empty())
    }

    fn idb_key(id: &Id) -> String {
        format!(
            "idb|{}|{}|{}|{}|{}",
            id.ctx, id.ns, id.kind, id.name, id.uid
        )
    }

    pub(super) fn idb_picture(&self, ctx: &str, ns: &str, name: &str) -> Option<Id> {
        self.idbs(ctx)
            .iter()
            .find(|f| f.id.ns == ns && f.id.name == name)
            .map(|f| f.id.clone())
    }

    fn idb_found(&self, id: &Id) -> Option<Arc<Found>> {
        self.idbs(&id.ctx).iter().find(|f| f.id == *id).cloned()
    }

    /// The instances the page shows (the open clusters, the namespaces and the search).
    fn idb_shown(&self) -> Vec<Arc<Found>> {
        let search = self.search_words();
        let mut out = vec![];
        for c in self.active.iter().filter(|c| self.ctx_shown(c)) {
            out.extend(self.idbs(c).iter().filter(|f| {
                let edition = judge::edition_of(&f.image).map(|e| e.word().to_lowercase()).unwrap_or_default();
                self.ns_ok(&f.id.ns) && (search.is_empty() || f.id.name.contains(&search) || f.id.ns.contains(&search) || edition.contains(&search))
            }).cloned());
        }
        out
    }

    /// What the AI gets about the page: which instances there are, their edition and what Kubedog's checks say, in
    /// Kubedog's own words. Not who a licence is for, and nothing of what is stored.
    pub(super) fn idb_facts(&self, shown: &[String]) -> Vec<String> {
        let mut out = vec![];
        for f in shown.iter().flat_map(|c| self.idbs(c).as_ref().clone()) {
            if !self.ns_ok(&f.id.ns) || self.idb_sel.as_ref().map(|i| *i != f.id).unwrap_or(false) {
                continue;
            }
            let m = self.idb_model(f);
            if self.idb_sel.is_some() {
                // Use membership from discovery. Event messages and container state strings can contain free text.
                for pod in m.f.pods.iter().take(20) {
                    out.push(format!(
                        "pod {}: {}",
                        pod.p.name,
                        if pod.p.ready { "ready" } else { "not ready" }
                    ));
                }
            }
            if m.f.membership_unknown {
                out.push(format!(
                    "IndentiaDB Deployment {} in {}: pod membership not known",
                    m.f.id.name, m.f.id.ns
                ));
            }
            let edition = m.edition.map(|e| format!(" ({})", e.word())).unwrap_or_default();
            // Without all its pods there is no count to give, only what the known ones show.
            if !m.f.membership_unknown {
                out.push(format!(
                    "IndentiaDB {}{edition} in {}: {}, {} of {} pods ready{}",
                    m.f.id.name,
                    m.f.id.ns,
                    m.verdict.state.word(),
                    m.f.up(),
                    m.f.all(),
                    m.f.mode
                        .words(m.f.all())
                        .map(|w| format!(", {w}"))
                        .unwrap_or_default()
                ));
            }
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
                Some(l) => l.into_iter().find(|m| m["metadata"]["name"] == name.as_str()).and_then(|m| m["data"][key].as_str()).ok_or_else(|| format!("Config map {name} has no {key}.")).and_then(|text| config::read(text).ok_or_else(|| "The configuration or its settings could not be read.".into())),
            },
        }
    }

    fn idb_model(&self, instance: Arc<Found>) -> Arc<Model> {
        let id = &instance.id;
        let key = Self::idb_key(id);
        let answer = self
            .idb_cache
            .borrow()
            .get(&id.ctx)
            .and_then(|c| c.readings.get(&key))
            .and_then(|r| r.answer.fetched);
        let stamp = ModelStamp {
            inputs: [Kind::ConfigMaps, Kind::Services].map(|k| self.idb_stamp(&id.ctx, k)),
            answer,
            allowed: self.login_allowed(&key),
            // Expiry and recent restarts change with the clock, even without a watch update.
            now: if answer.is_some()
                || instance.pods.iter().any(|p| p.stopped.is_some())
            {
                kube::now_secs()
            } else {
                0
            },
        };
        if let Some((_, model)) = self
            .idb_cache
            .borrow()
            .get(&id.ctx)
            .and_then(|c| c.models.get(id))
            .filter(|(s, _)| *s == stamp)
        {
            return model.clone();
        }
        let model = Arc::new(self.build_idb_model((*instance).clone()));
        if let Some(cache) = self.idb_cache.borrow_mut().get_mut(&id.ctx) {
            cache.models.insert(id.clone(), (stamp, model.clone()));
        }
        model
    }

    fn build_idb_model(&self, mut f: Found) -> Model {
        let key = Self::idb_key(&f.id);
        let cache = self.idb_cache.borrow();
        let s = cache
            .get(&f.id.ctx)
            .and_then(|c| c.readings.get(&key))
            .filter(|_| self.login_allowed(&key))
            .map(|r| &r.answer);
        let trail: &[(i64, Value)] = s.map(|s| &s.trail[..]).unwrap_or(&[]);
        let data = s.and_then(|s| s.data.clone());
        // The last successful reading owns this count, even if a later request failed.
        let licence = data.as_ref().and_then(|d| {
            let received = trail.last()?.0;
            judge::licence_at(&d["licence"], received, kube::now_secs())
        });
        let edition = licence.as_ref().map(|l| l.edition).or_else(|| judge::edition_of(&f.image));
        let conf = self.idb_conf(&f);
        f.mode = config::mode(edition, conf.as_ref().ok());
        let mut doors_by_service = vec![];
        let mut reach = vec![];
        let services = self.refs(&f.id.ctx, Kind::Services, &f.id.ns).map(|list| {
            let mut services = vec![];
            for s in list {
                let selector = &s["spec"]["selector"];
                if selector.as_object().is_none_or(|m| m.is_empty()) {
                    continue;
                }
                let mut addresses = vec![];
                let mut open = false;
                for pod in f
                    .pods
                    .iter()
                    .filter(|p| podnet::selector_matches(selector, &p.p.labels))
                {
                    for door in doors(s, &pod.api) {
                        if !addresses.contains(&door) {
                            addresses.push(door);
                        }
                    }
                    // Only the graph API of a pod that actually gave metrics can support this warning.
                    let graph = s["spec"]["ports"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|p| pod.api.http.is_some() && pod.api.target(p) == pod.api.http);
                    open |= graph
                        && data
                            .as_ref()
                            .and_then(|d| d["pods"].as_array())
                            .is_some_and(|pods| {
                                pods.iter()
                                    .any(|p| p["name"] == pod.p.name && p["metrics"] == 200)
                            });
                }
                if !addresses.is_empty() {
                    let svc = redis::service_of(s, f.http.or(f.search).unwrap_or(HTTP));
                    if open {
                        reach.push(svc.clone());
                    }
                    services.push(svc);
                    doors_by_service.push(addresses);
                }
            }
            services
        });
        let found = judge::findings(
            &f,
            edition,
            licence.as_ref(),
            data.as_ref(),
            Some(&reach),
            kube::now_secs(),
        );
        let verdict = judge::verdict(&f, &found);
        Model {
            conf,
            doors: doors_by_service,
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

    pub(super) fn idb_revalidate(&self, ctx: &str) {
        if self
            .idb_cache
            .borrow()
            .get(ctx)
            .is_some_and(|c| !c.readings.is_empty())
        {
            self.idbs(ctx);
        }
    }

    pub(super) fn idb_revoke(&mut self, key: &str) {
        for cache in self.idb_cache.get_mut().values_mut() {
            if cache.readings.remove(key).is_some() {
                cache.models.clear();
            }
        }
    }

    fn idb_may(&self, key: &str) -> bool {
        self.login_allowed(key) && !self.power_off("indentiadb")
    }

    /// Drops what was read, and cancels what is being asked, where that isn't allowed any more.
    pub(super) fn idb_drop_ended(&mut self) {
        let mut caches = std::mem::take(self.idb_cache.get_mut());
        for cache in caches.values_mut() {
            let had = cache.readings.len();
            cache.readings.retain(|key, _| self.idb_may(key));
            if cache.readings.len() != had {
                cache.models.clear();
            }
        }
        *self.idb_cache.get_mut() = caches;
    }

    fn idb_begin(&mut self, ctx: &str, key: &str, force: bool, interval: u64) -> Option<Weak<()>> {
        if !self.idb_may(key) {
            return None;
        }
        let cache = self.idb_cache.get_mut().get_mut(ctx)?;
        let r = cache.readings.entry(key.into()).or_default();
        if r.answer.loading
            || (!force
                && r.answer
                    .fetched
                    .is_some_and(|t| t.elapsed().as_secs() < interval))
        {
            return None;
        }
        r.answer.loading = true;
        r.ticket = Arc::new(());
        Some(Arc::downgrade(&r.ticket))
    }

    pub(super) fn idb_answer(
        &mut self,
        ctx: &str,
        key: &str,
        ticket: &Weak<()>,
        result: &Result<String, String>,
    ) {
        self.idb_revalidate(ctx);
        self.idb_drop_ended();
        if !self.active.iter().any(|c| c == ctx) {
            return;
        }
        let Some(r) = self
            .idb_cache
            .get_mut()
            .get_mut(ctx)
            .and_then(|c| c.readings.get_mut(key))
        else {
            return;
        };
        if r.answer.loading && ticket.ptr_eq(&Arc::downgrade(&r.ticket)) {
            Self::record_reading(&mut r.answer, key, result);
        }
    }

    fn ask_idb(&mut self, f: Arc<Found>, force: bool, interval: u64) {
        let ctx = f.id.ctx.clone();
        let key = Self::idb_key(&f.id);
        let Some(ticket) = self.idb_begin(&ctx, &key, force, interval) else {
            return;
        };
        self.spawn(move |k| {
            let result = fetch(k, &f, &ticket);
            Msg::Idb {
                ctx,
                key,
                ticket,
                result,
            }
        });
    }

    fn idb_current(&self, ctx: &str) -> bool {
        let key = Self::list_key(ctx, Kind::Pods);
        self.active.iter().any(|c| c == ctx)
            && self.lists.get(&key).is_some_and(|l| {
                !l.loading
                    && l.error.is_none()
                    && l.fetched.is_some_and(|t| {
                        self.live.contains_key(&key) || t.elapsed() < self.refresh_of(ctx, &key)
                    })
            })
    }

    pub(super) fn refresh_idb(&mut self, force: bool) {
        if !self.connected || self.demo || self.power_off("indentiadb") {
            return;
        }
        let open = self.idb_sel.clone().and_then(|id| self.idb_found(&id));
        // A picture asks nothing: made-up answers from the file in KUBEDOG_SHOT_IDB (`{"<name>": answer}`), once.
        if self.screenshot.is_some() {
            let Some(all) = std::env::var("KUBEDOG_SHOT_IDB").ok().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { return };
            for f in open.map(|f| vec![f]).unwrap_or_else(|| self.idb_shown()) {
                let key = Self::idb_key(&f.id);
                if all[&f.id.name].is_object() {
                    if let Some(ticket) = self.idb_begin(&f.id.ctx, &key, false, u64::MAX) {
                        self.idb_answer(&f.id.ctx, &key, &ticket, &Ok(all[&f.id.name].to_string()));
                    }
                }
            }
            return;
        }
        if self.idb_sel.is_some() {
            let Some(f) = open else { return };
            if self.idb_current(&f.id.ctx) && !askable(&f).is_empty() {
                self.ask_idb(f, force, 15);
            }
            return;
        }
        // The front page: every instance the person allowed, a few at a time and not too often.
        let mut list: Vec<_> = self
            .idb_shown()
            .into_iter()
            .filter(|f| {
                self.idb_current(&f.id.ctx)
                    && !askable(f).is_empty()
                    && self.login_allowed(&Self::idb_key(&f.id))
            })
            .collect();
        // Nobody asks the ones past the limit again here, so what they said on their own page would grow old.
        for f in list.split_off(list.len().min(FRONT_MAX)) {
            self.idb_revoke(&Self::idb_key(&f.id));
        }
        for f in list {
            let busy = self
                .idb_cache
                .borrow()
                .values()
                .flat_map(|c| c.readings.values())
                .filter(|r| r.answer.loading)
                .count();
            if busy < FRONT_BUSY {
                self.ask_idb(f, force, 30);
            }
        }
    }

    /// The IndentiaDB page: the instances, then the operator's own objects.
    pub(super) fn idb_front(&mut self, ui: &mut Ui, op: &powers::Op) -> Option<podxray::Go> {
        let mut models: Vec<Arc<Model>> = self
            .idb_shown()
            .into_iter()
            .map(|f| self.idb_model(f))
            .collect();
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
    pub(super) fn idb_detail(&mut self, ui: &mut Ui, id: &Id) {
        if self.super_back(ui, id, "IndentiaDB") {
            self.idb_sel = None;
            return;
        }
        let key = Self::idb_key(id);
        let Some(f) = self.idb_found(id) else {
            ui.label(RichText::new("It isn't there any more, or isn't read yet.").color(TEXT_SUBTLE()));
            if self.login_allowed(&key) && button(ui, "Stop looking", false, false) {
                self.allow_login(&key, false);
            }
            return;
        };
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

    pub(super) fn test_id() -> Id {
        Id {
            object: PgId {
                ctx: "c".into(),
                ns: "shop".into(),
                name: "graph".into(),
            },
            kind: "StatefulSet".into(),
            uid: "graph".into(),
        }
    }

    fn pod(name: &str, owner: (&str, &str), containers: Value) -> Value {
        json!({ "metadata": { "name": name, "namespace": "shop", "ownerReferences": [{ "kind": owner.0, "name": owner.1, "apiVersion": "apps/v1", "controller": true, "uid": owner.1 }] }, "spec": { "containers": containers }, "status": { "phase": "Running", "conditions": [{ "type": "Ready", "status": "True" }] } })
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
        let graph = json!({ "metadata": { "name": "graph", "uid": "graph", "namespace": "shop" }, "spec": { "replicas": 3, "template": pods[0].clone() } });
        let f = find("c", &pods, &[("Deployment", &off), ("StatefulSet", &graph)]);
        assert_eq!(f.iter().map(|f| f.id.name.as_str()).collect::<Vec<_>>(), ["free-5d9", "graph", "off", "own"]);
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
    fn only_database_ports_are_addresses() {
        let c = json!({ "image": "indentiagraph:1", "ports": [{ "name": "http", "containerPort": 7001 }, { "name": "es", "containerPort": 9200 }, { "name": "raft", "containerPort": 7002 }] });
        let f = Api::new(&c);
        let svc = |ip: &str, ports: Value| json!({ "metadata": { "name": "graph", "uid": "graph", "namespace": "shop" }, "spec": { "clusterIP": ip, "ports": ports } });
        let (graph, search) = ("Graph API (SPARQL)".to_string(), "Elasticsearch-compatible API".to_string());
        assert_eq!(doors(&svc("10.0.0.1", json!([{ "name": "es", "port": 9200, "targetPort": "es" }, { "name": "http", "port": 80, "targetPort": "http" }])), &f), [("graph.shop.svc:80".to_string(), graph.clone()), ("graph.shop.svc:9200".into(), search)]);
        assert_eq!(doors(&svc("None", json!([{ "name": "raft", "port": 7002 }, { "name": "http", "port": 80, "targetPort": 7001 }])), &f), [("graph.shop.svc:7001".to_string(), graph)]);
    }

    #[test]
    fn waits_for_the_pods() {
        let mut a = KubedogApp::new(egui::Context::default(), Some("none".into()));
        let w = json!({ "metadata": { "name": "graph", "uid": "graph", "namespace": "shop" }, "spec": { "replicas": 1, "template": { "spec": { "containers": [{ "name": "db", "image": "indentiagraph:1" }] } } } });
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

    fn db(name: &str, kind: &str, owner: &str) -> Value {
        let mut p = pod(
            name,
            (kind, owner),
            json!([{"name":"db","image":"indentiagraph:1"}]),
        );
        p["metadata"]["uid"] = json!(name);
        p
    }

    fn sample(items: Vec<Value>) -> KubedogApp {
        let mut a = KubedogApp::new(egui::Context::default(), Some("none".into()));
        a.active = vec!["c".into()];
        a.lists.insert(
            KubedogApp::list_key("c", Kind::Pods),
            ListState {
                items,
                fetched: Some(Instant::now()),
                ..Default::default()
            },
        );
        a
    }

    #[test]
    fn permission_follows_the_controller() {
        let p = db("db-0", "StatefulSet", "db");
        let key = |p: &Value| KubedogApp::idb_key(&find("c", std::slice::from_ref(p), &[])[0].id);
        let mut replacement = p.clone();
        replacement["metadata"]["ownerReferences"][0]["uid"] = json!("new");
        assert_ne!(key(&p), key(&replacement));
        let mut rs = db("db-55d-x", "ReplicaSet", "db-55d");
        rs["metadata"]["ownerReferences"]
            .as_array_mut()
            .unwrap()
            .insert(0, json!({"kind":"StatefulSet","name":"db"}));
        let mut a = sample(vec![
            p.clone(),
            rs,
            db("east", "ReplicaSet", "blue-east"),
            db("west", "ReplicaSet", "blue-west"),
        ]);
        let parent = json!({"metadata":{"namespace":"shop","name":"db-55d","uid":"db-55d","ownerReferences":[{"kind":"Deployment","name":"db","uid":"deployment","controller":true,"apiVersion":"apps/v1"}]}});
        a.lists.insert(
            KubedogApp::list_key("c", Kind::ReplicaSets),
            ListState {
                items: vec![parent],
                fetched: Some(Instant::now()),
                ..Default::default()
            },
        );
        let groups = a.idbs("c");
        assert_eq!(groups.len(), 4);
        assert!(groups.iter().all(|f| askable(f).len() == 1));
        assert_eq!(groups.iter().filter(|f| f.id.name == "db").count(), 2);
        let allowed = groups
            .iter()
            .filter(|f| KubedogApp::idb_key(&f.id) == key(&p))
            .collect::<Vec<_>>();
        assert_eq!(allowed.len(), 1);
        assert_eq!(allowed[0].pods[0].p.name, "db-0");
        a.screenshot = None;
        a.prefs.logins = vec![key(&p)];
        let ticket = a.idb_begin("c", &key(&p), true, 0).unwrap();
        a.idb_answer(
            "c",
            &key(&p),
            &ticket,
            &Ok(json!({"licence":{"type":"trial"}}).to_string()),
        );
        for f in groups.iter().cloned() {
            let mine = f.pods[0].p.name == "db-0";
            let m = a.idb_model(f);
            assert_eq!(m.allowed, mine);
            assert_eq!(m.licence.is_some(), mine);
        }
    }

    #[test]
    fn stale_replica_set_cannot_authorize_a_replacement() {
        let p = db("db-55d-x", "ReplicaSet", "db-55d");
        let rs = json!({"metadata":{"namespace":"shop","name":"db-55d","uid":"old","ownerReferences":[{"kind":"Deployment","name":"db","uid":"deployment","controller":true,"apiVersion":"apps/v1"}]}});
        let f = find("c", &[p], &[("ReplicaSet", &rs)]);
        assert_eq!(f[0].id.kind, "ReplicaSet");
        assert_eq!(f[0].id.name, "db-55d");
    }

    #[test]
    fn no_controller_is_not_a_shared_owner() {
        let pods = ["a", "b"].map(|name| {
            let mut p = db(name, "StatefulSet", "db");
            p["metadata"]["ownerReferences"][0]["controller"] = json!(false);
            p
        });
        assert_eq!(find("c", &pods, &[]).len(), 2);
    }

    #[test]
    fn detail_facts_only_include_members_without_event_text() {
        let mut a = sample(vec![
            db("member", "StatefulSet", "db"),
            db("orders-db-0", "StatefulSet", "orders-db"),
        ]);
        let events = ["orders-db-0", "db", "member"].map(|name| json!({"metadata":{"namespace":"shop"},"type":"Warning","involvedObject":{"name":name},"message":"private text"}));
        a.lists.insert(
            KubedogApp::list_key("c", Kind::Events),
            ListState {
                items: events.to_vec(),
                fetched: Some(Instant::now()),
                ..Default::default()
            },
        );
        a.view = View::Op(powers::op_index("indentiadb").unwrap());
        a.idb_sel = Some(a.idbs("c")[0].id.clone());
        let facts = a.page_facts();
        assert!(facts
            .list
            .iter()
            .all(|f| !f.text.contains("orders-db") && !f.text.contains("private text")));
        assert!(facts.list.iter().any(|f| f.text.contains("pod member:")));
        let which = (0..facts.list.len()).collect::<Vec<_>>();
        let (sheet, _, _) = aifacts::sheet(&facts, &which, false, false, None, 4096);
        assert!(sheet.contains("pod member:"));
        assert!(!sheet.contains("orders-db") && !sheet.contains("private text"));
    }

    #[test]
    fn earliest_valid_licence_wins() {
        let answer = |v: Value| vec![(200, v.to_string())];
        let d = digest(&[
            ("bad", answer(json!({"type":"unknown"}))),
            (
                "later",
                answer(json!({"type":"licensed","days_remaining":15})),
            ),
            (
                "ended",
                answer(json!({"type":"trial","expires_at":"2000-01-02T00:00:00+02:00"})),
            ),
        ]);
        assert_eq!(d["licence"]["type"], "trial");
        let l = judge::licence(&d["licence"]).unwrap();
        assert!(l.days.unwrap() < 0);
        let count = judge::licence(&json!({"type":"trial","days_remaining":-1})).unwrap();
        assert_eq!(judge::licence_words(&count).1, Tone::Danger);
        let unknown = judge::licence(&json!({"type":"trial"})).unwrap();
        assert_ne!(judge::licence_words(&unknown).1, Tone::Success);
    }

    #[test]
    fn invalid_bodies_are_unknown() {
        for body in [
            "<html>login</html>",
            "queries_total 1",
            "indentiagraph_queries_total NaN",
        ] {
            let d = digest(&[(
                "a",
                vec![(404, String::new()), (200, body.into()), (200, body.into())],
            )]);
            assert!(d["pods"][0]["ready"].is_null());
            assert_ne!(d["open"], true);
            assert!(d["queries"].is_null());
        }
    }

    #[test]
    fn sidecar_service_is_not_database_access() {
        let mut p = db("db-0", "StatefulSet", "db");
        p["metadata"]["labels"] = json!({"app":"db"});
        p["spec"]["containers"][0]["ports"] = json!([{"name":"graph","containerPort":7001}]);
        let mut a = sample(vec![p]);
        let svc = |target: Value| json!({"metadata":{"namespace":"shop","name":"svc"},"spec":{"type":"LoadBalancer","selector":{"app":"db"},"ports":[{"port":7001,"targetPort":target}]}});
        a.lists.insert(
            KubedogApp::list_key("c", Kind::Services),
            ListState {
                items: vec![svc(json!("graph")), svc(json!("http")), svc(json!(9000))],
                fetched: Some(Instant::now()),
                ..Default::default()
            },
        );
        let f = a.idbs("c")[0].clone();
        let key = KubedogApp::idb_key(&f.id);
        a.screenshot = None;
        a.prefs.logins.push(key.clone());
        let d = digest(&[(
            "db-0",
            vec![
                (404, String::new()),
                (404, String::new()),
                (200, "indentiagraph_queries_total 5".into()),
            ],
        )]);
        let ticket = a.idb_begin("c", &key, true, 0).unwrap();
        a.idb_answer("c", &key, &ticket, &Ok(d.to_string()));
        let m = a.idb_model(f.clone());
        assert_eq!(m.services.as_ref().unwrap().len(), 1);
        assert!(m
            .found
            .iter()
            .any(|x| x.title.starts_with("Reachable from outside")));
        let services = a
            .lists
            .get_mut(&KubedogApp::list_key("c", Kind::Services))
            .unwrap();
        services.items.remove(0);
        services.gen += 1;
        assert!(!a
            .idb_model(f)
            .found
            .iter()
            .any(|x| x.title.starts_with("Reachable from outside")));
    }

    #[test]
    fn inline_and_uncertain_modes() {
        let mode = |t| config::mode(None, config::read(t).as_ref());
        assert_eq!(mode("cluster = { enabled = true }"), config::Mode::Cluster);
        assert_eq!(mode("cluster.enabled = 'yes'"), config::Mode::Unknown);
        assert_eq!(mode("[cluster"), config::Mode::Unknown);
        let a = sample(vec![
            db("a", "StatefulSet", "db"),
            db("b", "StatefulSet", "db"),
        ]);
        assert!(!a
            .idb_model(a.idbs("c")[0].clone())
            .found
            .iter()
            .any(|f| f.title.contains("outvote")));
    }

    #[test]
    fn discovery_reuses_unchanged_lists() {
        let mut a = sample(vec![db("a", "StatefulSet", "db")]);
        let unrelated = json!({"spec":{"containers":[{"image":"web:1"},{"image":"proxy:1"}]}});
        a.lists
            .get_mut(&KubedogApp::list_key("c", Kind::Pods))
            .unwrap()
            .items
            .extend(vec![unrelated; 30_000]);
        let first = a.idbs("c");
        assert_eq!(first.len(), 1);
        let again = a.idbs("c");
        assert!(Arc::ptr_eq(&first, &again));
        let model = || a.idb_model(first[0].clone());
        let original = model();
        assert!(Arc::ptr_eq(&original, &model()));
        a.lists.insert(
            KubedogApp::list_key("c", Kind::Services),
            ListState::default(),
        );
        assert!(!Arc::ptr_eq(&original, &a.idb_model(first[0].clone())));
        assert!(Arc::ptr_eq(&first, &a.idbs("c")));
        a.lists.insert(
            KubedogApp::list_key("c", Kind::ReplicaSets),
            ListState::default(),
        );
        assert!(!Arc::ptr_eq(&first, &a.idbs("c")));
        assert!(a.idbs("other").is_empty());
        let l = a
            .lists
            .get_mut(&KubedogApp::list_key("c", Kind::Pods))
            .unwrap();
        l.gen += 1;
        l.items.clear();
        assert!(a.idbs("c").is_empty());
    }

    #[test]
    fn auto_matches_server_discovery() {
        let mut p = db("a", "StatefulSet", "db");
        p["spec"]["containers"][0]["command"] = json!(["sleep", "100"]);
        assert!(!sample(vec![p.clone()]).has_idb());
        p["spec"]["containers"][0]["command"] = json!(["sh", "-c", "sleep 1"]);
        assert!(!sample(vec![p]).has_idb());
        assert!(!sample(vec![db("j", "Job", "load")]).has_idb());
        let mut a = sample(vec![]);
        let w = json!({"metadata":{"namespace":"shop","name":"off","uid":"off"},"spec":{"replicas":0,"template":db("x","StatefulSet","off")}});
        a.lists.insert(
            KubedogApp::list_key("c", Kind::StatefulSets),
            ListState {
                items: vec![w],
                fetched: Some(Instant::now()),
                ..Default::default()
            },
        );
        assert!(a.power_found("indentiadb"));
    }

    #[test]
    fn can_revoke_without_running_pods() {
        let mut a = sample(vec![db("a", "StatefulSet", "db")]);
        let mut f = (*a.idbs("c")[0]).clone();
        f.pods.clear();
        f.want = Some(0);
        a.screenshot = None;
        a.prefs.logins.push(KubedogApp::idb_key(&f.id));
        assert!(a.build_idb_model(f.clone()).can_stop());
        a.prefs.logins.clear();
        assert!(!a.build_idb_model(f).can_stop());
    }

    #[test]
    fn refused_refresh_stops_list_and_detail_access() {
        let mut a = sample(vec![db("db-0", "StatefulSet", "db")]);
        let id = a.idbs("c")[0].id.clone();
        a.prefs.logins.push(KubedogApp::idb_key(&id));
        let list = a
            .lists
            .get_mut(&KubedogApp::list_key("c", Kind::Pods))
            .unwrap();
        list.error = Some("Forbidden".into());
        list.gen += 1;
        assert!(a.idb_shown().is_empty());
        assert!(a.idb_found(&id).is_none());
    }

    #[test]
    fn verify_the_whole_chain_before_forwarding() {
        let p = db("db-55d-x", "ReplicaSet", "db-55d");
        let rs = json!({"metadata":{"namespace":"shop","name":"db-55d","uid":"db-55d","ownerReferences":[{"kind":"Deployment","name":"db","uid":"dep","controller":true,"apiVersion":"apps/v1"}]}});
        let groups = find("c", std::slice::from_ref(&p), &[("ReplicaSet", &rs)]);
        let f = &groups[0];
        let check = |pod: &Value, parent: &Value, uid: &str| {
            check_target(&f.id, &f.pods[0], |kind, _| {
                Ok(match kind {
                    "pods" => pod.clone(),
                    "replicasets.apps" => parent.clone(),
                    "deployments.apps" => json!({"metadata":{"uid":uid}}),
                    _ => panic!(),
                })
            })
        };
        assert!(check(&p, &rs, "dep").is_ok());
        assert!(check(&p, &rs, "new").is_err());
        let mut other = rs.clone();
        other["metadata"]["ownerReferences"][0]["uid"] = json!("new");
        assert!(check(&p, &other, "dep").is_err());
        let mut other = p.clone();
        other["metadata"]["uid"] = json!("new");
        assert!(check(&other, &rs, "dep").is_err());
        assert!(check_target(&f.id, &f.pods[0], |_, _| Err("Forbidden".into())).is_err());
        let mut a = sample(vec![p]);
        assert!(a.idb_current("c"));
        let key = KubedogApp::list_key("c", Kind::Pods);
        let request = Some(Instant::now());
        a.lists.get_mut(&key).unwrap().request = request;
        a.reset_idb("c");
        a.tx.send(Msg::List {
            key,
            request,
            result: Ok(vec![db("db-0", "StatefulSet", "db")]),
            rows: None,
            how: None,
            by_ns: None,
        })
        .unwrap();
        a.handle_messages();
        assert!(!a.idb_current("c") && a.idbs("c").is_empty());
    }

    #[test]
    fn replacement_drops_answers_and_history() {
        let mut a = sample(vec![db("db-0", "StatefulSet", "db")]);
        let f = a.idbs("c")[0].clone();
        let key = KubedogApp::idb_key(&f.id);
        a.screenshot = None;
        a.prefs.logins.push(key.clone());
        let reply = Ok(
            json!({"licence":{"type":"trial","days_remaining":-1},"open":true,"queries":2})
                .to_string(),
        );
        let ticket = a.idb_begin("c", &key, true, 0).unwrap();
        a.idb_answer("c", &key, &ticket, &reply);
        let late = a.idb_begin("c", &key, true, 0).unwrap();
        assert!(a.idb_model(f.clone()).licence.is_some());
        let list = a
            .lists
            .get_mut(&KubedogApp::list_key("c", Kind::Pods))
            .unwrap();
        list.items[0]["metadata"]["uid"] = json!("replacement");
        list.items[0]["spec"]["containers"][0]["ports"] =
            json!([{"name":"es","containerPort":9200}]);
        list.gen += 1;
        let current = a.idbs("c")[0].clone();
        assert!(askable(&current).is_empty());
        a.idb_answer("c", &key, &late, &reply);
        assert!(late.upgrade().is_none());
        let m = a.idb_model(current);
        assert!(m.allowed && m.licence.is_none() && m.data.is_none() && m.rates.is_empty());
    }

    #[test]
    fn endpoint_reconnect_and_revocation_cancel_old_reads() {
        let pod = db("db-0", "StatefulSet", "db");
        let mut a = sample(vec![pod.clone()]);
        let f = a.idbs("c")[0].clone();
        let key = KubedogApp::idb_key(&f.id);
        a.screenshot = None;
        a.prefs.logins.push(key.clone());
        let first = a.idb_begin("c", &key, true, 0).unwrap();
        let list = a
            .lists
            .get_mut(&KubedogApp::list_key("c", Kind::Pods))
            .unwrap();
        list.items[0]["spec"]["containers"][0]["ports"] =
            json!([{"name":"https","containerPort":8443}]);
        list.gen += 1;
        a.idb_revalidate("c");
        assert!(first.upgrade().is_none());
        let second = a.idb_begin("c", &key, true, 0).unwrap();
        a.idb_revoke(&key);
        assert!(second.upgrade().is_none());
        let third = a.idb_begin("c", &key, true, 0).unwrap();
        a.reset_idb("c");
        assert!(third.upgrade().is_none());
        a.lists.insert(
            KubedogApp::list_key("c", Kind::Pods),
            ListState {
                items: vec![pod],
                fetched: Some(Instant::now()),
                ..Default::default()
            },
        );
        let fresh = a.idbs("c")[0].clone();
        let current = a.idb_begin("c", &key, true, 0).unwrap();
        a.idb_answer("c", &key, &third, &Ok("{}".into()));
        assert!(a.idb_model(fresh.clone()).data.is_none());
        a.idb_answer("c", &key, &current, &Ok("{}".into()));
        assert!(a.idb_model(fresh).data.is_some());
    }

    #[test]
    fn unread_replica_sets_do_not_prove_a_deployment_is_down() {
        let mut a = sample(vec![db("db-55d-x", "ReplicaSet", "db-55d")]);
        let w = json!({"metadata":{"name":"db","namespace":"shop","uid":"dep"},"spec":{"replicas":1,"template":db("x","Deployment","db")}});
        a.lists.insert(
            KubedogApp::list_key("c", Kind::Deployments),
            ListState {
                items: vec![w],
                fetched: Some(Instant::now()),
                ..Default::default()
            },
        );
        let groups = a.idbs("c");
        let dep = groups.iter().find(|f| f.id.kind == "Deployment").unwrap();
        assert!(dep.pods.is_empty());
        let m = a.idb_model(dep.clone());
        assert_eq!(m.verdict.state, judge::State::Unknown);
        a.lists.insert(
            KubedogApp::list_key("c", Kind::ReplicaSets),
            ListState {
                error: Some("Forbidden".into()),
                fetched: Some(Instant::now()),
                ..Default::default()
            },
        );
        let denied = a.idb_found(&dep.id).unwrap();
        assert_eq!(a.idb_model(denied).verdict.state, judge::State::Unknown);
        assert!(!m.found.iter().any(|f| f.title == "It has no pods"));
    }

    fn answer_data(a: &KubedogApp) -> Option<Value> {
        a.idb_model(a.idbs("c")[0].clone()).data.clone()
    }

    fn allowed(items: Vec<Value>) -> (KubedogApp, String) {
        let mut a = sample(items);
        a.screenshot = None;
        let key = KubedogApp::idb_key(&a.idbs("c")[0].id);
        a.prefs.logins.push(key.clone());
        (a, key)
    }

    #[test]
    fn switching_off_drops_readings_and_cancels_requests() {
        let every: Vec<String> = powers::OPS.iter().map(|o| o.id.to_string()).collect();
        for ids in [vec!["indentiadb".to_string()], every] {
            let (mut a, key) = allowed(vec![db("db-0", "StatefulSet", "db")]);
            let first = a.idb_begin("c", &key, true, 0).unwrap();
            a.idb_answer("c", &key, &first, &Ok(json!({"open":true}).to_string()));
            assert!(answer_data(&a).is_some());
            let late = a.idb_begin("c", &key, true, 0).unwrap();
            a.set_powers(ids.clone(), powers::Choice::Off);
            assert!(late.upgrade().is_none(), "Off ends the ticket");
            assert!(a.idb_begin("c", &key, true, 0).is_none());
            // Back on before the old answer arrives: it is still not taken, and a new request can start.
            a.set_powers(ids, powers::Choice::Auto);
            assert!(answer_data(&a).is_none());
            let new = a.idb_begin("c", &key, true, 0).unwrap();
            a.idb_answer("c", &key, &late, &Ok("{}".into()));
            assert!(answer_data(&a).is_none());
            a.idb_answer("c", &key, &new, &Ok("{}".into()));
            assert!(answer_data(&a).is_some());
        }
    }

    #[test]
    fn an_answer_is_refused_while_the_switch_is_off() {
        let (mut a, key) = allowed(vec![db("db-0", "StatefulSet", "db")]);
        let ticket = a.idb_begin("c", &key, true, 0).unwrap();
        a.switches_mut().insert("indentiadb".into(), "off".into());
        a.idb_answer("c", &key, &ticket, &Ok("{}".into()));
        assert!(ticket.upgrade().is_none());
        a.switches_mut().clear();
        assert!(answer_data(&a).is_none());
        assert!(
            a.idb_begin("c", &key, true, 0).is_some(),
            "not left waiting for an answer"
        );
    }

    #[test]
    fn a_menu_that_has_it_off_ends_requests_too() {
        let (mut a, key) = allowed(vec![db("db-0", "StatefulSet", "db")]);
        a.active.push("web".into());
        a.select_layout();
        a.set_powers(vec!["indentiadb".into()], powers::Choice::Off);
        a.active.pop();
        a.switch_layout();
        assert!(!a.power_off("indentiadb"));
        let ticket = a.idb_begin("c", &key, true, 0).unwrap();
        a.active.push("web".into());
        a.switch_layout();
        assert!(a.power_off("indentiadb") && ticket.upgrade().is_none());
    }

    /// The status of the server's container in the sample pod.
    fn status(id: &str, restarts: i64, state: Value) -> Value {
        json!([{ "name": "db", "containerID": id, "restartCount": restarts, "ready": state["running"].is_object(), "state": state }])
    }

    #[test]
    fn a_restart_or_a_pod_that_cannot_be_asked_drops_what_it_said() {
        let up = || json!({ "running": {} });
        let ready = |p: &mut Value, on: &str| p["status"]["conditions"][0]["status"] = json!(on);
        let mut start = db("db-0", "StatefulSet", "db");
        start["status"]["containerStatuses"] = status("one", 0, up());
        let mut crash = start.clone();
        crash["status"]["containerStatuses"] = status(
            "one",
            5,
            json!({ "waiting": { "reason": "CrashLoopBackOff" } }),
        );
        ready(&mut crash, "False");
        // The same container and count: only that it can't be asked any more.
        let mut waits = start.clone();
        waits["status"]["containerStatuses"] = status(
            "one",
            0,
            json!({ "waiting": { "reason": "ContainerCreating" } }),
        );
        ready(&mut waits, "False");
        let mut count = start.clone();
        count["status"]["containerStatuses"] = status("one", 1, up());
        let mut container = start.clone();
        container["status"]["containerStatuses"] = status("two", 0, up());
        let mut leaves = start.clone();
        leaves["metadata"]["deletionTimestamp"] = json!("2027-01-01T00:00:00Z");
        for (what, next, asks) in [
            ("crash loop", crash, false),
            ("not askable", waits, false),
            ("restart count", count, true),
            ("container", container, true),
            ("being deleted", leaves, false),
        ] {
            let (mut a, key) = allowed(vec![start.clone()]);
            let ticket = a.idb_begin("c", &key, true, 0).unwrap();
            let said = Ok(json!({ "licence": { "type": "trial", "days_remaining": -1 }, "open": true, "pods": [{ "name": "db-0", "ready": true, "metrics": 200 }] }).to_string());
            a.idb_answer("c", &key, &ticket, &said);
            assert!(a.idb_model(a.idbs("c")[0].clone()).licence.is_some());
            let late = a.idb_begin("c", &key, true, 0).unwrap();
            let list = a
                .lists
                .get_mut(&KubedogApp::list_key("c", Kind::Pods))
                .unwrap();
            list.items[0] = next;
            list.gen += 1;
            a.idb_revalidate("c");
            assert!(late.upgrade().is_none(), "{what}: the request ends");
            a.idb_answer("c", &key, &late, &said);
            let f = a.idbs("c")[0].clone();
            assert_eq!(!askable(&f).is_empty(), asks, "{what}");
            let m = a.idb_model(f);
            assert!(
                m.allowed && m.data.is_none() && m.licence.is_none() && m.rates.is_empty(),
                "{what}"
            );
            assert!(
                !m.found
                    .iter()
                    .any(|x| x.title.contains("trial") || x.title.contains("login")),
                "{what}"
            );
        }
    }

    #[test]
    fn a_pod_that_stays_the_same_keeps_what_it_said() {
        let mut p = db("db-0", "StatefulSet", "db");
        p["status"]["containerStatuses"] = status("one", 2, json!({ "running": {} }));
        let (mut a, key) = allowed(vec![p]);
        let ticket = a.idb_begin("c", &key, true, 0).unwrap();
        a.idb_answer("c", &key, &ticket, &Ok("{}".into()));
        let list = a
            .lists
            .get_mut(&KubedogApp::list_key("c", Kind::Pods))
            .unwrap();
        // Running but not ready: it is still asked, and says why.
        list.items[0]["status"]["conditions"][0]["status"] = json!("False");
        list.items[0]["metadata"]["resourceVersion"] = json!("2");
        list.gen += 1;
        assert_eq!(askable(&a.idbs("c")[0]).len(), 1);
        assert!(answer_data(&a).is_some());
    }

    #[test]
    fn a_restart_since_the_list_is_seen_before_asking() {
        let mut p = db("db-0", "StatefulSet", "db");
        p["status"]["containerStatuses"] = status("one", 0, json!({ "running": {} }));
        let f = &find("c", std::slice::from_ref(&p), &[])[0];
        let check = |pod: &Value| {
            check_target(&f.id, &f.pods[0], |kind, _| {
                Ok(if kind == "pods" {
                    pod.clone()
                } else {
                    json!({ "metadata": { "uid": "db" } })
                })
            })
        };
        assert!(check(&p).is_ok());
        for (id, n) in [("two", 0), ("one", 1)] {
            let mut now = p.clone();
            now["status"]["containerStatuses"] = status(id, n, json!({ "running": {} }));
            assert!(check(&now).is_err());
        }
        let mut now = p.clone();
        now["status"]["conditions"][0]["status"] = json!("False");
        assert!(check(&now).is_ok(), "not ready is asked too");
        now["status"]["containerStatuses"] = status(
            "one",
            0,
            json!({ "waiting": { "reason": "CrashLoopBackOff" } }),
        );
        assert!(check(&now).is_err());
    }

    #[test]
    fn the_front_page_keeps_no_answer_it_does_not_renew() {
        let pods: Vec<Value> = (0..FRONT_MAX + 1)
            .map(|i| db(&format!("db{i:02}-0"), "StatefulSet", &format!("db{i:02}")))
            .collect();
        let (mut a, _) = allowed(pods);
        a.kubectl.bin = None;
        a.connected = true;
        let keys: Vec<String> = a
            .idbs("c")
            .iter()
            .map(|f| KubedogApp::idb_key(&f.id))
            .collect();
        a.prefs.logins = keys.clone();
        for key in [&keys[0], &keys[FRONT_MAX]] {
            let ticket = a.idb_begin("c", key, true, 0).unwrap();
            a.idb_answer("c", key, &ticket, &Ok("{}".into()));
        }
        a.refresh_idb(false);
        let data = |i: usize| a.idb_model(a.idbs("c")[i].clone()).data.clone();
        assert!(data(0).is_some() && data(FRONT_MAX).is_none());
    }

    fn put(a: &mut KubedogApp, kind: Kind, items: Vec<Value>) {
        a.lists.insert(
            KubedogApp::list_key("c", kind),
            ListState {
                items,
                fetched: Some(Instant::now()),
                ..Default::default()
            },
        );
    }

    /// Deployment "db" of `want` pods with one that is verified, and a pod of a ReplicaSet that isn't read, with `labels`.
    fn half_known(want: u64, labels: Value) -> (KubedogApp, String) {
        let mut member = db("db-1-a", "ReplicaSet", "db-1");
        member["metadata"]["labels"] = json!({ "app": "db", "pod-template-hash": "1" });
        let mut other = db("x-2-a", "ReplicaSet", "x-2");
        other["metadata"]["labels"] = labels;
        let mut a = sample(vec![member, other]);
        a.screenshot = None;
        put(
            &mut a,
            Kind::ReplicaSets,
            vec![
                json!({ "metadata": { "name": "db-1", "namespace": "shop", "uid": "db-1", "ownerReferences": [{ "kind": "Deployment", "name": "db", "uid": "dep", "controller": true, "apiVersion": "apps/v1" }] } }),
            ],
        );
        put(
            &mut a,
            Kind::Deployments,
            vec![
                json!({ "metadata": { "name": "db", "namespace": "shop", "uid": "dep" }, "spec": { "replicas": want, "selector": { "matchLabels": { "app": "db" } }, "template": db("x", "Deployment", "db") } }),
            ],
        );
        let key = KubedogApp::idb_key(&deployment(&a).id);
        a.prefs.logins.push(key.clone());
        (a, key)
    }

    fn deployment(a: &KubedogApp) -> Arc<Found> {
        a.idbs("c")
            .iter()
            .find(|f| f.id.kind == "Deployment")
            .unwrap()
            .clone()
    }

    fn titles(m: &Model) -> Vec<&str> {
        m.found.iter().map(|f| f.title.as_str()).collect()
    }

    #[test]
    fn an_unrelated_replica_set_raises_no_doubt() {
        let (a, _) = half_known(2, json!({ "app": "other" }));
        let m = a.idb_model(deployment(&a));
        assert!(!m.f.membership_unknown);
        assert_eq!(m.verdict.state, judge::State::Partly);
        assert!(titles(&m).contains(&"1 of 2 pods ready"));
        // One that is read and belongs to something else (a Rollout) can't be the Deployment's, whatever its labels.
        let (mut a, _) = half_known(2, json!({ "app": "db" }));
        assert!(
            deployment(&a).membership_unknown,
            "it may be one of its own"
        );
        let mut sets = a.lists[&KubedogApp::list_key("c", Kind::ReplicaSets)]
            .items
            .clone();
        sets.push(json!({ "metadata": { "name": "x-2", "namespace": "shop", "uid": "x-2", "ownerReferences": [{ "kind": "Rollout", "name": "x", "uid": "r", "controller": true, "apiVersion": "argoproj.io/v1alpha1" }] } }));
        put(&mut a, Kind::ReplicaSets, sets);
        assert!(!deployment(&a).membership_unknown);
        // Nor can one in another namespace.
        let (mut a, _) = half_known(2, json!({ "app": "db" }));
        let list = a
            .lists
            .get_mut(&KubedogApp::list_key("c", Kind::Pods))
            .unwrap();
        list.items[1]["metadata"]["namespace"] = json!("elsewhere");
        list.gen += 1;
        assert!(!deployment(&a).membership_unknown);
    }

    #[test]
    fn unread_replica_sets_without_a_likely_pod_raise_no_doubt() {
        for error in [None, Some("Forbidden".to_string())] {
            let (mut a, _) = half_known(1, json!({ "app": "other" }));
            a.lists
                .get_mut(&KubedogApp::list_key("c", Kind::Pods))
                .unwrap()
                .items
                .remove(0);
            a.lists.insert(
                KubedogApp::list_key("c", Kind::ReplicaSets),
                ListState {
                    fetched: error.as_ref().map(|_| Instant::now()),
                    error,
                    ..Default::default()
                },
            );
            let m = a.idb_model(deployment(&a));
            assert_eq!(m.verdict.headline, "It has no pods");
        }
    }

    #[test]
    fn doubt_about_members_keeps_what_is_confirmed() {
        let (mut a, key) = half_known(2, json!({ "app": "db" }));
        put(
            &mut a,
            Kind::Services,
            vec![
                json!({ "metadata": { "namespace": "shop", "name": "db" }, "spec": { "type": "LoadBalancer", "selector": { "app": "db" }, "ports": [{ "port": 7001 }] } }),
            ],
        );
        let m = a.idb_model(deployment(&a));
        assert!(m.f.membership_unknown && !titles(&m).contains(&"1 of 2 pods ready"));
        let ticket = a.idb_begin("c", &key, true, 0).unwrap();
        let said = json!({ "licence": { "type": "trial", "days_remaining": -1 }, "open": true, "pods": [{ "name": "db-1-a", "ready": false, "disk_full": true, "metrics": 200 }] });
        a.idb_answer("c", &key, &ticket, &Ok(said.to_string()));
        let m = a.idb_model(deployment(&a));
        let all = titles(&m);
        for t in [
            "The trial has ended",
            "Its disk is full",
            "db-1-a says it isn't ready",
            "Reachable from outside, maybe without a login",
            judge::MEMBERS,
        ] {
            assert!(all.contains(&t), "{t} in {all:?}");
        }
        assert_eq!(
            (m.verdict.state, m.verdict.tone, m.verdict.headline.as_str()),
            (judge::State::Look, Tone::Danger, "The trial has ended")
        );
        // For AI too: what is confirmed, and that the rest isn't known. No count of ready pods.
        a.ns_filter = None;
        let facts = a.idb_facts(&["c".to_string()]);
        let of = |t: &str| facts.iter().any(|f| f.contains(t));
        assert!(
            of("Deployment db in shop: pod membership not known")
                && of("IndentiaDB db: The trial has ended")
                && of("IndentiaDB db: Its disk is full"),
            "{facts:?}"
        );
        assert!(
            !of("IndentiaDB db (Trial) in shop: To look at, 1 of 2"),
            "{facts:?}"
        );
    }

    #[test]
    fn doubt_about_members_says_nothing_of_the_whole() {
        let (mut a, _) = half_known(3, json!({ "app": "db" }));
        let list = a
            .lists
            .get_mut(&KubedogApp::list_key("c", Kind::Pods))
            .unwrap();
        list.items[0]["status"]["conditions"][0]["status"] = json!("False");
        list.items[0]["status"]["containerStatuses"] = status(
            "one",
            5,
            json!({ "waiting": { "reason": "CrashLoopBackOff" } }),
        );
        list.gen += 1;
        let m = a.idb_model(deployment(&a));
        let all = titles(&m);
        assert!(
            all.contains(&"It keeps stopping") && !all.contains(&"No pod is ready"),
            "{all:?}"
        );
        assert_eq!(
            (m.verdict.state, m.verdict.headline.as_str()),
            (judge::State::Look, "It keeps stopping"),
            "the other pods may be fine"
        );
        // Only waiting: the others may run already.
        let list = a
            .lists
            .get_mut(&KubedogApp::list_key("c", Kind::Pods))
            .unwrap();
        list.items[0]["status"]["containerStatuses"] = status(
            "one",
            0,
            json!({ "waiting": { "reason": "ContainerCreating" } }),
        );
        list.items[0]["spec"]["volumes"] =
            json!([{ "name": "d", "persistentVolumeClaim": { "claimName": "d" } }]);
        list.items[0]["spec"]["containers"][0]["volumeMounts"] = json!([{ "name": "d" }]);
        list.gen += 1;
        assert_eq!(
            a.idb_model(deployment(&a)).verdict.state,
            judge::State::Unknown
        );
    }

    #[cfg(unix)]
    struct Stage {
        dir: std::path::PathBuf,
        /// What was asked of the made-up pod.
        asked: Arc<std::sync::Mutex<Vec<String>>>,
        answer: Arc<std::sync::atomic::AtomicBool>,
    }

    #[cfg(unix)]
    impl Drop for Stage {
        fn drop(&mut self) {
            self.answer.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[cfg(unix)]
    fn wait(what: &str, mut done: impl FnMut() -> bool) {
        let began = Instant::now();
        while !done() {
            assert!(began.elapsed() < Duration::from_secs(10), "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A stand-in kubectl whose port forward waits for the file `go`, and a server on this computer behind it that
    /// holds its answers until `answer` is set.
    #[cfg(unix)]
    fn stage(a: &mut KubedogApp, name: &str) -> Stage {
        use std::io::{BufRead, Write};
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("kubedog-idb-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        std::fs::write(
            dir.join("pod.json"),
            db("db-0", "StatefulSet", "db").to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join("set.json"),
            json!({"metadata":{"uid":"db"}}).to_string(),
        )
        .unwrap();
        let d = dir.display();
        let script = format!("#!/bin/sh\ncase \" $* \" in\n*' port-forward '*) echo $$ > '{d}/forward'; while [ ! -f '{d}/go' ]; do [ -d '{d}' ] || exit 1; sleep 0.05; done; echo 'Forwarding from 127.0.0.1:{port} -> 7001'; exec sleep 30;;\n*' get pods '*) cat '{d}/pod.json';;\n*' get statefulsets.apps '*) cat '{d}/set.json';;\n*) exit 1;;\nesac\n");
        let bin = dir.join("kubectl");
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        a.kubectl = Kubectl {
            bin: Some(bin),
            kubeconfig: None,
            helm: None,
            cnpg: None,
            wsl: None,
        };
        let asked = Arc::new(std::sync::Mutex::new(vec![]));
        let answer = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (seen, go) = (asked.clone(), answer.clone());
        std::thread::spawn(move || {
            for s in server.incoming() {
                let Ok(s) = s else { return };
                let (seen, go) = (seen.clone(), go.clone());
                std::thread::spawn(move || {
                    let mut r = std::io::BufReader::new(s);
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if let Some(path) =
                            line.strip_prefix("GET ").and_then(|l| l.split(' ').next())
                        {
                            seen.lock().unwrap().push(path.to_string());
                        }
                        if line == "\r\n" {
                            while !go.load(std::sync::atomic::Ordering::SeqCst) {
                                std::thread::sleep(Duration::from_millis(5));
                            }
                            let _ = r.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\n\r\n{\"type\":\"trial\"}");
                        }
                    }
                });
            }
        });
        Stage { dir, asked, answer }
    }

    /// Whether the stand-in's port forward still runs.
    #[cfg(unix)]
    fn forwarding(s: &Stage) -> bool {
        let pid = std::fs::read_to_string(s.dir.join("forward")).unwrap();
        std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    #[cfg(unix)]
    fn reply(a: &mut KubedogApp) -> Result<String, String> {
        match a.rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Msg::Idb {
                ctx,
                key,
                ticket,
                result,
            } => {
                a.idb_answer(&ctx, &key, &ticket, &result);
                result
            }
            _ => panic!("another message"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn asks_the_three_addresses_when_nothing_changes() {
        let (mut a, _) = allowed(vec![db("db-0", "StatefulSet", "db")]);
        let s = stage(&mut a, "asks");
        s.answer.store(true, std::sync::atomic::Ordering::SeqCst);
        std::fs::write(s.dir.join("go"), "").unwrap();
        a.ask_idb(a.idbs("c")[0].clone(), true, 0);
        let got: Value = serde_json::from_str(&reply(&mut a).unwrap()).unwrap();
        assert_eq!(
            *s.asked.lock().unwrap(),
            ["/_license", "/ready", "/metrics"]
        );
        assert_eq!(
            (&got["licence"]["type"], &got["errors"]),
            (&json!("trial"), &json!([]))
        );
        assert!(answer_data(&a).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn ending_access_during_setup_asks_the_pod_nothing() {
        for how in ["off", "stop"] {
            let (mut a, key) = allowed(vec![db("db-0", "StatefulSet", "db")]);
            let s = stage(&mut a, how);
            a.ask_idb(a.idbs("c")[0].clone(), true, 0);
            wait("the forward starts", || {
                s.dir.join("forward").metadata().is_ok_and(|m| m.len() > 0)
            });
            if how == "off" {
                a.set_powers(vec!["indentiadb".into()], powers::Choice::Off);
            } else {
                a.prefs.logins.clear();
                a.idb_revoke(&key);
            }
            // The forward ends without waiting for its setup.
            let _ = reply(&mut a);
            assert!(!forwarding(&s));
            assert!(s.asked.lock().unwrap().is_empty());
            a.switches_mut().clear();
            assert!(answer_data(&a).is_none());
        }
    }

    #[cfg(unix)]
    #[test]
    fn ending_access_during_a_request_stops_it_and_the_ones_after() {
        for how in ["off-get", "stop-get", "reconnect-get"] {
            let (mut a, key) = allowed(vec![db("db-0", "StatefulSet", "db")]);
            let s = stage(&mut a, how);
            std::fs::write(s.dir.join("go"), "").unwrap();
            a.ask_idb(a.idbs("c")[0].clone(), true, 0);
            wait("the first request", || !s.asked.lock().unwrap().is_empty());
            match how {
                "off-get" => a.set_powers(vec!["indentiadb".into()], powers::Choice::Off),
                "stop-get" => {
                    a.prefs.logins.clear();
                    a.idb_revoke(&key);
                }
                _ => a.reset_idb("c"),
            }
            // It comes back although the pod never answered.
            let _ = reply(&mut a);
            assert!(!forwarding(&s));
            s.answer.store(true, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(*s.asked.lock().unwrap(), ["/_license"]);
        }
    }

    #[test]
    fn permission_is_asked_between_the_requests() {
        let paths = ["/a", "/b", "/c"];
        let mut seen = vec![];
        let on = std::cell::Cell::new(true);
        let got = ask_each(&paths, &|| on.get(), |p| {
            seen.push(p.to_string());
            on.set(false);
            Ok(vec![(200, String::new())])
        });
        assert!(got.is_err());
        assert_eq!(seen, ["/a"]);
        // One that gives nothing doesn't take the others with it; nothing at all is an error.
        let one = |ok: &'static str| {
            ask_each(&paths, &|| true, move |p| {
                if p == ok {
                    Ok(vec![(200, "x".into())])
                } else {
                    Err(format!("no {p}"))
                }
            })
        };
        assert_eq!(
            one("/b").unwrap(),
            [(0, String::new()), (200, "x".into()), (0, String::new())]
        );
        assert_eq!(one("/x").unwrap_err(), "no /a");
    }
}
