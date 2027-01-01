//! Readiness: before an upgrade, before a drain, what expires, what's wasted, and old config. Everything is read;
//! what can be changed from here goes through the lock. (Who may do what, and what's unsafe, are in Security.)

use super::efficiency::{asks_of, limit_of, list, request_question, too_little, DayBook, PodUse, Want};
use super::face::{many, Face, Fact, Side};
use super::incident::{chip_button, tab_strip};
use super::ops::{ns_of, obj, table, text, worst_first, Item};
use super::pg::panel;
use super::podxray::Go;
use super::work::{name_of, said};
use super::*;

const TABS: [&str; 5] = ["Upgrade", "Drain", "Expiry", "Efficiency", "Old config"];
/// The tab with what's used, reserved and wasted.
pub(super) const EFFICIENCY: usize = 3;
/// The tab with the apps that run old config.
pub(super) const OLD_CONFIG: usize = 4;

#[derive(Default)]
pub(super) struct Ready {
    tab: usize,
    /// Nodes to rehearse a drain of, and what came out.
    nodes: HashSet<(String, String)>,
    plan: Option<Plan>,
    /// Per cluster: when "can it lose a node?" was worked out, and the answer.
    pub(super) loss: HashMap<String, (Instant, nodeloss::Loss)>,
    /// "cluster|namespace" (or "cluster|" for all of it) where the person asked for secrets' times.
    pub(super) secret_times: HashSet<String>,
}

// ---------- drain ----------

#[derive(Clone, Default, Debug)]
pub(super) struct Plan {
    /// (pod's namespace, name, where it goes or why it has no place)
    pub moves: Vec<(String, String, Result<String, String>)>,
    pub stay: usize,
    pub lost: Vec<String>,
    pub scratch: Vec<String>,
    pub waits: Vec<String>,
    pub down: Vec<String>,
}

fn owner(p: &Value) -> (String, String) {
    let r = &p["metadata"]["ownerReferences"][0];
    (text(&r["kind"]), text(&r["name"]))
}

/// Where everything would go when these nodes are drained.
pub(super) fn rehearse(away: &HashSet<String>, nodes: &[&Value], pods: &[&Value], budgets: &[&Value]) -> Plan {
    let mut plan = Plan::default();
    let live: Vec<&Value> = pods.iter().filter(|p| !matches!(p["status"]["phase"].as_str(), Some("Succeeded" | "Failed"))).copied().collect();
    let mut on: HashMap<String, Vec<&Value>> = HashMap::new();
    for p in &live {
        if let Some(n) = p["spec"]["nodeName"].as_str().filter(|n| !away.contains(*n)) {
            on.entry(n.to_string()).or_default().push(p);
        }
    }
    let targets: Vec<&Value> = nodes.iter().filter(|n| !away.contains(name_of(n))).copied().collect();
    let mut go: Vec<&Value> = vec![];
    for p in live.iter().filter(|p| p["spec"]["nodeName"].as_str().map(|n| away.contains(n)).unwrap_or(false)) {
        let mirror = !p["metadata"]["annotations"]["kubernetes.io/config.mirror"].is_null();
        let (kind, _) = owner(p);
        if mirror || kind == "DaemonSet" || kind == "Node" {
            plan.stay += 1;
            continue;
        }
        let full = format!("{}/{}", ns_of(p), name_of(p));
        if kind.is_empty() {
            plan.lost.push(full.clone());
        }
        if p["spec"]["volumes"].as_array().into_iter().flatten().any(|v| v["emptyDir"].is_object()) {
            plan.scratch.push(full);
        }
        go.push(p);
    }
    // Budgets that don't allow so many to go.
    for b in budgets {
        if !b["spec"]["selector"].is_object() {
            continue;
        }
        let hit = go.iter().filter(|p| ns_of(p) == ns_of(b) && podnet::selector_matches(&b["spec"]["selector"], &p["metadata"]["labels"])).count() as i64;
        let may = b["status"]["disruptionsAllowed"].as_i64().unwrap_or(0);
        if hit > 0 && may == 0 && b["metadata"]["ownerReferences"][0]["apiVersion"].as_str().unwrap_or("").starts_with("postgresql.cnpg.io") {
            plan.waits.push(format!("{}/{}: waits until CloudNativePG has moved the primary", ns_of(b), name_of(b)));
        } else if hit > 0 && may == 0 {
            plan.waits.push(format!("{}/{}: allows none to go, {} would have to", ns_of(b), name_of(b), many(hit, "pod")));
        } else if hit > may {
            plan.waits.push(format!("{}/{}: lets {may} go at a time, so {} go one after another", ns_of(b), name_of(b), many(hit, "pod")));
        }
    }
    // Apps that have all their ready pods here.
    let mut by: HashMap<(String, String, String), (usize, usize)> = HashMap::new();
    for p in &live {
        let (k, n) = owner(p);
        if k.is_empty() || k == "DaemonSet" || k == "Job" || k == "Node" {
            continue;
        }
        let e = by.entry((ns_of(p).to_string(), k, n)).or_default();
        e.0 += 1;
        if p["spec"]["nodeName"].as_str().map(|n| away.contains(n)).unwrap_or(false) {
            e.1 += 1;
        }
    }
    plan.down = by.into_iter().filter(|(_, (all, here))| all == here && *here > 0).map(|((ns, k, n), (all, _))| format!("{ns}/{}{}", if k == "ReplicaSet" { n.rsplit_once('-').map(|x| x.0.to_string()).unwrap_or(n) } else { n }, if all > 1 { format!(" (all {all} pods)") } else { String::new() })).collect();
    plan.down.sort();
    // The biggest first, each where it fits.
    let mem = |p: &Value| resources::requests(Kind::Pods, p)[2];
    go.sort_by(|a, b| mem(b).partial_cmp(&mem(a)).unwrap_or(std::cmp::Ordering::Equal));
    let none = vec![];
    for p in go {
        let mut best: Option<(&str, usize)> = None;
        let mut why: HashMap<String, usize> = HashMap::new();
        for n in &targets {
            let here = on.get(name_of(n)).unwrap_or(&none);
            let no = podplace::against(p, n, here);
            if no.is_empty() {
                if best.map(|b| here.len() < b.1).unwrap_or(true) {
                    best = Some((name_of(n), here.len()));
                }
            } else {
                for w in no {
                    *why.entry(w).or_default() += 1;
                }
            }
        }
        let r = match best {
            Some((n, _)) => {
                on.entry(n.to_string()).or_default().push(p);
                Ok(n.to_string())
            }
            None => {
                let mut w: Vec<(String, usize)> = why.into_iter().collect();
                w.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
                Err(w.into_iter().take(3).map(|(w, n)| format!("{w} ({n})")).collect::<Vec<_>>().join(", "))
            }
        };
        plan.moves.push((ns_of(p).into(), name_of(p).into(), r));
    }
    plan.moves.sort_by(|a, b| a.2.is_ok().cmp(&b.2.is_ok()).then(a.0.cmp(&b.0)).then(a.1.cmp(&b.1)));
    plan
}

// ---------- security ----------

/// What's unsafe about a pod, with weights.
pub(super) fn unsafe_bits(p: &Value) -> Vec<(u32, String)> {
    let mut v: Vec<(u32, String)> = vec![];
    let spec = &p["spec"];
    for (k, w, t) in [("hostNetwork", 6, "uses the node's network"), ("hostPID", 8, "sees the node's processes"), ("hostIPC", 6, "shares the node's memory segments")] {
        if spec[k] == true {
            v.push((w, t.into()));
        }
    }
    for x in spec["volumes"].as_array().into_iter().flatten() {
        if let Some(h) = x["hostPath"]["path"].as_str() {
            v.push((if h == "/" || h.contains("docker.sock") || h.contains("crio.sock") || h.contains("containerd.sock") { 9 } else { 3 }, format!("mounts {h} of the node")));
        }
    }
    let psc = &spec["securityContext"];
    for c in pod::containers(p) {
        let n = text(&c["name"]);
        let sc = &c["securityContext"];
        let get = |k: &str| if sc[k].is_null() { &psc[k] } else { &sc[k] };
        if sc["privileged"] == true {
            v.push((10, format!("{n} is privileged")));
        } else {
            let user = get("runAsUser").as_i64();
            if user == Some(0) {
                v.push((6, format!("{n} runs as root")));
            } else if user.is_none() && get("runAsNonRoot") != &Value::Bool(true) {
                v.push((3, format!("{n} may run as root")));
            }
            if sc["allowPrivilegeEscalation"] != false {
                v.push((1, format!("{n} may gain more rights")));
            }
        }
        for a in sc["capabilities"]["add"].as_array().into_iter().flatten().filter_map(|x| x.as_str()) {
            let w = if matches!(a, "SYS_ADMIN" | "ALL" | "NET_ADMIN" | "SYS_PTRACE" | "SYS_MODULE") { 7 } else { 2 };
            v.push((w, format!("{n} has {a}")));
        }
        let img = c["image"].as_str().unwrap_or("");
        let last = img.rsplit('/').next().unwrap_or(img);
        if !img.contains('@') && (last.ends_with(":latest") || !last.contains(':')) {
            v.push((2, format!("{n} uses “latest”")));
        }
        if c["resources"]["limits"]["memory"].is_null() {
            v.push((1, format!("{n} has no memory limit")));
        }
        let s = c["env"].as_array().into_iter().flatten().filter(|e| e["valueFrom"]["secretKeyRef"].is_object()).count() + c["envFrom"].as_array().into_iter().flatten().filter(|e| e["secretRef"].is_object()).count();
        if s > 0 {
            v.push((1, format!("{n} takes secrets as variables")));
        }
    }
    v
}

/// New requests to set: for what, the command, and the question before it.
type Apply = (Selected, Vec<String>, String);

/// A workload whose requests could change: its weight in the order, its cells, and what to set when that's known.
type Resize = (f64, Item, Option<Apply>);

/// The words of a table of those: `what` goes before the second column, `none` is for when there are none, `note`
/// comes last.
struct Words<'a> {
    title: String,
    sub: &'a str,
    what: &'a str,
    none: String,
    note: String,
}

/// The pods of a cluster that aren't over, by the workload that made them, gone through once: with many workloads and
/// many pods, going through all pods for each is slow.
struct PodsBy<'a> {
    uid: HashMap<&'a str, Vec<&'a Value>>,
    /// A deployment's (namespace, name), when the replica sets between them aren't read.
    name: HashMap<(&'a str, &'a str), Vec<&'a Value>>,
}

impl<'a> PodsBy<'a> {
    fn new(pods: Vec<&'a Value>, sets: Option<Vec<&'a Value>>) -> Self {
        fn owners(o: &Value) -> impl Iterator<Item = &str> {
            o["metadata"]["ownerReferences"].as_array().into_iter().flatten().filter_map(|r| r["uid"].as_str()).filter(|u| !u.is_empty())
        }
        let by_name = sets.is_none();
        let above: HashMap<&str, &str> = sets.into_iter().flatten().filter_map(|s| Some((s["metadata"]["uid"].as_str()?, owners(s).next()?))).collect();
        let mut out = PodsBy { uid: HashMap::new(), name: HashMap::new() };
        for p in pods.into_iter().filter(|p| !matches!(p["status"]["phase"].as_str(), Some("Succeeded" | "Failed"))) {
            for u in owners(p) {
                out.uid.entry(above.get(u).copied().unwrap_or(u)).or_default().push(p);
            }
            let r = &p["metadata"]["ownerReferences"][0];
            if let (true, true, Some((n, _))) = (by_name, r["kind"] == "ReplicaSet", r["name"].as_str().and_then(|n| n.rsplit_once('-'))) {
                out.name.entry((ns_of(p), n)).or_default().push(p);
            }
        }
        // The newest last.
        for l in out.uid.values_mut().chain(out.name.values_mut()) {
            l.sort_by(|a, b| a["metadata"]["creationTimestamp"].as_str().cmp(&b["metadata"]["creationTimestamp"].as_str()));
        }
        out
    }

    fn of(&self, kind: Kind, o: &'a Value) -> &[&'a Value] {
        let by_uid = self.uid.get(o["metadata"]["uid"].as_str().unwrap_or(""));
        by_uid.or_else(|| self.name.get(&(ns_of(o), name_of(o))).filter(|_| kind == Kind::Deployments)).map(|l| l.as_slice()).unwrap_or_default()
    }
}

/// A round figure with half as much again on top: (cpu m, memory Mi).
pub(super) fn suggest(cpu: f64, mem: f64) -> (i64, i64) {
    let c = ((cpu * 1.5 / 10.0).ceil() * 10.0).max(10.0) as i64;
    let m = ((mem * 1.5 / 1048576.0 / 16.0).ceil() * 16.0).max(32.0) as i64;
    (c, m)
}

impl KubedogApp {
    pub(super) fn ready_tab(&self) -> usize {
        self.ready.tab
    }

    pub(super) fn ready_kinds(&self) -> Vec<Kind> {
        match self.ready.tab {
            0 => vec![Kind::Nodes, Kind::PodDisruptionBudgets, Kind::Deployments, Kind::StatefulSets, Kind::Pods, Kind::MutatingWebhooks, Kind::ValidatingWebhooks, Kind::Services, Kind::EndpointSlices],
            1 => vec![Kind::Nodes, Kind::Pods, Kind::PodDisruptionBudgets],
            2 => vec![Kind::Ingresses, Kind::Deployments, Kind::StatefulSets, Kind::DaemonSets],
            OLD_CONFIG => vec![Kind::Pods],
            EFFICIENCY => vec![Kind::Nodes, Kind::Pods, Kind::Deployments, Kind::StatefulSets, Kind::DaemonSets, Kind::CronJobs, Kind::Jobs, Kind::ReplicaSets, Kind::PersistentVolumeClaims, Kind::PersistentVolumes, Kind::ConfigMaps, Kind::Services, Kind::EndpointSlices, Kind::Ingresses, Kind::ServiceAccounts],
            _ => vec![],
        }
    }

    pub(super) fn refresh_readiness(&mut self, force: bool) {
        if self.view != View::Readiness || self.power_off("readiness") {
            return;
        }
        for c in self.active.clone() {
            match self.ready.tab {
                0 => {
                    let a = ["--context", &c, "version", "-o", "json", &format!("--request-timeout={}", kube::REQUEST_TIMEOUT)].iter().map(|s| s.to_string()).collect::<Vec<_>>();
                    self.ask(&format!("version|{c}"), 600, force, move |k| k.run(&a));
                    // The certificates cert-manager made are part of the upgrade verdict.
                    if !self.power_off("certs") {
                        self.read_custom("certificates.cert-manager.io", 120, force);
                    }
                }
                2 => {
                    self.read_custom("certificates.cert-manager.io", 120, force);
                    self.ask_tls(&c, force);
                }
                EFFICIENCY => {
                    let ctx = c.clone();
                    let (reach, seen) = (self.reach(&c), self.namespaces.get(&c).cloned().unwrap_or_default());
                    self.ask(&format!("secretnames|{c}"), 300, force, move |k| {
                        // Names and types only.
                        let t = reach.each(k, &ctx, true, &seen, |ns| scope::get_args(&ctx, "secrets", ns, &["-o", "go-template={{range .items}}{{.metadata.namespace}}{{\"\\t\"}}{{.metadata.name}}{{\"\\t\"}}{{.type}}{{\"\\t\"}}{{if .metadata.ownerReferences}}owned{{end}}{{\"\\n\"}}{{end}}"]))?.concat();
                        let l: Vec<Value> = t.lines().filter_map(|l| { let f: Vec<&str> = l.split('\t').collect(); (f.len() >= 3).then(|| serde_json::json!({"ns": f[0], "name": f[1], "type": f[2], "owned": f.get(3) == Some(&"owned")})) }).collect();
                        Ok(Value::Array(l).to_string())
                    });
                }
                OLD_CONFIG => {
                    self.ask_config_times(&c, "", "configmap", force);
                    if self.ready.secret_times.contains(&format!("{c}|")) {
                        self.ask_config_times(&c, "", "secret", force);
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn readiness_view(&mut self, ui: &mut Ui) {
        if self.power_off("readiness") {
            self.header(ui, false, None, false);
            said(ui, "Readiness is switched off in Settings > Superpowers.", TEXT_SUBTLE());
            return;
        }
        if self.screenshot.is_some() {
            if let Some(t) = std::env::var("KUBEDOG_SHOT_TAB").ok().and_then(|t| t.parse().ok()).filter(|t| *t < TABS.len()) {
                if self.ready.tab != t {
                    self.ready.tab = t;
                    self.refresh_current(false);
                }
            }
        }
        self.header(ui, true, Some("Readiness".into()), true);
        let mut tab = self.ready.tab;
        ui.horizontal(|ui| tab_strip(ui, &TABS, &mut tab));
        if tab != self.ready.tab {
            self.ready.tab = tab;
            self.refresh_current(false);
        }
        ui.add_space(8.0);
        let mut go: Option<Go> = None;
        self.page_scroll().id_salt(("ready", tab)).show(ui, |ui| {
            go = match tab {
                0 => self.upgrade(ui),
                1 => self.drain_rehearsal(ui),
                2 => self.expiry(ui),
                EFFICIENCY => self.waste(ui),
                _ => self.old_config_tab(ui),
            };
            ui.add_space(20.0);
        });
        if let Some(g) = go {
            self.go_to(g);
        }
    }

    pub(super) fn not_read(&self, kinds: &[Kind]) -> Vec<String> {
        let mut v: Vec<String> = self.active.iter().filter(|c| self.ctx_shown(c)).flat_map(|c| kinds.iter().filter_map(|k| self.missing(c, *k))).collect();
        v.sort();
        v.dedup();
        v
    }

    /// As `not_read`, with lists whose reading failed and those that couldn't be read in every namespace chosen.
    pub(super) fn not_known(&self, kinds: &[Kind]) -> Vec<String> {
        let mut v: Vec<String> = vec![];
        for c in self.active.iter().filter(|c| self.ctx_shown(c)) {
            for k in kinds {
                let failed = || self.lists.get(&Self::list_key(c, *k)).and_then(|l| l.by_ns.as_ref()).map_or(0, |b| b.failed.iter().filter(|f| self.ns_ok(&f.0)).count());
                v.extend(self.unread(c, *k).or_else(|| Some(failed()).filter(|n| *n > 0).map(|n| format!("{} couldn't be read in {}", k.label(), many(n as i64, "namespace")))));
            }
        }
        v.sort();
        v.dedup();
        v
    }

    fn upgrade(&mut self, ui: &mut Ui) -> Option<Go> {
        let mut go = None;
        let mut items: Vec<Item> = vec![];
        let mut versions: Vec<String> = vec![];
        let mut checks: Vec<(String, String, Vec<upgrade::Check>)> = vec![];
        let shown: Vec<String> = self.active.iter().filter(|c| self.ctx_shown(c)).cloned().collect();
        for c in &shown {
            let start = items.len();
            let pre = if self.active.len() > 1 { format!("{} · ", ctx_label(c)) } else { String::new() };
            let ver = match self.answer(&format!("version|{c}")) { Some(Ok(v)) => text(&v["serverVersion"]["gitVersion"]), _ => String::new() };
            let minor = |v: &str| v.trim_start_matches('v').split('.').nth(1).and_then(|m| m.parse::<i64>().ok());
            if !ver.is_empty() {
                versions.push(format!("{pre}{ver}"));
            }
            // Nodes behind the server.
            let mut kubelets: Vec<String> = vec![];
            for n in self.refs(c, Kind::Nodes, "").unwrap_or_default() {
                let k = text(&n["status"]["nodeInfo"]["kubeletVersion"]);
                let behind = minor(&ver).zip(minor(&k)).map(|(a, b)| a - b).unwrap_or(0);
                if behind >= 1 {
                    items.push(Item::new(if behind >= 3 { Tone::Danger } else { Tone::Warning }, vec!["Node behind".into(), format!("{pre}{}", name_of(n)), format!("kubelet {k}, the server has {ver}")]).go(Some(obj(c, Kind::Nodes, "", name_of(n)))));
                }
                if n["spec"]["unschedulable"] == true {
                    items.push(Item::new(Tone::Warning, vec!["Node cordoned".into(), format!("{pre}{}", name_of(n)), "its room isn't there for a rolling upgrade".into()]).go(Some(obj(c, Kind::Nodes, "", name_of(n)))));
                }
                if !kubelets.contains(&k) {
                    kubelets.push(k);
                }
            }
            // Budgets that stop a drain.
            for b in self.refs(c, Kind::PodDisruptionBudgets, "").unwrap_or_default().into_iter().filter(|b| self.ns_ok(ns_of(b))) {
                if b["status"]["expectedPods"].as_i64().unwrap_or(0) > 0 && b["status"]["disruptionsAllowed"].as_i64().unwrap_or(0) == 0 {
                    let cnpg = b["metadata"]["ownerReferences"][0]["apiVersion"].as_str().unwrap_or("").starts_with("postgresql.cnpg.io");
                    items.push(Item::new(if cnpg { Tone::Info } else { Tone::Danger }, vec![if cnpg { "Postgres primary" } else { "Blocks draining" }.into(), format!("{pre}{}/{}", ns_of(b), name_of(b)), format!("its budget allows no pod to go: {} of {} healthy{}", b["status"]["currentHealthy"], b["status"]["desiredHealthy"], if cnpg { "; CloudNativePG moves the primary away first" } else { "" })]).go(Some(obj(c, Kind::PodDisruptionBudgets, ns_of(b), name_of(b)))));
                }
            }
            // Apps that stop when their one pod moves.
            for k in [Kind::Deployments, Kind::StatefulSets] {
                for o in self.refs(c, k, "").unwrap_or_default().into_iter().filter(|o| self.ns_ok(ns_of(o)) && o["spec"]["replicas"].as_i64().unwrap_or(1) == 1) {
                    items.push(Item::new(Tone::Info, vec!["Single replica".into(), format!("{pre}{}/{}", ns_of(o), name_of(o)), "down while its pod moves to another node".into()]).go(Some(obj(c, k, ns_of(o), name_of(o)))));
                }
            }
            // Webhooks that may refuse everything.
            for k in [Kind::MutatingWebhooks, Kind::ValidatingWebhooks] {
                for o in self.refs(c, k, "").unwrap_or_default() {
                    for w in o["webhooks"].as_array().into_iter().flatten().filter(|w| w["failurePolicy"] != "Ignore") {
                        let s = &w["clientConfig"]["service"];
                        let (Some(n), Some(ns)) = (s["name"].as_str(), s["namespace"].as_str()) else { continue };
                        let exists = self.refs(c, Kind::Services, ns).map(|l| l.iter().any(|x| name_of(x) == n));
                        let ready = self.service_ready(c, ns, n);
                        if exists == Some(false) || matches!(ready, Some((0, _))) {
                            items.push(Item::new(Tone::Danger, vec!["Webhook without an answer".into(), format!("{pre}{}", name_of(o)), format!("{}: service {ns}/{n} {}, so what it's asked about is refused", text(&w["name"]), if exists == Some(false) { "doesn't exist" } else { "has no ready endpoints" })]).go(Some(obj(c, k, "", name_of(o)))));
                        } else if matches!(ready, Some((1, 1))) && w["rules"].as_array().into_iter().flatten().any(|r| r["apiGroups"].as_array().into_iter().flatten().any(|g| matches!(g.as_str(), Some("" | "*"))) && r["resources"].as_array().into_iter().flatten().any(|x| matches!(x.as_str(), Some("pods" | "*" | "*/*")))) {
                            items.push(Item::new(Tone::Warning, vec!["Webhook on one pod".into(), format!("{pre}{}", name_of(o)), format!("{}: while {ns}/{n} moves, new pods are refused", text(&w["name"]))]).go(Some(obj(c, k, "", name_of(o)))));
                        }
                    }
                }
            }
            // Kinds that are stored in, or only served as, an old version.
            let crds = self.lists.get(&Self::list_key(c, Kind::CustomResourceDefinitions)).map(|l| l.items.as_slice()).unwrap_or(&[]);
            for d in crds {
                let old: Vec<String> = d["spec"]["versions"].as_array().into_iter().flatten().filter(|v| v["deprecated"] == true && v["storage"] == true).map(|v| text(&v["name"])).collect();
                if !old.is_empty() {
                    items.push(Item::new(Tone::Warning, vec!["Old custom kind".into(), format!("{pre}{}", name_of(d)), format!("stored as {}, which is deprecated", old.join(", "))]).go(Some(obj(c, Kind::CustomResourceDefinitions, "", name_of(d)))));
                }
            }
            // APIs in use that will go: the server counts them itself.
            let key = format!("apis|{c}");
            match self.powers.answers.get(&key) {
                None => {
                    // A picture of this page can show the answers as if the buttons were pressed (reads only).
                    if self.screenshot.is_some() && std::env::var("KUBEDOG_SHOT_UPGRADE").is_ok() {
                        self.ask_apis(c);
                        self.ask_tls(c, false);
                    }
                }
                Some(Some(Ok(v))) => {
                    for a in v.as_array().into_iter().flatten() {
                        let gone = text(&a["removed"]);
                        items.push(Item::new(if gone.is_empty() { Tone::Info } else { Tone::Danger }, vec!["Old API in use".into(), format!("{pre}{} {}", text(&a["resource"]), text(&a["version"])), if gone.is_empty() { "deprecated; when it goes isn't known".into() } else { format!("gone in Kubernetes {gone}") }]));
                    }
                }
                Some(Some(Err(e))) => items.push(Item::new(Tone::Muted, vec!["Old APIs".into(), format!("{pre}not known"), truncate(e, 200)])),
                _ => {}
            }
            let rows: Vec<(Tone, String)> = items[start..].iter().map(|i| (i.tone, i.cells[0].clone())).collect();
            let list = self.upgrade_checks(c, &rows);
            checks.push((c.clone(), versions.last().cloned().unwrap_or_default(), list));
        }
        let gone = self.not_read(&[Kind::Nodes, Kind::PodDisruptionBudgets, Kind::MutatingWebhooks, Kind::ValidatingWebhooks, Kind::Deployments]);
        let mut asked = upgrade::Act::None;
        for (c, sub, list) in &checks {
            let (tone, head) = upgrade::verdict(list);
            let pre = if self.active.len() > 1 { format!("{}: ", ctx_label(c)) } else { String::new() };
            face::show(ui, &Face { tone, head: format!("{pre}{head}"), sub: if sub.is_empty() { "reading the version…".into() } else { sub.clone() }, notes: if gone.is_empty() { vec![] } else { vec![format!("Not looked at: {}.", gone.join("; "))] }, pills: vec![], facts: vec![] }, Side::None);
            ui.add_space(8.0);
            let a = self.checks_card(ui, list);
            if a != upgrade::Act::None {
                asked = a;
            }
            ui.add_space(10.0);
        }
        match asked {
            upgrade::Act::Tab(n, _) => {
                self.ready.tab = n;
                self.refresh_current(false);
            }
            upgrade::Act::Apis(c) => self.ask_apis(&c),
            upgrade::Act::Tls(c) => self.ask_tls(&c, true),
            upgrade::Act::None => {}
        }
        self.bad_switch(ui);
        let mut items = self.op_filter(items);
        worst_first(&mut items);
        go = table(ui, &format!("What to know ({})", items.len()), "", &[("What", 0.18), ("Where", 0.36), ("Why", 0.46)], &items, 200, "Nothing.").or(go);
        go
    }

    fn drain_rehearsal(&mut self, ui: &mut Ui) -> Option<Go> {
        let mut go = self.lose_a_node(ui);
        let mut all: Vec<(String, String, String)> = vec![];
        for c in self.active.iter().filter(|c| self.ctx_shown(c)) {
            for n in self.refs(c, Kind::Nodes, "").unwrap_or_default() {
                all.push((c.clone(), name_of(n).into(), text(&n["metadata"]["labels"]["topology.kubernetes.io/zone"])));
            }
        }
        if self.screenshot.is_some() && self.ready.nodes.is_empty() {
            if let Some(n) = std::env::var("KUBEDOG_SHOT_OBJ").ok().and_then(|o| all.iter().find(|a| a.1 == o).cloned()) {
                self.ready.nodes.insert((n.0, n.1));
                self.ready.plan = None;
            }
        }
        let mut changed = false;
        card(ui, |ui| {
            panel(ui, "Nodes to drain", "nothing is drained: it's worked out from what's running now");
            ui.horizontal_wrapped(|ui| {
                for (c, n, _) in &all {
                    let key = (c.clone(), n.clone());
                    let on = self.ready.nodes.contains(&key);
                    if chip_button(ui, n, on) {
                        changed = true;
                        if !self.ready.nodes.remove(&key) {
                            self.ready.nodes.insert(key);
                        }
                    }
                }
            });
            let mut zones: Vec<&str> = all.iter().map(|a| a.2.as_str()).filter(|z| !z.is_empty()).collect();
            zones.sort();
            zones.dedup();
            if zones.len() > 1 {
                ui.horizontal_wrapped(|ui| {
                    said(ui, "a whole zone:", TEXT_SUBTLE());
                    for z in zones {
                        if chip_button(ui, z, false) {
                            changed = true;
                            self.ready.nodes = all.iter().filter(|a| a.2 == z).map(|a| (a.0.clone(), a.1.clone())).collect();
                        }
                    }
                });
            }
            if all.is_empty() {
                said(ui, &self.not_read(&[Kind::Nodes]).join("; "), TEXT_SUBTLE());
            }
        });
        if changed {
            self.ready.plan = None;
        }
        ui.add_space(10.0);
        let Some((ctx, _)) = self.ready.nodes.iter().next().cloned() else {
            said(ui, "Pick one or more nodes.", TEXT_SUBTLE());
            return go;
        };
        if self.some_namespaces(&ctx) || self.refused(&ctx, Kind::Namespaces) {
            said(ui, "Kubedog only sees the pods of some namespaces here, so it can't tell how full the nodes are.", WARNING());
            return go;
        }
        if let Some(w) = [Kind::Nodes, Kind::Pods, Kind::PodDisruptionBudgets].iter().find_map(|k| self.missing(&ctx, *k)) {
            said(ui, &w, TEXT_SUBTLE());
            return go;
        }
        if self.ready.plan.is_none() {
            let away: HashSet<String> = self.ready.nodes.iter().filter(|n| n.0 == ctx).map(|n| n.1.clone()).collect();
            let get = |k: Kind| self.refs(&ctx, k, "").unwrap_or_default();
            let p = rehearse(&away, &get(Kind::Nodes), &get(Kind::Pods), &get(Kind::PodDisruptionBudgets));
            self.ready.plan = Some(p);
        }
        let plan = self.ready.plan.clone().unwrap_or_default();
        let stuck = plan.moves.iter().filter(|m| m.2.is_err()).count();
        let blocked = plan.waits.iter().filter(|w| w.contains("allows none")).count();
        let mut notes = vec![];
        if blocked > 0 {
            notes.push(format!("{} would stop it.", many(blocked as i64, "budget")));
        }
        if stuck > 0 {
            notes.push(format!("{} would have no place to go.", many(stuck as i64, "pod")));
        }
        if !plan.lost.is_empty() {
            notes.push(format!("{} not made again by anything: {}.", many(plan.lost.len() as i64, "pod"), some_names(&plan.lost)));
        }
        face::show(ui, &Face { tone: if stuck + blocked > 0 { Tone::Danger } else if !plan.down.is_empty() || !plan.lost.is_empty() { Tone::Warning } else { Tone::Success }, head: if stuck + blocked > 0 { "This drain would get stuck".into() } else if !plan.down.is_empty() { format!("It would work, with {} down for a moment", many(plan.down.len() as i64, "app")) } else { "It would work".into() }, sub: "a guess at what the scheduler would do, not a promise".into(), notes, pills: vec![], facts: vec![Fact::new("Pods to move", plan.moves.len().to_string()), Fact::new("Stay (daemon sets)", plan.stay.to_string()), Fact::new("Without a place", stuck.to_string()), Fact::new("Lose scratch data", plan.scratch.len().to_string()), Fact::new("Apps down", plan.down.len().to_string())] }, Side::None);
        ui.add_space(8.0);
        if button(ui, "Work it out again", false, false) {
            self.ready.plan = None;
        }
        ui.add_space(8.0);
        let waits: Vec<Item> = plan.waits.iter().map(|w| Item::new(if w.contains("allows none") { Tone::Danger } else { Tone::Info }, vec![w.clone()])).collect();
        if !waits.is_empty() {
            go = table(ui, "Budgets", "", &[("", 1.0)], &waits, 40, "").or(go);
        }
        let down: Vec<Item> = plan.down.iter().map(|d| Item::new(Tone::Warning, vec![d.clone()])).collect();
        if !down.is_empty() {
            go = table(ui, &format!("Down for a moment ({})", down.len()), "all their pods are on these nodes", &[("App", 1.0)], &self.op_filter(down), 60, "").or(go);
        }
        let moves: Vec<Item> = plan.moves.iter().map(|(ns, n, r)| Item::new(if r.is_ok() { Tone::Success } else { Tone::Danger }, vec![format!("{ns}/{n}"), match r { Ok(to) => format!("to {to}"), Err(w) => format!("nowhere: {w}") }]).go(Some(obj(&ctx, Kind::Pods, ns, n)))).collect();
        go = table(ui, &format!("Where pods would go ({})", moves.len()), "", &[("Pod", 0.5), ("Where", 0.5)], &self.op_filter(moves), 200, "None to move.").or(go);
        said(ui, "Not looked at: pods it must be near or away from, even spreading, and where disks can be attached.", TEXT_PLACEHOLDER());
        go
    }

    fn expiry(&mut self, ui: &mut Ui) -> Option<Go> {
        let now = kube::now_secs();
        let mut items: Vec<(i64, Item)> = vec![];
        let mut wait = None;
        for c in self.active.clone().iter().filter(|c| self.ctx_shown(c)) {
            let pre = if self.active.len() > 1 { format!("{} · ", ctx_label(c)) } else { String::new() };
            // What uses each.
            let mut users: HashMap<(String, String), Vec<String>> = HashMap::new();
            for i in self.refs(c, Kind::Ingresses, "").unwrap_or_default() {
                for t in i["spec"]["tls"].as_array().into_iter().flatten().filter_map(|t| t["secretName"].as_str()) {
                    users.entry((ns_of(i).into(), t.into())).or_default().push(format!("ingress {}", name_of(i)));
                }
            }
            for k in [Kind::Deployments, Kind::StatefulSets, Kind::DaemonSets] {
                for w in self.refs(c, k, "").unwrap_or_default() {
                    for (uk, n) in workload::uses_of(workload::pod_spec(k, w)) {
                        if uk == Kind::Secrets {
                            users.entry((ns_of(w).into(), n)).or_default().push(name_of(w).into());
                        }
                    }
                }
            }
            let managed: HashSet<(String, String)> = self.op_all(c, "certificates.cert-manager.io").iter().map(|o| (ns_of(o).to_string(), text(&o["spec"]["secretName"]))).collect();
            match self.powers.answers.get(&format!("tls|{c}")) {
                Some(Some(Ok(v))) => {
                    for s in v.as_array().into_iter().flatten() {
                        let (ns, n) = (text(&s["ns"]), text(&s["name"]));
                        if !self.ns_ok(&ns) {
                            continue;
                        }
                        let end = s["end"].as_i64().unwrap_or(i64::MAX);
                        let system = ns.starts_with("openshift") || ns.starts_with("kube-");
                        let auto = system || managed.contains(&(ns.clone(), n.clone()));
                        let used = users.get(&(ns.clone(), n.clone())).cloned().unwrap_or_default();
                        let days = (end - now) / 86400;
                        let t = if end < now { if used.is_empty() { Tone::Warning } else { Tone::Danger } } else if days < 7 { Tone::Danger } else if days < 30 && !auto { Tone::Warning } else { Tone::Success };
                        items.push((end, Item::new(t, vec![format!("{pre}{ns}/{n}"), if end < now { format!("expired {} days ago", -days) } else { format!("{} left", many(days, "day")) }, text(&s["subject"]), text(&s["issuer"]), if system { "the platform".into() } else if auto { "cert-manager".into() } else { "by hand or another".into() }, if used.is_empty() { "-".into() } else { some_names(&used) }]).tip(format!("{ns}/{n}\nused by: {}", if used.is_empty() { "nothing found".into() } else { used.join(", ") })).go(Some(obj(c, Kind::Secrets, &ns, &n)))));
                    }
                }
                Some(Some(Err(e))) => wait = Some(format!("{pre}certificates couldn't be read: {}", truncate(e, 160))),
                _ => wait = Some("Reading certificates…".into()),
            }
        }
        items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cells.cmp(&b.1.cells)));
        let soon = items.iter().filter(|i| i.1.bad()).count();
        face::show(ui, &Face { tone: if items.iter().any(|i| i.1.tone == Tone::Danger) { Tone::Danger } else if soon > 0 { Tone::Warning } else { Tone::Success }, head: if soon > 0 { format!("{} to look at", many(soon as i64, "certificate")) } else { "Nothing expires soon".into() }, sub: format!("{} in TLS secrets", many(items.len() as i64, "certificate")), notes: wait.into_iter().collect(), pills: vec![], facts: vec![] }, Side::None);
        ui.add_space(10.0);
        // The months ahead.
        card(ui, |ui| {
            panel(ui, "The year ahead", "how many expire in each month; those renewed by themselves are lighter");
            let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), u(110.0)), Sense::hover());
            let w = r.width() / 12.0;
            let mut n = [[0usize; 2]; 12];
            for (end, i) in &items {
                let m = (end - now) / (30 * 86400);
                if *end > now && (0..12).contains(&m) {
                    n[m as usize][matches!(i.cells[4].as_str(), "cert-manager" | "the platform") as usize] += 1;
                }
            }
            let max = n.iter().map(|x| x[0] + x[1]).max().unwrap_or(1).max(1) as f32;
            for (i, x) in n.iter().enumerate() {
                let b = egui::Rect::from_min_max(egui::pos2(r.left() + i as f32 * w + 6.0, r.top() + u(16.0)), egui::pos2(r.left() + (i + 1) as f32 * w - 6.0, r.bottom() - u(20.0)));
                let mut y = b.bottom();
                for (k, col) in [(0, WARNING()), (1, SUCCESS().gamma_multiply(0.45))] {
                    let h = b.height() * x[k] as f32 / max;
                    ui.painter().rect_filled(egui::Rect::from_min_max(egui::pos2(b.left(), y - h), egui::pos2(b.right(), y)), CornerRadius::same(3), col);
                    y -= h;
                }
                if x[0] + x[1] > 0 {
                    ui.painter().text(egui::pos2(b.center().x, y - 2.0), egui::Align2::CENTER_BOTTOM, (x[0] + x[1]).to_string(), FontId::proportional(z(11.0)), TEXT_MUTED());
                }
                ui.painter().text(egui::pos2(b.center().x, r.bottom()), egui::Align2::CENTER_BOTTOM, if i == 0 { "this month".to_string() } else { format!("+{i}") }, FontId::proportional(z(10.5)), TEXT_PLACEHOLDER());
            }
        });
        ui.add_space(10.0);
        self.bad_switch(ui);
        let l = self.op_filter(items.into_iter().map(|i| i.1).collect());
        let go = table(ui, &format!("Certificates ({})", l.len()), "soonest first; only certificates are read, never keys. Tokens and logins for images aren't read.", &[("Secret", 0.26), ("Left", 0.13), ("For", 0.18), ("From", 0.15), ("Renewed by", 0.11), ("Used by", 0.17)], &l, 200, "None.");
        go
    }

    /// Workloads with what they ask for, their peak and a request to set, with Copy and Apply (in `act`) where there
    /// is one.
    fn request_rows(&self, ui: &mut Ui, words: &Words, rows: &[Resize], act: &mut Option<Apply>) -> Option<Go> {
        let what = words.what;
        let q = self.search_words();
        let mut go = None;
        card(ui, |ui| {
            panel(ui, &words.title, words.sub);
            ui.spacing_mut().item_spacing.y = 0.0;
            if rows.is_empty() {
                said(ui, &words.none, TEXT_SUBTLE());
            }
            for (_, it, args) in rows.iter().filter(|s| q.is_empty() || s.1.cells[0].to_lowercase().contains(&q)).take(60) {
                let (r, resp) = dash::line(ui, u(32.0), true);
                let w = r.width() - u(190.0);
                for (i, (x, wd)) in [(0.0, 0.25), (0.26, 0.2), (0.47, 0.2), (0.68, 0.17), (0.86, 0.14)].iter().enumerate() {
                    let pre = ["", what, "asks ", "peak ", ""][i];
                    // Without buttons, the last column has their room too.
                    let room = if i == 4 && args.is_none() { r.right() - (r.left() + w * x) } else { w * wd - 8.0 };
                    pg::label_at(ui, ui.painter(), egui::pos2(r.left() + w * x, r.center().y), &format!("{pre}{}", it.cells[i]), if i == 0 { 13.0 } else { 12.0 }, if i == 0 { PRIMARY_TEXT() } else { TEXT_MUTED() }, room);
                }
                if resp.on_hover_text(format!("{}\n{what}{}\nasks {}\npeak {}\nfrom {}", it.cells[0], it.cells[1], it.cells[2], it.cells[3], it.cells[5])).clicked() {
                    go = it.go.clone();
                }
                if let Some(set) = args {
                    let b = egui::Rect::from_min_size(egui::pos2(r.right() - u(184.0), r.top() + 3.0), egui::vec2(u(184.0), u(26.0)));
                    let mut ui2 = ui.new_child(egui::UiBuilder::new().max_rect(b).layout(Layout::right_to_left(Align::Center)));
                    if button(&mut ui2, "Apply", false, false) {
                        *act = Some(set.clone());
                    }
                    if button(&mut ui2, "Copy", false, false) {
                        ui2.ctx().copy_text(format!("kubectl {}", set.1.iter().map(|x| if x.contains(' ') { sh_quote(x) } else { x.clone() }).collect::<Vec<_>>().join(" ")));
                    }
                }
            }
            if !words.note.is_empty() {
                ui.add_space(4.0);
                said(ui, &words.note, TEXT_SUBTLE());
            }
        });
        go
    }

    fn waste(&mut self, ui: &mut Ui) -> Option<Go> {
        let mut go = None;
        let now = kube::now_secs();
        let mut sizes: Vec<Resize> = vec![];
        let mut little: Vec<Resize> = vec![];
        let mut idle: Vec<Item> = vec![];
        // Workloads whose use of CPU above their request can't be judged.
        let mut no_cpu = 0;
        let (mut free_cpu, mut free_mem, mut free_disk) = (0.0, 0.0, 0.0);
        for c in self.active.clone().iter().filter(|c| self.ctx_shown(c)) {
            let pre = if self.active.len() > 1 { format!("{} · ", ctx_label(c)) } else { String::new() };
            let m = self.metrics.get(c);
            let book = DayBook::new(self.grafana_day_state(c));
            let sets = if self.unread(c, Kind::ReplicaSets).is_none() { self.refs(c, Kind::ReplicaSets, "") } else { None };
            let by = PodsBy::new(self.refs(c, Kind::Pods, "").unwrap_or_default(), sets);
            for k in [Kind::Deployments, Kind::StatefulSets, Kind::DaemonSets] {
                for o in self.refs(c, k, "").unwrap_or_default().into_iter().filter(|o| self.ns_ok(ns_of(o))) {
                    let s = Selected { ctx: c.clone(), kind: k, ns: ns_of(o).into(), name: name_of(o).into() };
                    let template = workload::pod_spec(k, o);
                    let cs = list(&template["containers"]);
                    let req = cs.iter().map(pod::asks).fold((0.0, 0.0), |a, x| (a.0 + x.0, a.1 + x.2));
                    let one = cs.len() == 1;
                    let cname = cs.first().and_then(|c| c["name"].as_str()).unwrap_or("");
                    // Its busiest pod, over what Kubedog has seen.
                    let pods = by.of(k, o);
                    let mut each: Vec<PodUse> = vec![];
                    let mut peak = (0.0f64, 0.0f64);
                    let mut reads = 0;
                    for p in pods {
                        let key = (ns_of(p).to_string(), name_of(p).to_string());
                        let mut live: Option<(f64, f64)> = None;
                        let mut see = |x: (f64, f64)| live = Some(live.map_or(x, |l| (l.0.max(x.0), l.1.max(x.1))));
                        if let Some(h) = m.and_then(|m| m.pod_hist.get(&key)) {
                            reads = reads.max(h.len());
                            for (_, a, b) in h {
                                see((*a as f64, *b as f64));
                            }
                        }
                        if let Some(x) = m.and_then(|m| m.pods.get(&key)) {
                            see(*x);
                        }
                        if let Some(x) = live {
                            peak = (peak.0.max(x.0), peak.1.max(x.1));
                        }
                        each.push(PodUse { asks: asks_of(template, p), live, day: if one { book.of_pod(ns_of(p), name_of(p), cname) } else { None } });
                    }
                    // A request is suggested only from a whole day of history.
                    let day = if one { book.of(k, ns_of(o), name_of(o), cname, now) } else { Err("several containers".into()) };
                    if let Ok(d) = &day {
                        peak = (peak.0.max(d.0), peak.1.max(d.1));
                    }
                    let on_delete = k != Kind::Deployments && o["spec"]["updateStrategy"]["type"] == "OnDelete";
                    let set = |w: &Want, raise: bool| -> Apply {
                        let a: Vec<String> = ["--context", c, "-n", ns_of(o), "set", "resources", &format!("{}/{}", k.resource(), name_of(o)), "-c", cname, &w.arg()].iter().map(|x| x.to_string()).collect();
                        (s.clone(), a, request_question(k, name_of(o), &w.words(), on_delete, raise))
                    };
                    let title = format!("{pre}{}/{}", ns_of(o), name_of(o));
                    let pair = |x: (f64, f64)| format!("{} CPU, {}", hive::cores(x.0), gib(x.1));
                    let several = matches!(&day, Err(e) if e == "several containers");
                    let no_day = || if several { "several containers".to_string() } else { "needs a day of history from Prometheus".into() };
                    let from = match &day { Ok(_) => "the past day in Prometheus".into(), Err(_) if several => many(reads as i64, "reading"), Err(e) => format!("{}; no suggestion: {e}", many(reads as i64, "reading")) };
                    // Requests on the pod as a whole are what counts then; what to set on a container isn't known.
                    let at_once = each.iter().any(|p| p.asks.at_once != (0.0, 0.0)) || pod::asks(template) != (0.0, 0.0, 0.0, 0.0);
                    // Too little: a container is judged by its own day; without one, the whole pod by what was read.
                    let own_day = day.as_ref().ok().copied().filter(|_| !at_once);
                    if own_day.is_none() && each.last().is_some_and(|p| p.asks.all().0 > 0.0) {
                        no_cpu += 1;
                    }
                    let limit = cs.first().map(|c| limit_of(c, pods)).unwrap_or_default();
                    if let Some(x) = too_little(&each, own_day, limit) {
                        let to = match &x.want { _ if at_once => "set on the pod as a whole".into(), Some(w) if w.is_none() => x.stuck.into(), Some(w) => w.words(), None => no_day() };
                        let asks = match (x.asks.0 > 0.0, x.asks.1 > 0.0) { (true, true) => pair(x.asks), (true, false) => format!("{} CPU", hive::cores(x.asks.0)), (false, true) => gib(x.asks.1), _ => "nothing".into() };
                        let used = x.used.filter(|u| u.1 > 0.0).map_or("not read".into(), pair);
                        // Without a day, the figures are those of all that runs in the pod.
                        let more = pods.last().map_or(0, |p| list(&p["spec"]["containers"]).len()) > cs.len();
                        let from = if at_once { format!("{}; no suggestion: its requests are set on the pod as a whole", many(reads as i64, "reading")) } else if own_day.is_none() && more { format!("{from}; with the containers added to its pods") } else { from.clone() };
                        little.push((x.gap.1 + x.gap.0 * 1_000_000.0, Item::new(Tone::Warning, vec![title.clone(), x.why, asks, used, to, from]).go(Some(Go::Object(s.clone()))), x.want.filter(|w| !w.is_none()).map(|w| set(&w, true))));
                    }
                    if at_once {
                        continue;
                    }
                    if peak.1 <= 0.0 || (req.0 <= 0.0 && req.1 <= 0.0) {
                        continue;
                    }
                    let (sc, sm) = match &day { Ok(d) => suggest(d.0, d.1), Err(_) => suggest(peak.0, peak.1) };
                    let save = (((req.0 - sc as f64).max(0.0)) * pods.len() as f64, (req.1 - sm as f64 * 1048576.0).max(0.0) * pods.len() as f64);
                    if save.0 < 100.0 && save.1 < 268435456.0 {
                        continue;
                    }
                    free_cpu += save.0;
                    free_mem += save.1;
                    let want = Want::less(req, (sc, sm));
                    let to = if day.is_ok() { want.words() } else { no_day() };
                    let args = day.is_ok().then(|| set(&want, false));
                    sizes.push((save.1 + save.0 * 1_000_000.0, Item::new(Tone::Warning, vec![title, pair(save), pair(req), pair(peak), to, from]).go(Some(Go::Object(s.clone()))), args));
                }
            }
            // Disks nothing mounts.
            let mut used: HashSet<(String, String)> = HashSet::new();
            for k in [Kind::Pods, Kind::Deployments, Kind::StatefulSets, Kind::DaemonSets, Kind::CronJobs, Kind::Jobs] {
                for w in self.refs(c, k, "").unwrap_or_default() {
                    for (uk, n) in workload::uses_of(workload::pod_spec(k, w)) {
                        used.insert((format!("{uk:?}|{}", ns_of(w)), n));
                    }
                    for t in w["spec"]["volumeClaimTemplates"].as_array().into_iter().flatten() {
                        // Claims made for a stateful set that's scaled down belong to it.
                        used.insert((format!("tpl|{}", ns_of(w)), format!("{}-{}-", text(&t["metadata"]["name"]), name_of(w))));
                    }
                }
            }
            let has = |k: Kind, ns: &str, n: &str| used.contains(&(format!("{k:?}|{ns}"), n.to_string()));
            let full = [Kind::Pods, Kind::Deployments, Kind::StatefulSets, Kind::DaemonSets, Kind::CronJobs].iter().all(|k| self.unread(c, *k).is_none());
            let old = |o: &Value| now - pod::time_of(&o["metadata"]["creationTimestamp"]).unwrap_or(now) > 86400;
            if full {
                for p in self.refs(c, Kind::PersistentVolumeClaims, "").unwrap_or_default().into_iter().filter(|p| self.ns_ok(ns_of(p)) && old(p)) {
                    let (ns, n) = (ns_of(p), name_of(p));
                    let tpl = used.iter().any(|u| u.0 == format!("tpl|{ns}") && n.starts_with(&u.1));
                    if !has(Kind::PersistentVolumeClaims, ns, n) && !tpl {
                        free_disk += resources::mem_bytes(p["status"]["capacity"]["storage"].as_str().unwrap_or(""));
                        idle.push(Item::new(Tone::Warning, vec![format!("{pre}{ns}/{n}"), "nothing mounts it".into(), "volume claim".into(), text(&p["status"]["capacity"]["storage"]), kube::age(p["metadata"]["creationTimestamp"].as_str().unwrap_or(""))]).go(Some(obj(c, Kind::PersistentVolumeClaims, ns, n))));
                    }
                }
                for o in self.refs(c, Kind::ConfigMaps, "").unwrap_or_default().into_iter().filter(|o| self.ns_ok(ns_of(o)) && old(o) && o["metadata"]["ownerReferences"].is_null()) {
                    let (ns, n) = (ns_of(o), name_of(o));
                    // Those the cluster and its operators keep for themselves are read by programs.
                    let system = ns.starts_with("openshift") || ns.starts_with("kube-") || matches!(n, "kube-root-ca.crt" | "openshift-service-ca.crt") || n.ends_with("-lock") || n.contains("leader") || o["metadata"]["labels"].as_object().map(|m| m.keys().any(|k| k.starts_with("grafana_") || k.contains("operator") || k.contains("argocd"))).unwrap_or(false);
                    if !system && !has(Kind::ConfigMaps, ns, n) {
                        idle.push(Item::new(Tone::Info, vec![format!("{pre}{ns}/{n}"), "no workload points at it".into(), "config map".into(), String::new(), kube::age(o["metadata"]["creationTimestamp"].as_str().unwrap_or(""))]).go(Some(obj(c, Kind::ConfigMaps, ns, n))));
                    }
                }
                // Secrets, by name only.
                let mut also: HashSet<(String, String)> = HashSet::new();
                for i in self.refs(c, Kind::Ingresses, "").unwrap_or_default() {
                    for t in i["spec"]["tls"].as_array().into_iter().flatten().filter_map(|t| t["secretName"].as_str()) {
                        also.insert((ns_of(i).into(), t.into()));
                    }
                }
                for s in self.refs(c, Kind::ServiceAccounts, "").unwrap_or_default() {
                    for k in ["secrets", "imagePullSecrets"] {
                        for x in s[k].as_array().into_iter().flatten().filter_map(|x| x["name"].as_str()) {
                            also.insert((ns_of(s).into(), x.into()));
                        }
                    }
                }
                if let Some(Ok(Value::Array(l))) = self.answer(&format!("secretnames|{c}")) {
                    for s in l.iter().filter(|s| s["owned"] != true && s["type"] == "Opaque") {
                        let (ns, n) = (text(&s["ns"]), text(&s["name"]));
                        if !self.ns_ok(&ns) || ns.starts_with("openshift") || ns.starts_with("kube-") || has(Kind::Secrets, &ns, &n) || also.contains(&(ns.clone(), n.clone())) {
                            continue;
                        }
                        idle.push(Item::new(Tone::Info, vec![format!("{pre}{ns}/{n}"), "no workload points at it".into(), "secret".into(), String::new(), String::new()]).go(Some(obj(c, Kind::Secrets, &ns, &n))));
                    }
                }
            }
            for v in self.refs(c, Kind::PersistentVolumes, "").unwrap_or_default().into_iter().filter(|v| v["status"]["phase"] == "Released") {
                free_disk += resources::mem_bytes(v["spec"]["capacity"]["storage"].as_str().unwrap_or(""));
                idle.push(Item::new(Tone::Warning, vec![format!("{pre}{}", name_of(v)), "its claim is gone, the data is kept".into(), "volume".into(), text(&v["spec"]["capacity"]["storage"]), kube::age(v["metadata"]["creationTimestamp"].as_str().unwrap_or(""))]).go(Some(obj(c, Kind::PersistentVolumes, "", name_of(v)))));
            }
            for s in self.refs(c, Kind::Services, "").unwrap_or_default().into_iter().filter(|s| self.ns_ok(ns_of(s)) && s["spec"]["type"] != "ExternalName" && s["spec"]["selector"].as_object().map(|m| !m.is_empty()).unwrap_or(false)) {
                if self.service_ready(c, ns_of(s), name_of(s)) == Some((0, 0)) {
                    idle.push(Item::new(Tone::Info, vec![format!("{pre}{}/{}", ns_of(s), name_of(s)), "no endpoints".into(), "service".into(), String::new(), kube::age(s["metadata"]["creationTimestamp"].as_str().unwrap_or(""))]).go(Some(obj(c, Kind::Services, ns_of(s), name_of(s)))));
                }
            }
            let dead = self.refs(c, Kind::ReplicaSets, "").unwrap_or_default().into_iter().filter(|r| self.ns_ok(ns_of(r)) && r["spec"]["replicas"].as_i64() == Some(0)).count();
            if dead > 200 {
                idle.push(Item::new(Tone::Info, vec![format!("{pre}{dead} old replica sets"), "kept for rolling back".into(), "replica set".into(), String::new(), String::new()]).go(Some(obj(c, Kind::ReplicaSets, "", ""))));
            }
            for j in self.refs(c, Kind::Jobs, "").unwrap_or_default().into_iter().filter(|j| self.ns_ok(ns_of(j)) && j["metadata"]["ownerReferences"].is_null() && j["spec"]["ttlSecondsAfterFinished"].is_null()) {
                if pod::time_of(&j["status"]["completionTime"]).map(|t| now - t > 7 * 86400).unwrap_or(false) {
                    idle.push(Item::new(Tone::Info, vec![format!("{pre}{}/{}", ns_of(j), name_of(j)), "done for over a week".into(), "job".into(), String::new(), kube::age(j["metadata"]["creationTimestamp"].as_str().unwrap_or(""))]).go(Some(obj(c, Kind::Jobs, ns_of(j), name_of(j)))));
                }
            }
        }
        for l in [&mut sizes, &mut little] {
            l.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.1.cells.cmp(&b.1.cells)));
        }
        let gone = self.not_known(&[Kind::Pods, Kind::Deployments, Kind::StatefulSets, Kind::DaemonSets, Kind::CronJobs, Kind::PersistentVolumeClaims, Kind::ConfigMaps]);
        face::show(ui, &Face { tone: if gone.is_empty() && sizes.is_empty() && little.is_empty() && idle.is_empty() { Tone::Success } else { Tone::Info }, head: format!("{} CPU, {} memory and {} disk could be freed", hive::cores(free_cpu), gib(free_mem), gib(free_disk)), sub: "requests from the past day in Prometheus where Kubedog can read one, else from the highest use it has seen, with half as much again on top".into(), notes: if gone.is_empty() { vec![] } else { vec![format!("Not looked at: {}.", gone.join("; "))] }, pills: vec![], facts: vec![Fact::new("Ask for too much", sizes.len().to_string()), Fact::new("Ask for too little", little.len().to_string()), Fact::new("Seem unused", idle.len().to_string())] }, Side::None);
        ui.add_space(10.0);
        go = self.efficiency_top(ui).or(go);
        // Requests, with a button each.
        let mut act: Option<Apply> = None;
        let unread = self.not_known(&[Kind::Pods, Kind::Deployments, Kind::StatefulSets, Kind::DaemonSets]);
        let none = |known: &str| if unread.is_empty() { known.to_string() } else { format!("Not known: {}.", unread.join("; ")) };
        let words = Words {
            title: format!("Ask for more than they use ({})", sizes.len()),
            sub: "a request is suggested only from a whole day of history in Prometheus; Apply asks first, pods are replaced one by one, and Git may put the old ones back",
            what: "frees ",
            none: none("None, or no usage read yet."),
            note: String::new(),
        };
        go = self.request_rows(ui, &words, &sizes, &mut act).or(go);
        ui.add_space(10.0);
        let words = Words {
            title: format!("Ask for less than they use ({})", little.len()),
            sub: "the scheduler leaves them too little room, and they're among the first to go when a node runs short of memory; Apply asks first, and Git may put the old ones back",
            what: "",
            none: none(if no_cpu > 0 { "None by memory, or no usage read yet." } else { "None, or no usage read yet." }),
            note: if no_cpu > 0 { format!("CPU above the request isn't judged for {}: that takes a whole day of history in Prometheus, and one container with requests of its own.", many(no_cpu, "workload")) } else { String::new() },
        };
        go = self.request_rows(ui, &words, &little, &mut act).or(go);
        self.day_note(ui);
        if let Some((s, a, body)) = act {
            self.request(Action::Run { sel: s.clone(), args: a, what: format!("New requests for {}", s.name) }, "New requests".into(), body, "Apply", false);
        }
        ui.add_space(12.0);
        let mut idle = self.op_filter(idle);
        worst_first(&mut idle);
        go = table(ui, &format!("Seem unused ({})", idle.len()), "look before you delete: programs may read them through the API", &[("What", 0.42), ("Why", 0.26), ("Kind", 0.14), ("Size", 0.09), ("Age", 0.09)], &idle, 200, if gone.is_empty() { "None." } else { "None in what was read." }).or(go);
        go
    }
}

/// The API server's own counters of old APIs that were asked for since it started.
pub(super) fn old_apis(metrics: &str) -> Vec<Value> {
    metrics
        .lines()
        .filter(|l| l.starts_with("apiserver_requested_deprecated_apis{"))
        .filter_map(|l| {
            let get = |k: &str| l.split(&format!("{k}=\"")).nth(1).and_then(|x| x.split('"').next()).unwrap_or("").to_string();
            let g = get("group");
            Some(serde_json::json!({"resource": get("resource"), "version": if g.is_empty() { get("version") } else { format!("{g}/{}", get("version")) }, "removed": get("removed_release")}))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(n: &str, mem: &str) -> Value {
        json!({"metadata": {"name": n, "labels": {}}, "spec": {}, "status": {"allocatable": {"cpu": "4", "memory": mem, "pods": "110"}, "conditions": [{"type": "Ready", "status": "True"}]}})
    }
    fn pod_on(n: &str, name: &str, owner: &str, mem: &str) -> Value {
        json!({"metadata": {"name": name, "namespace": "shop", "uid": name, "labels": {"app": owner}, "ownerReferences": if owner.is_empty() { json!(null) } else { json!([{"kind": if owner == "ds" { "DaemonSet" } else { "ReplicaSet" }, "name": format!("{owner}-abc")}]) }}, "spec": {"nodeName": n, "containers": [{"name": "c", "resources": {"requests": {"memory": mem}}}]}, "status": {"phase": "Running"}})
    }

    #[test]
    fn rehearsals() {
        let (a, b) = (node("a", "8Gi"), node("b", "4Gi"));
        let pods = [pod_on("a", "web-1", "web", "1Gi"), pod_on("a", "big-1", "big", "6Gi"), pod_on("a", "ds-1", "ds", "1Gi"), pod_on("a", "bare", "", "1Gi"), pod_on("b", "web-2", "web", "1Gi")];
        let p: Vec<&Value> = pods.iter().collect();
        let pdb = json!({"metadata": {"name": "web", "namespace": "shop"}, "spec": {"selector": {"matchLabels": {"app": "web"}}}, "status": {"disruptionsAllowed": 0}});
        let plan = rehearse(&HashSet::from(["a".to_string()]), &[&a, &b], &p, &[&pdb]);
        assert_eq!(plan.stay, 1);
        assert_eq!(plan.lost, vec!["shop/bare"]);
        assert_eq!(plan.down, vec!["shop/big"]);
        assert!(plan.waits[0].contains("allows none"));
        let of = |n: &str| plan.moves.iter().find(|m| m.1 == n).unwrap().2.clone();
        assert!(of("big-1").is_err());
        assert_eq!(of("web-1"), Ok("b".to_string()));
    }

    #[test]
    fn readiness_keeps_the_tabs_that_are_its_own() {
        // Who may do what and what's unsafe are Security's now (Access and Findings).
        assert_eq!(TABS, ["Upgrade", "Drain", "Expiry", "Efficiency", "Old config"]);
        assert_eq!((TABS[EFFICIENCY], TABS[OLD_CONFIG]), ("Efficiency", "Old config"));
        // The Upgrade tab's buttons open Drain (1) and Expiry (2).
        assert_eq!((TABS[1], TABS[2]), ("Drain", "Expiry"));
        let mut a = KubedogApp::new(egui::Context::default(), Some("none".into()));
        for (t, tab) in TABS.iter().enumerate() {
            a.ready.tab = t;
            assert!(!a.ready_kinds().is_empty(), "{tab} reads something");
        }
    }

    #[test]
    fn unsafe_and_sizes() {
        let bits = unsafe_bits(&json!({"spec": {"hostPID": true, "volumes": [{"hostPath": {"path": "/"}}], "containers": [{"name": "c", "image": "web", "securityContext": {"privileged": true, "capabilities": {"add": ["SYS_ADMIN"]}}}]}}));
        assert!(bits.iter().map(|b| b.0).sum::<u32>() >= 34 && bits.iter().any(|b| b.1 == "c is privileged") && bits.iter().any(|b| b.1.contains("latest")));
        let good = unsafe_bits(&json!({"spec": {"containers": [{"name": "c", "image": "web:1", "resources": {"limits": {"memory": "1Gi"}}, "securityContext": {"runAsNonRoot": true, "allowPrivilegeEscalation": false}}]}}));
        assert!(good.is_empty(), "{good:?}");
        assert_eq!(suggest(33.0, 100.0 * 1048576.0), (50, 160));
        assert_eq!(suggest(0.5, 1.0), (10, 32));
        let m = old_apis("x 1\napiserver_requested_deprecated_apis{group=\"policy\",removed_release=\"1.25\",resource=\"podsecuritypolicies\",subresource=\"\",version=\"v1beta1\"} 1\n");
        assert_eq!((m[0]["removed"].as_str(), m[0]["version"].as_str()), (Some("1.25"), Some("policy/v1beta1")));
    }
}

#[cfg(test)]
mod too_little_page {
    //! The Efficiency page drawn with made-up data, and Apply clicked on it.
    use super::*;
    use crate::app::grafana::DayRow;
    use serde_json::json;
    const MI: f64 = 1048576.0;
    const C: &str = "shop-cluster";

    fn put(a: &mut KubedogApp, k: Kind, items: Vec<Value>) {
        a.lists.insert(KubedogApp::list_key(C, k), ListState { gen: 1, items, fetched: Some(Instant::now()), ..Default::default() });
    }
    fn app() -> (egui::Context, KubedogApp) {
        let ctx = egui::Context::default();
        let mut a = KubedogApp::new(ctx.clone(), Some("none".into()));
        a.screenshot = None;
        a.active = vec![C.into()];
        for k in [Kind::Nodes, Kind::Pods, Kind::Deployments, Kind::StatefulSets, Kind::DaemonSets, Kind::CronJobs, Kind::Jobs, Kind::ReplicaSets, Kind::PersistentVolumeClaims, Kind::ConfigMaps] { put(&mut a, k, vec![]); }
        (ctx, a)
    }
    fn work(n: &str, cs: Value) -> Value { json!({"metadata": {"name": n, "namespace": "shop", "uid": n}, "spec": {"template": {"spec": {"containers": cs}}}}) }
    fn pod(owner: &str, n: &str, cs: Value, phase: &str) -> Value { json!({"metadata": {"name": n, "namespace": "shop", "uid": n, "ownerReferences": [{"uid": owner, "kind": "X", "name": owner}]}, "spec": {"nodeName": "a", "containers": cs}, "status": {"phase": phase}}) }
    fn con(n: &str, r: Value) -> Value { json!({"name": n, "image": "web:1", "resources": r}) }
    fn use_of(a: &mut KubedogApp, p: &str, cpu: f64, mem: f64) { a.metrics.entry(C.into()).or_default().pods.insert(("shop".into(), p.into()), (cpu, mem * MI)); }
    fn day(p: &str, c: &str, cpu: f64, mem: f64) -> DayRow { DayRow { ns: "shop".into(), pod: p.into(), container: c.into(), cpu: Some(cpu), mem: Some(mem * MI), first: Some(kube::now_secs() - 86400) } }
    fn frame(ctx: &egui::Context, a: &mut KubedogApp, events: Vec<egui::Event>) -> Vec<(String, egui::Pos2)> { draw(ctx, a, events).0 }
    /// The texts on the page, and whether its heading has the green dot.
    fn draw(ctx: &egui::Context, a: &mut KubedogApp, events: Vec<egui::Event>) -> (Vec<(String, egui::Pos2)>, bool) {
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(3200.0, 3000.0))), events, ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| { a.waste(ui); });
        out.textures_delta.clear();
        fn dot(s: &egui::Shape) -> bool { match s { egui::Shape::Circle(c) => c.fill == tone_color(Tone::Success), egui::Shape::Vec(l) => l.iter().any(dot), _ => false } }
        let green = out.shapes.iter().any(|s| dot(&s.shape));
        fn walk(s: &egui::Shape, v: &mut Vec<(String, egui::Pos2)>) { match s { egui::Shape::Text(t) => v.push((t.galley.text().to_string(), t.visual_bounding_rect().center())), egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, v)), _ => {} } }
        let mut v = vec![];
        out.shapes.iter().for_each(|s| walk(&s.shape, &mut v));
        (v, green)
    }
    /// What the table "Ask for less than they use" shows.
    fn little(ctx: &egui::Context, a: &mut KubedogApp) -> String {
        frame(ctx, a, vec![]);
        let all: Vec<String> = frame(ctx, a, vec![]).into_iter().map(|x| x.0).collect();
        let i = all.iter().position(|t| t.starts_with("Ask for less than")).unwrap();
        let j = all.iter().position(|t| t.starts_with("Seem unused (")).unwrap();
        all[i..j].join("\n")
    }
    fn applies(ctx: &egui::Context, a: &mut KubedogApp) -> usize {
        frame(ctx, a, vec![]);
        frame(ctx, a, vec![]).iter().filter(|x| x.0 == "Apply").count()
    }
    /// Clicks the n-th Apply; what's asked, and the command that would run.
    fn click(ctx: &egui::Context, a: &mut KubedogApp, n: usize) -> (String, String) {
        frame(ctx, a, vec![]);
        let at = frame(ctx, a, vec![]).into_iter().filter(|x| x.0 == "Apply").nth(n).expect("an Apply button").1;
        let b = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(ctx, a, vec![egui::Event::PointerMoved(at)]);
        frame(ctx, a, vec![b(true)]);
        assert!(a.dialog.is_none());
        frame(ctx, a, vec![b(false)]);
        assert_eq!(a.busy, 0, "nothing runs before the answer");
        match a.dialog.take() {
            Some(Dialog::Confirm { body, action: Action::Run { args, .. }, .. }) => (body, args.join(" ")),
            Some(Dialog::Protected { ctx }) => ("protected".into(), ctx),
            _ => panic!("no question"),
        }
    }
    fn asks(cpu: &str, mem: &str) -> Value { json!([con("c", json!({"requests": {"cpu": cpu, "memory": mem}}))]) }
    /// A stateful set `db` with one pod: what its template asks for, what the pod asks for, use and the day's figures.
    fn db(template: Value, pod_cs: Value, used: (f64, f64), rows: Vec<DayRow>) -> (egui::Context, KubedogApp) {
        let (x, mut a) = app();
        put(&mut a, Kind::StatefulSets, vec![work("db", template)]);
        put(&mut a, Kind::Pods, vec![pod("db", "db-0", pod_cs, "Running")]);
        use_of(&mut a, "db-0", used.0, used.1);
        if !rows.is_empty() {
            a.probe_day(C, rows);
        }
        (x, a)
    }

    #[test]
    fn apply_asks_first_and_respects_the_lock() {
        let (x, mut a) = db(asks("100m", "100Mi"), asks("100m", "100Mi"), (400.0, 600.0), vec![day("db-0", "c", 400.0, 600.0)]);
        assert_eq!(click(&x, &mut a, 0), ("protected".into(), C.into()));
        a.unlocked.insert(C.into());
        let (body, args) = click(&x, &mut a, 0);
        assert!(body.contains("600m, 912Mi") && body.contains("db"), "{body}");
        assert_eq!(args, "--context shop-cluster -n shop set resources statefulsets.apps/db -c c --requests=cpu=600m,memory=912Mi");
    }
    /// The template has no limit, a LimitRange gave the pod one of 512Mi.
    #[test]
    fn not_above_a_limit_from_a_limit_range() {
        let (x, mut a) = app();
        put(&mut a, Kind::DaemonSets, vec![work("agent", json!([con("c", json!({}))]))]);
        put(&mut a, Kind::Pods, vec![pod("agent", "agent-x2k4p", json!([con("c", json!({"requests": {"cpu": "100m", "memory": "128Mi"}, "limits": {"cpu": "500m", "memory": "512Mi"}}))]), "Running")]);
        use_of(&mut a, "agent-x2k4p", 90.0, 450.0);
        a.probe_day(C, vec![day("agent-x2k4p", "c", 90.0, 450.0)]);
        a.unlocked.insert(C.into());
        // The row, the question and the command say the same.
        assert!(little(&x, &mut a).contains("\nmemory 512Mi"));
        let (body, args) = click(&x, &mut a, 0);
        assert!(body.contains("to memory 512Mi?"), "{body}");
        assert!(args.ends_with("daemonsets.apps/agent -c c --requests=memory=512Mi"), "{args}");
        // It asks for all the limit already: nothing to apply.
        put(&mut a, Kind::Pods, vec![pod("agent", "agent-x2k4p", json!([con("c", json!({"requests": {"cpu": "100m", "memory": "512Mi"}, "limits": {"memory": "512Mi"}}))]), "Running")]);
        a.probe_day(C, vec![day("agent-x2k4p", "c", 90.0, 800.0)]);
        assert!(little(&x, &mut a).contains("raise its limit first"));
        assert_eq!(applies(&x, &mut a), 0);
    }
    /// A sidecar added when the pod starts uses 1300Mi and asks for 2Gi; the container itself uses 200Mi.
    #[test]
    fn an_added_sidecar_is_not_the_containers_use() {
        let both = json!([con("c", json!({"requests": {"cpu": "100m", "memory": "1Gi"}})), con("proxy", json!({"requests": {"cpu": "100m", "memory": "2Gi"}}))]);
        let (x, mut a) = db(asks("100m", "1Gi"), both, (90.0, 1500.0), vec![day("db-0", "c", 50.0, 200.0), day("db-0", "proxy", 50.0, 1300.0)]);
        let t = little(&x, &mut a);
        assert!(!t.contains("shop/db"), "{t}");
    }
    /// The same without a day of history: the whole pod's reading against all that runs in it.
    #[test]
    fn an_added_sidecar_counts_on_both_sides() {
        let both = json!([con("c", json!({"requests": {"cpu": "100m", "memory": "1Gi"}})), con("proxy", json!({"requests": {"cpu": "100m", "memory": "2Gi"}}))]);
        let (x, mut a) = db(asks("100m", "1Gi"), both, (90.0, 1500.0), vec![]);
        let t = little(&x, &mut a);
        assert!(!t.contains("shop/db"), "{t}");
    }
    /// The pods ask for more than the template says (Vertical Pod Autoscaler), and enough.
    #[test]
    fn what_the_pods_really_ask_for_counts() {
        let (x, mut a) = db(asks("100m", "100Mi"), asks("1", "2Gi"), (400.0, 1000.0), vec![day("db-0", "c", 400.0, 1000.0)]);
        let t = little(&x, &mut a);
        assert!(!t.contains("shop/db"), "{t}");
    }
    /// A LimitRange gave the second container its request.
    #[test]
    fn a_default_counts_next_to_a_request() {
        let c = con("c", json!({"requests": {"cpu": "100m", "memory": "500Mi"}}));
        let (x, mut a) = db(json!([c, con("d", json!({}))]), json!([c, con("d", json!({"requests": {"cpu": "100m", "memory": "1Gi"}}))]), (50.0, 1000.0), vec![]);
        let t = little(&x, &mut a);
        assert!(!t.contains("shop/db"), "{t}");
    }
    /// One of two containers asks for nothing.
    #[test]
    fn a_container_without_requests_next_to_one_with() {
        let cs = json!([con("c", json!({"requests": {"cpu": "100m", "memory": "1Gi"}})), con("d", json!({}))]);
        let (x, mut a) = db(cs.clone(), cs, (50.0, 1000.0), vec![]);
        let t = little(&x, &mut a);
        assert!(t.contains("shop/db"), "{t}");
    }
    /// One pod of three is 1500Mi over, the others far under.
    #[test]
    fn short_is_what_is_short() {
        let (x, mut a) = app();
        put(&mut a, Kind::StatefulSets, vec![work("db", asks("100m", "500Mi"))]);
        put(&mut a, Kind::Pods, (0..3).map(|i| pod("db", &format!("db-{i}"), asks("100m", "500Mi"), "Running")).collect());
        for (p, m) in [("db-0", 2000.0), ("db-1", 100.0), ("db-2", 100.0)] { use_of(&mut a, p, 50.0, m); }
        let (t, want) = (little(&x, &mut a), format!("short {}", gib(1500.0 * MI)));
        assert!(t.contains(&want), "not \"{want}\": {t}");
    }
    /// One pod of a hundred is 3Mi over.
    #[test]
    fn a_small_difference_in_one_pod_of_many() {
        let (x, mut a) = app();
        put(&mut a, Kind::DaemonSets, vec![work("agent", asks("100m", "500Mi"))]);
        put(&mut a, Kind::Pods, (0..100).map(|i| pod("agent", &format!("agent-{i:05}"), asks("100m", "500Mi"), "Running")).collect());
        for i in 0..100 { use_of(&mut a, &format!("agent-{i:05}"), 50.0, if i == 0 { 503.0 } else { 100.0 }); }
        let t = little(&x, &mut a);
        assert!(!t.contains("shop/agent"), "{t}");
    }
    /// One pod runs, 100Mi over; nine evicted ones are still there.
    #[test]
    fn finished_pods_do_not_count() {
        let (x, mut a) = app();
        put(&mut a, Kind::StatefulSets, vec![work("db", asks("100m", "500Mi"))]);
        put(&mut a, Kind::Pods, (0..10).map(|i| pod("db", &format!("db-{i}"), asks("100m", "500Mi"), if i == 0 { "Running" } else { "Failed" })).collect());
        use_of(&mut a, "db-0", 50.0, 600.0);
        let t = little(&x, &mut a);
        assert!(!t.contains("shop/db"), "{t}");
    }
    /// Lists that couldn't be read are named, and the heading isn't green.
    #[test]
    fn unread_daemon_and_stateful_sets_are_said() {
        for k in [Kind::DaemonSets, Kind::StatefulSets] {
            let (x, mut a) = app();
            a.lists.insert(KubedogApp::list_key(C, k), ListState { error: Some("timeout".into()), ..Default::default() });
            frame(&x, &mut a, vec![]);
            let (t, green) = draw(&x, &mut a, vec![]);
            let named = t.iter().any(|t| t.0.contains(&format!("{} couldn't be read", k.label())));
            assert!(named && !green, "{k:?}: named {named}, green {green}");
        }
    }
    /// The same as the app keeps them (read, with an error), and refused in one of two namespaces.
    #[test]
    fn a_failed_read_is_not_none() {
        let (x, mut a) = app();
        frame(&x, &mut a, vec![]);
        let (t, green) = draw(&x, &mut a, vec![]);
        assert!(green && !t.iter().any(|t| t.0.contains("Not looked at")), "all read, nothing to say");
        for k in [Kind::Pods, Kind::Deployments, Kind::StatefulSets, Kind::DaemonSets] {
            let in_one = NsRead { names: vec!["shop".into(), "closed".into()], failed: vec![("closed".into(), "Forbidden".into())], own_only: false };
            for (error, by_ns, want) in [
                (Some("i/o timeout"), None, format!("{} couldn't be read", k.label())),
                (Some("Error from server (Forbidden)"), None, format!("your account can't see {}", k.label())),
                (None, Some(in_one), format!("{} couldn't be read in 1 namespace", k.label())),
            ] {
                let (x, mut a) = app();
                a.lists.insert(KubedogApp::list_key(C, k), ListState { fetched: Some(Instant::now()), error: error.map(String::from), by_ns, ..Default::default() });
                frame(&x, &mut a, vec![]);
                let (t, green) = draw(&x, &mut a, vec![]);
                let count = |s: &str| t.iter().filter(|t| t.0 == s).count();
                // The namespaces' table goes by pods alone, and so do the bars, which show what was read.
                let pods = k == Kind::Pods;
                let known = 2 + pods as usize + (pods && error.is_some()) as usize;
                assert_eq!((count(&format!("Not looked at: {want}.")), count(&format!("Not known: {want}.")), count("None, or no usage read yet."), green), (1, known, 0, false), "{want}");
                assert_eq!(count("None, or no use read yet."), !pods as usize, "{want}");
            }
        }
    }
    /// What the question says: pods that stay until they're deleted, Git, and room for more.
    #[test]
    fn the_question_fits_the_change() {
        for (k, strategy, need, stays, more) in [(Kind::DaemonSets, "OnDelete", 600.0, true, true), (Kind::StatefulSets, "RollingUpdate", 600.0, false, true), (Kind::StatefulSets, "OnDelete", 10.0, true, false)] {
            let (x, mut a) = app();
            let (c, n) = (asks("100m", "400Mi"), if k == Kind::DaemonSets { "db-x2k4p" } else { "db-0" });
            let mut w = work("db", c.clone());
            w["spec"]["updateStrategy"] = json!({"type": strategy});
            put(&mut a, k, vec![w]);
            put(&mut a, Kind::Pods, vec![pod("db", n, c, "Running")]);
            use_of(&mut a, n, 50.0, need);
            a.probe_day(C, vec![day(n, "c", if more { 400.0 } else { 50.0 }, need)]);
            a.unlocked.insert(C.into());
            let body = click(&x, &mut a, 0).0;
            assert_eq!((body.contains("until somebody deletes it"), body.contains("Its pods are replaced"), body.contains("quota"), body.contains("Git")), (stays, !stays, more, true), "{body}");
        }
    }
    /// 3 cores used of 100m asked for, without a day of history: not "None", and the table says CPU isn't judged.
    #[test]
    fn cpu_that_cannot_be_judged_is_not_none() {
        let (x, mut a) = db(asks("100m", "1Gi"), asks("100m", "1Gi"), (3000.0, 1000.0), vec![]);
        let t = little(&x, &mut a);
        assert!(!t.contains("None, or no usage read yet."), "{t}");
        assert!(t.contains("CPU above the request isn't judged for 1 workload"), "{t}");
        // With a day of history it is.
        a.probe_day(C, vec![day("db-0", "c", 3000.0, 1000.0)]);
        let t = little(&x, &mut a);
        assert!(t.contains("short 2.9 cores CPU") && !t.contains("isn't judged"), "{t}");
    }
    /// No limit anywhere, and a CPU figure of 0.
    #[test]
    fn no_limit_to_raise() {
        let r = json!([con("c", json!({"requests": {"memory": "100Mi"}}))]);
        let (x, mut a) = db(r.clone(), r, (0.0, 20.0), vec![day("db-0", "c", 0.0, 20.0)]);
        let t = little(&x, &mut a);
        assert!(!t.contains("raise its limit first"), "{t}");
    }
    /// Requests set for the pod as a whole.
    #[test]
    fn requests_of_the_pod_as_a_whole() {
        let (x, mut a) = app();
        let (mut w, mut p) = (work("db", json!([con("c", json!({}))])), pod("db", "db-0", json!([con("c", json!({}))]), "Running"));
        let r = json!({"requests": {"cpu": "1", "memory": "2Gi"}});
        w["spec"]["template"]["spec"]["resources"] = r.clone();
        p["spec"]["resources"] = r;
        put(&mut a, Kind::StatefulSets, vec![w]);
        put(&mut a, Kind::Pods, vec![p]);
        use_of(&mut a, "db-0", 50.0, 100.0);
        let t = little(&x, &mut a);
        assert!(!t.contains("no requests"), "{t}");
        // It uses more than that: listed, but what to set on its container isn't known, in either table.
        use_of(&mut a, "db-0", 50.0, 3000.0);
        a.probe_day(C, vec![day("db-0", "c", 50.0, 3000.0)]);
        let t = little(&x, &mut a);
        assert!(t.contains("shop/db") && t.contains("set on the pod as a whole"), "{t}");
        assert_eq!(applies(&x, &mut a), 0);
    }
    /// The pods gone through once are those each workload has on its own page, without the ones that are over.
    #[test]
    fn pods_by_workload() {
        let (_, mut a) = app();
        let (cs, by) = (asks("100m", "100Mi"), |o: &str, k: &str| json!([{"uid": o, "kind": k, "name": o}]));
        let mut set = work("web-5d8f", cs.clone());
        set["metadata"]["ownerReferences"] = by("web", "Deployment");
        let mut pods = vec![pod("db", "db-0", cs.clone(), "Running"), pod("db", "db-1", cs.clone(), "Failed"), pod("other", "other-0", cs.clone(), "Running")];
        for (n, made) in [("web-5d8f-aaaaa", "2026-01-02T00:00:00Z"), ("web-5d8f-bbbbb", "2026-01-01T00:00:00Z")] {
            let mut p = pod("web-5d8f", n, cs.clone(), "Running");
            p["metadata"]["ownerReferences"] = by("web-5d8f", "ReplicaSet");
            p["metadata"]["creationTimestamp"] = json!(made);
            pods.push(p);
        }
        put(&mut a, Kind::Pods, pods);
        put(&mut a, Kind::ReplicaSets, vec![set]);
        let (web, db) = (work("web", cs.clone()), work("db", cs));
        for sets in [a.refs(C, Kind::ReplicaSets, ""), None] {
            let b = PodsBy::new(a.refs(C, Kind::Pods, "").unwrap(), sets);
            let names = |k, o| b.of(k, o).iter().map(|p| name_of(p)).collect::<Vec<_>>();
            assert_eq!(names(Kind::Deployments, &web), ["web-5d8f-bbbbb", "web-5d8f-aaaaa"]);
            assert_eq!(names(Kind::StatefulSets, &db), ["db-0"]);
            // Another kind of the same name has none of them.
            assert!(names(Kind::StatefulSets, &json!({"metadata": {"name": "web", "namespace": "shop", "uid": "x"}})).is_empty());
        }
    }
    /// Only prints the time a frame takes: run it with --ignored --nocapture.
    #[test]
    #[ignore]
    fn time_of_a_frame() {
        for (n, pods) in [(0, 20000), (100, 20000), (0, 5000), (50, 5000)] {
            let (x, mut a) = app();
            put(&mut a, Kind::DaemonSets, (0..n).map(|i| work(&format!("d{i}"), asks("100m", "100Mi"))).collect());
            put(&mut a, Kind::Pods, (0..pods).map(|i| pod(&format!("d{}", i % 100), &format!("d{}-{i:05}", i % 100), asks("100m", "100Mi"), "Running")).collect());
            frame(&x, &mut a, vec![]);
            let t = Instant::now();
            for _ in 0..5 { frame(&x, &mut a, vec![]); }
            println!("{n} daemon sets, {pods} pods: {:?} a frame", t.elapsed() / 5);
        }
    }
}
