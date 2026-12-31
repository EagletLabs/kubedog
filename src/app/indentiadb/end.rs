//! IndentiaDB: why a server stopped, as it says so itself. Current versions leave one line of JSON when they can't start
//! or go on, and Kubernetes keeps it with the pod. Only known words are read from it: anything else is a plain crash.

use super::*;

/// The last thing a server said before it stopped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct End {
    reason: &'static str,
    /// The part it's about, in words ("" when it names none that's known).
    part: &'static str,
}

/// Longer than Kubernetes keeps: not something a server wrote.
const LONGEST: usize = 4096;

const REASONS: [&str; 13] = [
    "DataCorrupt",
    "DataMissing",
    "DecryptionFailed",
    "EncryptionUnavailable",
    "EncryptionMismatch",
    "FormatUnsupported",
    "DiskFull",
    "StorageUnavailable",
    "PermissionDenied",
    "ConfigInvalid",
    "LicenceInvalid",
    "IdentityMismatch",
    "Panic",
];

const PARTS: [(&str, &str); 11] = [
    ("config", "configuration"),
    ("encryption", "encryption"),
    ("licence", "licence"),
    ("audit-log", "audit log"),
    ("index", "index"),
    ("wal", "log of recent writes (WAL)"),
    ("checkpoint", "checkpoint"),
    ("raft-log", "cluster log (Raft)"),
    ("raft-snapshot", "cluster snapshot (Raft)"),
    ("raft-identity", "cluster identity"),
    ("server", "server"),
];

/// From the status of its container: this stop, or the one before when it was started again.
pub(super) fn of(status: &Value) -> Option<End> {
    let now = &status["state"]["terminated"];
    let t = if now.is_object() { now } else { &status["lastState"]["terminated"] };
    parse(t["message"].as_str()?)
}

fn parse(line: &str) -> Option<End> {
    let line = line.trim();
    if line.len() > LONGEST {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if v["version"] != 1 {
        return None;
    }
    let said = v["reason"].as_str()?;
    let reason = REASONS.into_iter().find(|r| *r == said)?;
    let part = PARTS.iter().find(|p| v["component"] == p.0).map(|p| p.1).unwrap_or("");
    Some(End { reason, part })
}

impl End {
    pub fn disk_full() -> End {
        End { reason: "DiskFull", part: "" }
    }

    /// In a few words, for a title or a cell.
    pub fn title(self) -> String {
        match (self.reason, self.part) {
            ("DataCorrupt", "") => "Its data is damaged".into(),
            ("DataCorrupt", p) => format!("Its {p} is damaged"),
            ("DataMissing", "") => "Some of its data is missing".into(),
            ("DataMissing", p) => format!("Its {p} is missing"),
            ("DecryptionFailed", _) => "Its data can't be decrypted".into(),
            ("EncryptionUnavailable", _) => "It can't get its encryption key".into(),
            ("EncryptionMismatch", _) => "Its encryption settings don't fit its data".into(),
            ("FormatUnsupported", _) => "This version can't read its data".into(),
            ("DiskFull", _) => "Its disk is full".into(),
            ("StorageUnavailable", _) => "It can't use its storage".into(),
            ("PermissionDenied", _) => "It isn't allowed to use its files".into(),
            ("ConfigInvalid", _) => "Its configuration isn't valid".into(),
            ("LicenceInvalid", _) => "Its licence isn't accepted".into(),
            ("IdentityMismatch", _) => "Its data belongs to another node or cluster".into(),
            _ => "It crashed".into(),
        }
    }

    pub fn todo(self) -> &'static str {
        match self.reason {
            "DataCorrupt" | "DataMissing" => "Keep its volume as it is, and read its log before you change anything. You may need a backup to get the data back.",
            "DecryptionFailed" | "EncryptionMismatch" => "Check that it has the key and settings its data was written with. Keep the old key.",
            "EncryptionUnavailable" => "Check the secret or the key service it gets its key from.",
            "FormatUnsupported" => "Check which version wrote the data, and go back to that version if this one is older.",
            "DiskFull" => "Make its volume larger. It may need a restart after that.",
            "StorageUnavailable" => "Check its volume, and the events of the pod.",
            "PermissionDenied" => "Check the user it runs as, and who owns the files on its volume.",
            "ConfigInvalid" => "Its log names the setting.",
            "LicenceInvalid" => "Check the licence key.",
            "IdentityMismatch" => "Check that each pod has its own volume, and that the cluster's name didn't change.",
            _ => "Read the last lines of its log.",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn line(reason: &str, component: &str) -> String {
        json!({ "version": 1, "reason": reason, "component": component, "retryable": false, "message": "x" }).to_string()
    }

    #[test]
    fn reads_what_a_server_left() {
        let t = |s: &str| parse(s).map(|e| e.title());
        assert_eq!(t(&line("DataCorrupt", "raft-log")).as_deref(), Some("Its cluster log (Raft) is damaged"));
        assert_eq!(t(&format!("{}\n", line("DiskFull", "wal"))).as_deref(), Some("Its disk is full"));
        assert_eq!(t(&line("DataCorrupt", "<b>new</b>")).as_deref(), Some("Its data is damaged"));
        for r in REASONS {
            assert_eq!(t(&line(r, "server")).as_deref() == Some("It crashed"), r == "Panic", "{r}");
        }
    }

    #[test]
    fn anything_else_is_a_plain_crash() {
        let v2 = json!({ "version": 2, "reason": "DiskFull" }).to_string();
        let long = format!("{}{}", line("DiskFull", "wal"), " x".repeat(LONGEST));
        for s in ["", "thread 'main' panicked", "[]", "{}", &line("Unknown", "server"), &line("Melted", "server"), &v2, &long] {
            assert_eq!(parse(s), None, "{s:.40}");
        }
    }

    #[test]
    fn this_stop_goes_before_the_last() {
        let end = |r: &str| json!({ "terminated": { "message": line(r, "server") } });
        assert_eq!(of(&json!({ "state": end("DiskFull"), "lastState": end("Panic") })), Some(End::disk_full()).map(|e| End { part: "server", ..e }));
        assert_eq!(of(&json!({ "state": { "waiting": {} }, "lastState": end("Panic") })).map(|e| e.title()).as_deref(), Some("It crashed"));
        // Killed for memory after an older reason: that one doesn't count any more.
        assert_eq!(of(&json!({ "state": { "terminated": { "reason": "OOMKilled" } }, "lastState": end("DiskFull") })), None);
    }
}
