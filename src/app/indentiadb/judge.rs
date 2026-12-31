//! IndentiaDB: the parts that decide (no drawing): which edition it is, what its licence says, the rules for why an
//! instance is in trouble and what to do, and the verdict. Everything here is pure, and tested at the bottom.

use super::config::{self, Mode};
use super::end::End;
use super::*;
use crate::app::pg::Check;
use crate::app::redis::judge::{bytes, exposed, image_name, spaced};

// ---------- edition and licence ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Edition {
    Enterprise,
    Community,
    Trial,
}

impl Edition {
    pub fn word(self) -> &'static str {
        match self {
            Edition::Enterprise => "Enterprise",
            Edition::Community => "Community Edition",
            Edition::Trial => "Trial",
        }
    }
}

/// The edition by the name of the image. IndentiaDB and IndentiaGraph are one product; the plain name is the Community
/// Edition for `indentiadb` (as it's published) and Enterprise for `indentiagraph`. What the server says goes first.
pub(super) fn edition_of(image: &str) -> Option<Edition> {
    Some(match image_name(image).as_str() {
        "indentiadb-trial" | "indentiagraph-trial" => Edition::Trial,
        "indentiadb" | "indentiadb-community" | "indentiagraph-community" => Edition::Community,
        "indentiagraph" | "indentiagraph-enterprise" | "indentiadb-enterprise" => Edition::Enterprise,
        _ => return None,
    })
}

/// What it says of its licence.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Licence {
    pub edition: Edition,
    /// A licence key was put in (else it's a trial, the free edition, or a build without a licence check).
    pub key: bool,
    pub until: Option<String>,
    pub days: Option<i64>,
    pub expiry: Option<i64>,
    pub to: Option<String>,
}

pub(super) fn licence(v: &Value) -> Option<Licence> {
    let now = kube::now_secs();
    licence_at(v, now, now)
}

pub(super) fn licence_at(v: &Value, received: i64, now: i64) -> Option<Licence> {
    use time::{format_description::well_known::Rfc3339, OffsetDateTime};
    let kind = v["type"].as_str()?;
    let edition = match kind {
        "trial" => Edition::Trial,
        "community" => Edition::Community,
        "licensed" | "internal" => if v["edition"] == "community" { Edition::Community } else { Edition::Enterprise },
        _ => return None,
    };
    // A date alone includes the whole UTC day. A timestamp names the actual instant.
    let date = v["expires_at"].as_str().and_then(|s| {
        let stamp = if s.len() == 10 {
            format!("{s}T23:59:59Z")
        } else {
            s.into()
        };
        let end = OffsetDateTime::parse(&stamp, &Rfc3339)
            .ok()?
            .unix_timestamp();
        Some((end, s.to_owned()))
    });
    // A count has only day precision. In particular zero is not proof of expiry
    // one second after the reply. Age it by whole days since that reading.
    let count = v["days_remaining"].as_i64().and_then(|d| {
        let end = received.checked_add(d.checked_mul(86400)?)?;
        let elapsed = now.saturating_sub(received).max(0) / 86400;
        Some((end, d.saturating_sub(elapsed)))
    });
    let dated = date.map(|(end, text)| {
        let days = if text.len() > 10 && end == now {
            -1
        } else {
            end.saturating_sub(now).div_euclid(86400)
        };
        (end, days, text)
    });
    // Prefer a precise date unless the count gives an earlier day.
    let (expiry, days, until) = match (dated, count) {
        (Some((_, days, _)), Some((end, d))) if d < days => (Some(end), Some(d), None),
        (Some((end, d, text)), _) => (Some(end), Some(d), Some(text)),
        (None, Some((end, d))) => (Some(end), Some(d), None),
        (None, None) => (None, None, None),
    };
    Some(Licence {
        edition,
        key: kind == "licensed",
        until,
        days,
        expiry,
        to: v["issued_to"]
            .as_str()
            .filter(|t| !t.is_empty())
            .map(String::from),
    })
}

/// The licence in words, and how it stands.
pub(super) fn licence_words(l: &Licence) -> (String, Tone) {
    let what = if l.edition == Edition::Trial { "trial" } else { "licence" };
    match (l.days, &l.until) {
        (Some(d), Some(u)) if d < 0 => (format!("{what} ended on {u}"), Tone::Danger),
        (Some(d), Some(u)) => (
            format!(
                "{what} until {u} ({})",
                if d == 0 {
                    "less than a day left".into()
                } else {
                    format!("{} left", face::many(d, "day"))
                }
            ),
            if d <= SOON {
                Tone::Warning
            } else {
                Tone::Success
            },
        ),
        (Some(d), None) if d < 0 => (format!("{what} ended"), Tone::Danger),
        (Some(0), None) => (format!("{what} ends in less than a day"), Tone::Warning),
        (Some(d), None) => (
            format!("{what} ends in {}", face::many(d, "day")),
            if d <= SOON {
                Tone::Warning
            } else {
                Tone::Success
            },
        ),
        _ if l.edition == Edition::Community => ("free, doesn't end".into(), Tone::Success),
        _ if l.edition == Edition::Enterprise && !l.key => ("no licence check".into(), Tone::Muted),
        _ => ("end date not known".into(), Tone::Muted),
    }
}

/// Days before its end that a licence is worth a warning.
const SOON: i64 = 14;

// ---------- the rules ----------

/// Said when some of a Deployment's pods may not be known.
pub(super) const MEMBERS: &str = "Pod membership not known";

/// One thing worth saying about an instance: what it is, why, and what to do about it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Finding {
    pub tone: Tone,
    pub title: String,
    pub why: String,
    pub todo: String,
}

impl Finding {
    pub fn check(&self) -> Check {
        Check { tone: self.tone, title: self.title.clone(), detail: format!("{} {}", self.why, self.todo).trim().to_string() }
    }
}

/// "no_leader" is "no leader".
pub(super) fn reason_words(d: &Value) -> String {
    d["reasons"].as_array().into_iter().flatten().filter_map(|r| r.as_str()).map(|r| r.replace('_', " ")).collect::<Vec<_>>().join(", ")
}

/// Look it over, worst first. `data` is the last answer, `reach` the services in front of it (None when not read).
pub(super) fn findings(f: &Found, edition: Option<Edition>, licence: Option<&Licence>, data: Option<&Value>, reach: Option<&[Svc]>, now: i64) -> Vec<Finding> {
    let mut out: Vec<Finding> = vec![];
    let mut say = |tone: Tone, title: String, why: String, todo: &str| out.push(Finding { tone, title, why, todo: todo.into() });
    let (up, all) = (f.up(), f.all());
    let stuck = |words: &[&str]| f.pods.iter().filter(|p| words.contains(&p.p.state.as_str())).count();
    if all == 0 && f.pods.is_empty() {
        return out;
    }
    // What holds for the pods that are known is said; what needs all of them (how many are ready, that there are
    // none) isn't.
    let whole = !f.membership_unknown;
    if !whole {
        say(Tone::Muted, MEMBERS.into(), "Some pods may belong to this Deployment, but Kubedog couldn't verify their ReplicaSet. What is said here is only of the pods that are known.".into(), "");
    }
    // The licence first: with an ended one the pods stay ready and every request is refused.
    if let Some(l) = licence {
        let what = if l.edition == Edition::Trial { "trial" } else { "licence" };
        let until = l.until.as_ref().map(|u| format!(" on {u}")).unwrap_or_default();
        match l.days {
            Some(d) if d < 0 => say(
                Tone::Danger,
                format!("The {what} has ended"),
                format!("It ended{until}. Its pods can still be ready, but it refuses requests."),
                "Put in a new licence key.",
            ),
            Some(d) if d <= SOON => say(
                Tone::Warning,
                format!("The {what} ends soon"),
                format!(
                    "It ends{until} {}. After that it refuses requests.",
                    if d == 0 {
                        "in less than a day".into()
                    } else {
                        format!("in {}", face::many(d, "day"))
                    }
                ),
                "Put in a new licence key before then.",
            ),
            _ => {}
        }
    }
    // The pods.
    let n = stuck(&["Unschedulable"]);
    if n > 0 {
        let note = f.pods.iter().map(|p| p.note.as_str()).find(|n| !n.is_empty()).unwrap_or("No node takes it.");
        // What comes after the first sentences is about making room for it, which says little.
        let note = note.split(" no new claims").next().unwrap_or(note).split(" preemption:").next().unwrap_or(note);
        say(Tone::Danger, format!("{} can't be placed on a node", face::many(n as i64, "pod")), note.to_string(), "See the pod's Scheduling tab.");
    }
    if stuck(&["ImagePullBackOff", "ErrImagePull", "InvalidImageName"]) > 0 {
        say(Tone::Danger, "Its image can't be pulled".into(), "The registry refused it or doesn't answer, or the name is wrong.".into(), "See the pod's Events.");
    }
    if stuck(&["OOMKilled"]) > 0 || f.pods.iter().any(|p| p.p.oom) {
        let size = f.memory_limit.map(|l| format!("its limit of {}", bytes(l))).unwrap_or_else(|| "what the node had for it".into());
        let now = stuck(&["OOMKilled"]) > 0;
        say(if now { Tone::Danger } else { Tone::Warning }, if now { "Killed for using too much memory" } else { "It was killed for using too much memory" }.into(), format!("It needed more than {size}."), "Raise the memory limit, or lower the memory a query may use.");
    }
    // Why they stopped, by their own word; the others only crash.
    let answers: Vec<&Value> = data.and_then(|d| d["pods"].as_array()).into_iter().flatten().collect();
    let mut ends: Vec<(End, Vec<&str>)> = vec![];
    for p in f.pods.iter().filter(|p| !p.p.ready) {
        if let Some(e) = p.end {
            match ends.iter_mut().find(|x| x.0 == e) {
                Some(x) => x.1.push(&p.p.name),
                None => ends.push((e, vec![&p.p.name])),
            }
        }
    }
    for (e, pods) in &ends {
        say(Tone::Danger, e.title(), format!("{} said so when {} last stopped.", pods.join(", "), if pods.len() == 1 { "it" } else { "they" }), e.todo());
    }
    let full: Vec<&str> = answers.iter().filter(|d| d["disk_full"] == true).filter_map(|d| d["name"].as_str()).filter(|n| !ends.iter().any(|e| e.0.title() == End::disk_full().title() && e.1.contains(n))).collect();
    if !full.is_empty() {
        say(Tone::Danger, End::disk_full().title(), format!("{} says so. It can't store what's written to it.", full.join(", ")), End::disk_full().todo());
    }
    const CRASHED: [&str; 5] = ["CrashLoopBackOff", "Error", "RunContainerError", "CreateContainerConfigError", "Completed"];
    let n = f.pods.iter().filter(|p| p.end.is_none() && CRASHED.contains(&p.p.state.as_str())).count();
    if n > 0 {
        let community = if edition == Some(Edition::Community) { " The Community Edition refuses to start with settings that need Enterprise, and names them." } else { "" };
        say(Tone::Danger, "It keeps stopping".into(), format!("{} can't stay up.{community}", face::many(n as i64, "pod")), "Read the last lines of its log: it says there why it stopped.");
    }
    if whole && f.pods.is_empty() {
        say(Tone::Danger, "It has no pods".into(), format!("Its workload asks for {all}, and none was made."), "See the events of its StatefulSet or Deployment.");
    }
    // What the ones that run say themselves.
    for d in answers.iter().filter(|d| d["ready"] == false) {
        let why = reason_words(d);
        say(Tone::Danger, format!("{} says it isn't ready", d["name"].as_str().unwrap_or("A pod")), if why.is_empty() { "It gives no reason.".into() } else { format!("Its reason: {why}.") }, "Its log tells more.");
    }
    if whole && up == 0 && !f.pods.is_empty() {
        let running = stuck(&["Not ready"]) > 0;
        say(Tone::Danger, "No pod is ready".into(), if running { "It runs, but doesn't pass its readiness check. Loading a large index can take a while." } else { "Nothing can reach it." }.into(), "Open a pod for its events and its log.");
    } else if whole && up < all && up > 0 {
        say(Tone::Warning, format!("{up} of {all} pods ready"), "The others aren't ready, or aren't there.".into(), "Open the ones that aren't to see their events and their log.");
    }
    // Restarts: a recent one is news, many old ones only a remark.
    let (restarts, last) = (f.pods.iter().map(|p| p.p.restarts).sum::<i64>(), f.pods.iter().filter_map(|p| p.stopped).max());
    if up > 0 {
        match last.filter(|t| restarts > 0 && now - t < 86400) {
            Some(t) => say(Tone::Warning, "It restarted in the last day".into(), format!("The last time {} ago; {} in all.", kube::human_duration((now - t).max(1)), face::many(restarts, "restart")), "See the log of the run before this one."),
            None if restarts >= 10 => say(Tone::Muted, format!("Restarted {restarts} times"), "Not in the last day, as far as Kubernetes still knows.".into(), ""),
            None => {}
        }
    }
    // Copies.
    if edition == Some(Edition::Community) && all > 1 {
        say(Tone::Warning, format!("{all} pods of a single-node edition"), "The Community Edition doesn't form a cluster: each pod is a database of its own, so answers depend on which one is asked.".into(), "Run one pod, or use Enterprise.");
    } else if f.mode == Mode::Single && all > 1 {
        say(Tone::Warning, format!("{all} pods that don't form a cluster"), "Cluster mode is off in its configuration: each pod is a database of its own, so answers depend on which one is asked.".into(), "Run one pod, or turn cluster mode on.");
    } else if f.mode == Mode::Cluster && all == 2 {
        say(Tone::Warning, "Two pods can't outvote each other".into(), "A cluster needs a majority to write: with two, losing one stops it.".into(), "Run three, or one.");
    }
    // A cluster is only as good as its spread: one node that takes the majority with it is no HA.
    if f.mode == Mode::Cluster && all > 2 {
        let on = |n: &str| f.pods.iter().filter(|p| p.p.node == n).count();
        let most = f.pods.iter().map(|p| p.p.node.as_str()).filter(|n| !n.is_empty()).map(|n| (on(n), n)).max();
        if let Some((n, node)) = most.filter(|x| all - x.0.min(all) < all / 2 + 1) {
            say(Tone::Warning, "One node can stop the cluster".into(), format!("{n} of its {all} pods run on {node}. Without that node there's no majority, so nothing can be written."), "Spread the pods over nodes.");
        }
    }
    // Settings that take a guard away.
    let set = |k: &str| f.env.get(k).map(|v| config::on(v));
    if set("IG_ACL_BYPASS") == Some(true) || set("IG_ACL_ENFORCE") == Some(false) {
        say(Tone::Warning, "Its access rules are switched off".into(), "IG_ACL_BYPASS or IG_ACL_ENFORCE in its pod says so: rules on who may see what aren't applied.".into(), "Take the setting out, unless it's for a test.");
    }
    if f.mode == Mode::Cluster && all > 1 && set("IG_ES_ALLOW_UNREPLICATED_WRITES") == Some(true) {
        say(Tone::Warning, "Search writes may stay on one node".into(), "IG_ES_ALLOW_UNREPLICATED_WRITES is on: what's written through the Elasticsearch-compatible API may not be copied to the other nodes.".into(), "It's meant for development only.");
    }
    // Its data.
    let lost = f.pods.iter().filter(|p| p.p.claims.is_empty()).count();
    if lost > 0 {
        let host = f.pods.iter().any(|p| p.p.claims.is_empty() && p.p.host);
        say(Tone::Warning, "Its data is on no volume of its own".into(), if host { "It's kept on the node's disk, and gone when the pod moves to another node." } else { "A new pod starts empty." }.into(), "Give it a persistent volume, unless its data is made anew at every start.");
    }
    if let Some(d) = data {
        let n = |k: &str| d[k].as_f64().unwrap_or(0.0);
        if n("red") > 0.0 {
            say(Tone::Danger, format!("{} without a working copy", face::many(n("red") as i64, "shard")), "What's in them can't be read or written now.".into(), "Bring back the pods that hold them.");
        }
        if n("yellow") > 0.0 {
            say(Tone::Warning, format!("{} short of copies", face::many(n("yellow") as i64, "shard")), "They work, with less to fall back on.".into(), "Check the pods that aren't ready.");
        }
        // Only when every pod told: a leader that wasn't heard isn't a missing one.
        let told = answers.iter().filter(|p| p["leader"].is_number()).count();
        if all > 1 && told == all && n("leaders") == 0.0 && edition != Some(Edition::Community) && f.mode == Mode::Cluster {
            say(Tone::Danger, "It has no leader".into(), "None of its pods leads the cluster, so nothing can be written.".into(), "Check that the pods reach each other.");
        }
        if n("lag") > 1000.0 {
            say(Tone::Warning, "A copy is behind".into(), format!("By {} changes: it may answer with older data.", spaced(n("lag"))), "Give it time after a restart; else look at that pod's load and disk.");
        }
        // Current versions keep their metrics for an administrator, unless no login is set up at all.
        if d["open"] == true {
            let out = reach.unwrap_or(&[]).iter().find(|s| exposed(s));
            let why = "It gave its metrics without a login. Current versions only do that when no login is set up, and then anyone who reaches it may do everything.";
            match out {
                Some(s) => say(Tone::Danger, "Reachable from outside, maybe without a login".into(), format!("{why} Service {} ({}) is open to outside the cluster.", s.name, s.kind), "Set up authentication, or close the service."),
                None => say(Tone::Warning, "It may not ask for a login".into(), why.into(), "Set up authentication if others can reach it."),
            }
        }
        for e in d["errors"].as_array().into_iter().flatten().filter_map(|e| e.as_str()) {
            say(Tone::Muted, "Couldn't ask a pod".into(), e.to_string(), if f.https { "It serves HTTPS; this computer has to trust its certificate." } else { "" });
        }
    }
    if !f.image.contains('@') && (f.image.ends_with(":latest") || !f.image.rsplit('/').next().unwrap_or("").contains(':')) {
        say(Tone::Muted, "Its image isn't pinned".into(), "The tag is latest (or none): a restart may bring another version.".into(), "Name a version.");
    }
    out.sort_by_key(|c| match c.tone {
        Tone::Danger => 0,
        Tone::Warning => 1,
        _ => 2,
    });
    out
}

// ---------- the verdict ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum State {
    Broken,
    Partly,
    Look,
    Starting,
    Running,
    Off,
    Unknown,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::Broken => "Down",
            State::Partly => "Partly down",
            State::Look => "To look at",
            State::Starting => "Starting",
            State::Running => "Running",
            State::Unknown => "Not known",
            State::Off => "Switched off",
        }
    }
    /// The order of the cards: the worst first.
    pub fn rank(self) -> u8 {
        self as u8
    }
}

/// What the page says first.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Verdict {
    pub state: State,
    pub tone: Tone,
    pub headline: String,
    pub why: String,
    pub todo: String,
}

pub(super) fn verdict(f: &Found, found: &[Finding]) -> Verdict {
    let (up, all) = (f.up(), f.all());
    let make = |state, tone, headline: String, why: String, todo: String| Verdict { state, tone, headline, why, todo };
    if f.membership_unknown {
        // The pods that aren't known may be fine: what is confirmed is worth a look, not proof that it's down.
        return match found
            .first()
            .filter(|x| matches!(x.tone, Tone::Danger | Tone::Warning))
        {
            Some(w) => make(
                State::Look,
                w.tone,
                w.title.clone(),
                w.why.clone(),
                w.todo.clone(),
            ),
            None => make(
                State::Unknown,
                Tone::Muted,
                MEMBERS.into(),
                "Kubedog could not verify the ReplicaSets of this Deployment.".into(),
                String::new(),
            ),
        };
    }
    if all == 0 && f.pods.is_empty() {
        return make(State::Off, Tone::Muted, "Switched off: 0 replicas".into(), "Its workload asks for no pods.".into(), String::new());
    }
    let worst = found.first().filter(|x| matches!(x.tone, Tone::Danger | Tone::Warning));
    let starting = !f.pods.is_empty() && f.pods.iter().all(|p| matches!(p.p.state.as_str(), "Pending" | "ContainerCreating" | "PodInitializing"));
    if up == 0 && starting {
        return make(State::Starting, Tone::Info, "Starting: no pod is ready yet".into(), String::new(), String::new());
    }
    match worst {
        Some(w) => {
            let state = if up == 0 { State::Broken } else if up < all { State::Partly } else { State::Look };
            make(state, w.tone, w.title.clone(), w.why.clone(), w.todo.clone())
        }
        None => make(State::Running, Tone::Success, format!("Running: {up} of {all} pods ready"), String::new(), String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn found(pods: usize) -> Found {
        let pod = |i: usize| {
            let p = json!({ "metadata": { "name": format!("graph-{i}") }, "spec": { "volumes": [{ "name": "d", "persistentVolumeClaim": { "claimName": format!("d-{i}") } }] }, "status": { "conditions": [{ "type": "Ready", "status": "True" }], "containerStatuses": [{ "name": "db", "ready": true, "restartCount": 0 }] } });
            super::super::pod_of(&p, &json!({ "name": "db", "volumeMounts": [{ "name": "d" }] }))
        };
        Found {
            id: crate::app::indentiadb::tests::test_id(),
            image: "x/indentiagraph:1".into(),
            pods: (0..pods).map(pod).collect(),
            want: Some(pods),
            membership_unknown: false,
            http: Some(7001),
            https: false,
            search: None,
            memory_limit: None,
            made_by: None,
            source: Default::default(),
            env: Default::default(),
            mode: Default::default(),
        }
    }

    fn first(f: &Found, e: Edition, l: Option<&Licence>, d: Option<&Value>) -> (State, Tone, String) {
        let v = verdict(f, &findings(f, Some(e), l, d, Some(&[]), 1_000_000));
        (v.state, v.tone, v.headline)
    }

    #[test]
    fn the_three_editions() {
        for (image, e) in [
            ("ghcr.io/indentiaplatform/indentiadb:2.1", Some(Edition::Community)),
            ("ghcr.io/indentiaplatform/indentiadb-trial@sha256:ab", Some(Edition::Trial)),
            ("r.example:5000/a/indentiagraph@sha256:ab", Some(Edition::Enterprise)),
            ("r.example/indentiagraph-community:1", Some(Edition::Community)),
            ("r.example/indentiagraph-operator:1", None),
            ("r.example/indentiadb-docs:1", None),
        ] {
            assert_eq!(edition_of(image), e, "{image}");
        }
        let l = |v: Value| licence(&v).map(|l| (l.edition, l.key));
        assert_eq!(l(json!({ "type": "trial", "edition": "enterprise" })), Some((Edition::Trial, false)));
        assert_eq!(l(json!({ "type": "licensed", "edition": "enterprise" })), Some((Edition::Enterprise, true)));
        assert_eq!(l(json!({ "type": "internal" })), Some((Edition::Enterprise, false)));
        assert_eq!(l(json!({ "type": "community", "edition": "community" })), Some((Edition::Community, false)));
        assert_eq!(l(json!({ "license": { "status": "active" } })), None);
    }

    #[test]
    fn a_licence_that_ends() {
        let l = |days: i64| Licence { edition: Edition::Trial, key: false, until: Some("2027-01-10".into()), days: Some(days), expiry: None, to: None };
        assert_eq!(first(&found(1), Edition::Trial, Some(&l(-1)), None), (State::Look, Tone::Danger, "The trial has ended".into()));
        assert_eq!(first(&found(1), Edition::Trial, Some(&l(0)), None).2, "The trial ends soon");
        assert_eq!(first(&found(1), Edition::Trial, Some(&l(15)), None).0, State::Running);
        assert_eq!(licence_words(&l(1)).0, "trial until 2027-01-10 (1 day left)");
    }

    #[test]
    fn pods_and_copies() {
        assert_eq!(first(&found(3), Edition::Enterprise, None, None).0, State::Running);
        let mut pair = found(2);
        pair.mode = Mode::Cluster;
        assert_eq!(first(&pair, Edition::Enterprise, None, None).2, "Two pods can't outvote each other");
        assert_eq!(first(&found(3), Edition::Community, None, None).2, "3 pods of a single-node edition");
        let mut off = found(0);
        assert_eq!(first(&off, Edition::Enterprise, None, None).0, State::Off);
        off.want = Some(1);
        assert_eq!(first(&off, Edition::Enterprise, None, None), (State::Broken, Tone::Danger, "It has no pods".into()));
        let mut f = found(1);
        f.pods[0].p.ready = false;
        f.pods[0].p.state = "Unschedulable".into();
        f.pods[0].note = "0/12 nodes are available: 5 node(s) had untolerated taint(s). no new claims to deallocate, preemption: x".into();
        let v = verdict(&f, &findings(&f, None, None, None, None, 0));
        assert_eq!((v.state, v.why.as_str()), (State::Broken, "0/12 nodes are available: 5 node(s) had untolerated taint(s)."));
        f.pods[0].p.state = "Pending".into();
        assert_eq!(first(&f, Edition::Enterprise, None, None).0, State::Starting);
    }

    #[test]
    fn the_mode_counts() {
        let mut f = found(3);
        f.mode = Mode::Single;
        assert_eq!(first(&f, Edition::Enterprise, None, None).2, "3 pods that don't form a cluster");
        f.mode = Mode::Cluster;
        assert_eq!(first(&f, Edition::Enterprise, None, None).0, State::Running);
        for (i, n) in ["a", "a", "b"].iter().enumerate() {
            f.pods[i].p.node = n.to_string();
        }
        assert_eq!(first(&f, Edition::Enterprise, None, None).2, "One node can stop the cluster");
        f.pods[1].p.node = "c".into();
        assert_eq!(first(&f, Edition::Enterprise, None, None).0, State::Running);
        f.env.insert("IG_ES_ALLOW_UNREPLICATED_WRITES".into(), "true".into());
        assert_eq!(first(&f, Edition::Enterprise, None, None).2, "Search writes may stay on one node");
        let mut f = found(1);
        f.env.insert("IG_ACL_ENFORCE".into(), "false".into());
        assert_eq!(first(&f, Edition::Enterprise, None, None).2, "Its access rules are switched off");
    }

    #[test]
    fn why_it_stopped() {
        let left = |r: &str, c: &str| end::of(&json!({ "lastState": { "terminated": { "message": json!({ "version": 1, "reason": r, "component": c }).to_string() } } }));
        let mut f = found(3);
        for i in [1, 2] {
            f.pods[i].p.ready = false;
            f.pods[i].p.state = "CrashLoopBackOff".into();
        }
        f.pods[1].end = left("DataCorrupt", "index");
        let titles = |f: &Found, d: Option<&Value>| findings(f, None, None, d, None, 0).into_iter().map(|x| x.title).collect::<Vec<_>>();
        // One said why, the other just crashes.
        assert_eq!(titles(&f, None)[..2], ["Its index is damaged", "It keeps stopping"]);
        f.pods[2].end = left("DataCorrupt", "index");
        let all = findings(&f, None, None, None, None, 0);
        assert_eq!(all[0].why, "graph-1, graph-2 said so when they last stopped.");
        assert!(!all.iter().any(|x| x.title == "It keeps stopping"));
        // It runs again: what was is no trouble now.
        let mut f = found(1);
        f.pods[0].end = left("Panic", "server");
        assert_eq!(first(&f, Edition::Enterprise, None, None).0, State::Running);
        // Full while it runs, said once.
        let full = json!({ "pods": [{ "name": "graph-0", "ready": true, "disk_full": true }] });
        assert_eq!(first(&f, Edition::Enterprise, None, Some(&full)).2, "Its disk is full");
        f.pods[0].p.ready = false;
        f.pods[0].end = left("DiskFull", "wal");
        assert_eq!(titles(&f, Some(&full)).iter().filter(|t| *t == "Its disk is full").count(), 1);
    }

    #[test]
    fn what_it_says_itself() {
        let not = json!({ "pods": [{ "name": "graph-0", "ready": false, "reasons": ["no_leader"] }] });
        let f = findings(&found(1), None, None, Some(&not), None, 0);
        assert_eq!((f[0].title.as_str(), f[0].why.as_str()), ("graph-0 says it isn't ready", "Its reason: no leader."));
        let pods = |n: usize| (0..n).map(|_| json!({ "leader": 0.0 })).collect::<Vec<_>>();
        let mut cluster = found(3);
        cluster.mode = Mode::Cluster;
        assert_eq!(
            first(
                &cluster,
                Edition::Enterprise,
                None,
                Some(&json!({ "leaders": 0.0, "pods": pods(3) }))
            )
            .2,
            "It has no leader"
        );
        // One pod wasn't heard: it may be the leader.
        assert_eq!(first(&cluster, Edition::Enterprise, None, Some(&json!({ "leaders": 0.0, "pods": pods(2) }))).0, State::Running);
        assert_eq!(first(&found(1), Edition::Enterprise, None, Some(&json!({ "open": true }))).2, "It may not ask for a login");
    }

    #[test]
    fn expiry_respects_offsets_and_counts() {
        let at = |s: &str, days: Option<i64>| {
            licence_at(
                &json!({"type":"trial","expires_at":s,"days_remaining":days}),
                0,
                0,
            )
            .unwrap()
        };
        assert_eq!(at("1970-01-01T01:00:00+02:00", None).expiry, Some(-3600));
        assert_eq!(at("1969-12-31T23:00:00-02:00", None).expiry, Some(3600));
        assert_eq!(at("1970-01-15", None).days, Some(14));
        assert_eq!(licence_words(&at("1970-01-15", None)).1, Tone::Warning);
        assert_eq!(licence_words(&at("1970-01-16", None)).1, Tone::Success);
        assert_eq!(at("1969-12-31", Some(30)).days, Some(-1));
        assert_eq!(at("1970-01-30", Some(-1)).until, None);
        assert_eq!(at("1970-02-31", Some(i64::MAX)).days, None);
    }

    #[test]
    fn counts_age_and_short_durations_can_cross_midnight() {
        let l = licence_at(
            &json!({"type":"trial","expires_at":"1970-01-02T00:01:00Z"}),
            86340,
            86340,
        )
        .unwrap();
        assert!(licence_words(&l).0.contains("less than a day"));
        let checks = findings(&found(1), None, Some(&l), None, None, 86340);
        assert!(!checks[0].why.contains("today"));
        let date = licence_at(
            &json!({"type":"trial","expires_at":"1970-01-02"}),
            86340,
            86340,
        )
        .unwrap();
        assert_eq!(date.days, Some(1));
        let aged = licence_at(&json!({"type":"trial","days_remaining":1}), 0, 172800).unwrap();
        assert_eq!(aged.days, Some(-1));
        let zero = licence_at(&json!({"type":"trial","days_remaining":0}), 0, 1).unwrap();
        assert_eq!(zero.days, Some(0));
    }
}
