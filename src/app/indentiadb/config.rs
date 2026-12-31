//! IndentiaDB: how it's set up, read from its pod and the config map its `--config` points to. Only the settings named
//! here are taken; an address or a key is never kept. The server decides by `[cluster] enabled` whether it's one node or
//! a cluster (off when it isn't there), so the number of pods alone doesn't tell.

use super::judge::Edition;
use serde_json::Value;
use std::collections::BTreeMap;

/// Where its configuration file comes from.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum Source {
    /// No `--config`: what's in the image.
    #[default]
    Image,
    /// A key of a config map.
    Map { name: String, key: String },
    /// A Secret, or a file made at the start.
    Other,
}

/// The settings of the file, as `section.key`.
pub(super) type Conf = BTreeMap<String, String>;

const FILE: [&str; 5] = ["cluster.enabled", "cluster.num_shards", "cluster.replicas_per_shard", "security.tls_enabled", "security.mtls_enabled"];

/// The variables whose value may be shown.
const ENV: [&str; 8] = ["IG_PRODUCTION", "IG_ACL_BYPASS", "IG_ACL_ENFORCE", "IG_ES_ACL_ENFORCE", "IG_ES_ALLOW_UNREPLICATED_WRITES", "IG_RAFT_LOG_RECOVERY", "IG_RDF_WAL_DIR", "ES_TEXT_ENGINE"];

/// What it keeps of the store's address: whether that's on disk.
pub(super) const ON_DISK: &str = "store on disk";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Mode {
    #[default]
    Unknown,
    Single,
    Cluster,
}

impl Mode {
    /// The mode in a few words, with the pods it should have.
    pub fn words(self, all: usize) -> Option<String> {
        Some(match (self, all) {
            (Mode::Unknown, _) => return None,
            (Mode::Single, _) => "Single node".into(),
            (Mode::Cluster, 0) => "Cluster mode".into(),
            (Mode::Cluster, 1) => "Cluster of 1, no HA".into(),
            (Mode::Cluster, 2) => "Cluster of 2, no HA".into(),
            (Mode::Cluster, n) => format!("HA, {n} nodes"),
        })
    }
    pub fn meaning(self, all: usize) -> String {
        match (self, all) {
            (Mode::Unknown, _) => String::new(),
            (Mode::Single, _) => "No copy on another node: when its pod stops, it's away until the pod is back.".into(),
            (Mode::Cluster, 0) => "It has no pods now.".into(),
            (Mode::Cluster, 1) => "Set up as a cluster, but with one node: no copy, and nothing takes over.".into(),
            (Mode::Cluster, 2) => "Both are needed to write: losing one stops it.".into(),
            (Mode::Cluster, n) => format!("A majority must be up to write: with all {n} voting it can miss {}.", (n - 1) / 2),
        }
    }
}

pub(super) fn mode(edition: Option<Edition>, conf: Option<&Conf>) -> Mode {
    match (edition, conf) {
        // It has no cluster mode.
        (Some(Edition::Community), _) => Mode::Single,
        (_, Some(c)) => if c.get("cluster.enabled").map(|v| v == "true").unwrap_or(false) { Mode::Cluster } else { Mode::Single },
        _ => Mode::Unknown,
    }
}

pub(super) fn on(v: &str) -> bool {
    matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

/// The variables of a container that are worth showing. One that comes from elsewhere is left out.
pub(super) fn env(c: &Value) -> Conf {
    let mut out = Conf::new();
    for e in c["env"].as_array().into_iter().flatten() {
        let (Some(k), Some(v)) = (e["name"].as_str(), e["value"].as_str()) else { continue };
        if ENV.contains(&k) {
            out.insert(k.into(), v.into());
        } else if k == "SURREALDB_URL" && ["surrealkv:", "rocksdb:", "file:"].iter().any(|s| v.starts_with(s)) {
            out.insert(ON_DISK.into(), "true".into());
        }
    }
    out
}

/// Where the file of `--config` comes from: the mount it's under, and the volume behind that.
pub(super) fn source(spec: &Value, c: &Value) -> Source {
    let words: Vec<&str> = ["command", "args"].iter().flat_map(|k| c[*k].as_array().into_iter().flatten()).filter_map(|x| x.as_str()).flat_map(str::split_whitespace).collect();
    let file = words.iter().enumerate().find_map(|(i, w)| w.strip_prefix("--config=").or_else(|| if *w == "--config" { words.get(i + 1).copied() } else { None }));
    let Some(file) = file.map(|f| f.trim_matches(|c| matches!(c, '"' | '\'' | ';'))) else { return Source::Image };
    let under = |m: &&Value| {
        let at = m["mountPath"].as_str().unwrap_or("").trim_end_matches('/');
        !at.is_empty() && (file == at || file.strip_prefix(at).map(|r| r.starts_with('/')).unwrap_or(false))
    };
    let Some(m) = c["volumeMounts"].as_array().into_iter().flatten().filter(under).max_by_key(|m| m["mountPath"].as_str().map(|p| p.trim_end_matches('/').len())) else { return Source::Image };
    let rest = file.strip_prefix(m["mountPath"].as_str().unwrap_or("").trim_end_matches('/')).unwrap_or("").trim_start_matches('/');
    let path = [m["subPath"].as_str().unwrap_or(""), rest].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join("/");
    let Some(v) = spec["volumes"].as_array().into_iter().flatten().find(|v| v["name"] == m["name"]) else { return Source::Other };
    // The key that's shown at this path: all keys by their own name, or the ones listed.
    let key = |cm: &Value| match cm["items"].as_array() {
        Some(l) => l.iter().find(|i| i["path"] == path.as_str()).and_then(|i| i["key"].as_str()).map(String::from),
        None => Some(path.clone()),
    };
    let one = |cm: &Value| Some(Source::Map { name: cm["name"].as_str()?.to_string(), key: key(cm)? });
    // Of several in one volume it isn't sure which has the file, unless they list it.
    let several: Vec<&Value> = v["projected"]["sources"].as_array().into_iter().flatten().collect();
    one(&v["configMap"]).or_else(|| several.iter().map(|s| &s["configMap"]).filter(|m| several.len() == 1 || m["items"].is_array()).find_map(one)).unwrap_or(Source::Other)
}

/// Parse the full document, retaining only known, correctly typed settings.
pub(super) fn read(text: &str) -> Option<Conf> {
    let doc = toml_edit::Document::parse(text).ok()?;
    let mut out = Conf::new();
    for key in FILE {
        let (section, field) = key.split_once('.')?;
        let Some(table) = doc.as_table().get(section) else {
            continue;
        };
        let Some(item) = table.as_table_like()?.get(field) else {
            continue;
        };
        let value = match field {
            "num_shards" => u32::try_from(item.as_integer()?)
                .ok()
                .filter(|n| *n > 0)?
                .to_string(),
            "replicas_per_shard" => {
                let replicas = u32::try_from(item.as_integer()?).ok()?;
                replicas.checked_add(1)?;
                replicas.to_string()
            }
            _ => item.as_bool()?.to_string(),
        };
        out.insert(key.into(), value);
    }
    Some(out)
}

pub(super) fn copies(c: &Conf) -> Option<u32> {
    c.get("cluster.replicas_per_shard")
        .map_or(Some(2), |v| v.parse::<u32>().ok())?
        .checked_add(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn single_or_cluster() {
        let m = |t: &str| mode(Some(Edition::Enterprise), read(t).as_ref());
        assert_eq!(m("[cluster]\nenabled = true # three\nnum_shards = 4\n"), Mode::Cluster);
        assert_eq!(m("[cluster]\nenabled = false\n[other]\nenabled = true\n"), Mode::Single);
        assert_eq!(m("[server]\nport = 7001\n"), Mode::Single, "off when it isn't there");
        assert_eq!(mode(Some(Edition::Community), None), Mode::Single);
        assert_eq!(mode(Some(Edition::Enterprise), None), Mode::Unknown);
        assert_eq!(Mode::Cluster.words(3).unwrap(), "HA, 3 nodes");
        assert_eq!(Mode::Cluster.words(1).unwrap(), "Cluster of 1, no HA");
        assert!(Mode::Cluster.meaning(5).ends_with("miss 2."));
        assert_eq!(Mode::Unknown.words(3), None);
    }

    #[test]
    fn only_known_settings_are_kept() {
        assert_eq!(
            read("[security]\ntls_enabled = true\npassword = \"x\"\n")
                .unwrap()
                .len(),
            1
        );
        let c = json!({ "env": [{ "name": "SURREALDB_URL", "value": "surrealkv:///data/db" }, { "name": "IG_S3_SECRET_KEY", "value": "x" }, { "name": "IG_PRODUCTION", "value": "true" }, { "name": "ES_TEXT_ENGINE", "valueFrom": {} }] });
        assert_eq!(env(&c).into_iter().collect::<Vec<_>>(), [("IG_PRODUCTION".to_string(), "true".to_string()), (ON_DISK.into(), "true".into())]);
        assert!(env(&json!({ "env": [{ "name": "SURREALDB_URL", "value": "wss://u:p@db:8000" }] })).is_empty());
    }

    #[test]
    fn finds_the_file() {
        let spec = json!({ "volumes": [{ "name": "c", "configMap": { "name": "graph-config" } }, { "name": "i", "configMap": { "name": "listed", "items": [{ "key": "a", "path": "db.toml" }] } }, { "name": "s", "secret": { "secretName": "x" } }] });
        let at = |mounts: Value, args: Value| source(&spec, &json!({ "volumeMounts": mounts, "args": args }));
        let map = |name: &str, key: &str| Source::Map { name: name.into(), key: key.into() };
        assert_eq!(at(json!([{ "name": "c", "mountPath": "/config" }]), json!(["serve", "--config", "/config/db.toml"])), map("graph-config", "db.toml"));
        assert_eq!(at(json!([{ "name": "s", "mountPath": "/config" }, { "name": "c", "mountPath": "/config/db.toml", "subPath": "k.toml" }]), json!(["exec indentiagraph serve \\\n --config=\"/config/db.toml\""])), map("graph-config", "k.toml"));
        assert_eq!(at(json!([{ "name": "i", "mountPath": "/etc/x/" }]), json!(["--config", "/etc/x/db.toml"])), map("listed", "a"));
        assert_eq!(at(json!([{ "name": "s", "mountPath": "/config" }]), json!(["--config", "/config/db.toml"])), Source::Other);
        assert_eq!(at(json!([]), json!(["serve"])), Source::Image);
    }

    #[test]
    fn shard_counts_are_bounded() {
        let conf = |n: &str| {
            read(&format!(
                "[cluster]\nenabled=true\nnum_shards=2\nreplicas_per_shard={n}"
            ))
        };
        assert!(conf("4294967295").is_none());
        assert!(conf("-1").is_none());
        assert_eq!(copies(&conf("4_294_967_294").unwrap()), Some(u32::MAX));
        assert_eq!(copies(&conf("2").unwrap()), Some(3));
        assert!(read("cluster.num_shards=0").is_none());
    }
}
