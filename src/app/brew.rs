//! What Homebrew does after a click on "Update with Homebrew": it updates Kubedog, and moves what came from the old
//! tap to the new one. The new download is there before anything is removed.
use super::update::BrewState;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const OLD: &str = "pezzking/tap";
const NEW: &str = "eagletlabs/tap";

/// Takes the old one away and puts the new one in its place, in one process of its own: closing Kubedog (or the
/// terminal it was started from) in between doesn't leave a computer without Kubedog. A formula can have older
/// versions beside the newest; with one left, Homebrew refuses the same name from another tap. The first uninstall
/// is without --force, so a pinned Kubedog stays. Never --zap: that would take settings too.
const REPLACE: &str = r#"trap '' HUP INT
brew=$1 kind=$2 old=$3 new=$4
shift 4
"$brew" uninstall "$kind" "$old" || exit 1
if [ "$kind" = --formula ] && "$brew" list --formula --versions kubedog >/dev/null 2>&1; then
    "$brew" uninstall --force --formula "$old"
fi
"$brew" install "$kind" "$new" "$@""#;

/// The two things Homebrew has of Kubedog.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Pack {
    App,
    Program,
}

impl Pack {
    fn kind(self) -> &'static str {
        if self == Pack::App { "--cask" } else { "--formula" }
    }

    fn name(self) -> &'static str {
        if self == Pack::App { "kubedog-app" } else { "kubedog" }
    }

    fn from(self, tap: &str) -> String {
        format!("{tap}/{}", self.name())
    }

    /// Whether it's in Homebrew's list, from any tap.
    fn is_in(self, list: &[String]) -> bool {
        list.iter().any(|n| n.rsplit('/').next() == Some(self.name()))
    }
}

/// One of them on its way to the new tap.
#[derive(Clone, PartialEq, Debug)]
pub(super) struct Move {
    pack: Pack,
    /// The app's folder, where Homebrew put it somewhere else than in /Applications.
    folder: Option<String>,
    /// The old one is gone already, from a try before this one.
    gone: bool,
}

impl Move {
    /// The line that installs it, for a terminal.
    fn line(&self) -> String {
        let folder = self.folder.as_ref().map(|f| format!(" --appdir='{}'", f.replace('\'', r"'\''"))).unwrap_or_default();
        format!("brew install {} {}{folder}", self.pack.kind(), self.pack.from(NEW))
    }
}

/// The line to run by hand for what is missing now.
pub(super) fn by_hand(gone: &[Move]) -> String {
    gone.iter().map(Move::line).collect::<Vec<_>>().join(" && ")
}

/// The folder of the app as Homebrew recorded it (a link next to its records), when it isn't /Applications.
fn app_folder(brew: &Path) -> Option<String> {
    let versions = std::fs::read_dir(brew.parent()?.parent()?.join("Caskroom/kubedog-app")).ok()?;
    let app = versions.flatten().find_map(|v| std::fs::read_link(v.path().join("Kubedog.app")).ok())?;
    let folder = app.parent().filter(|f| f.is_absolute() && *f != Path::new("/Applications"))?;
    folder.to_str().map(String::from)
}

/// One click: the program, where what it says goes, and what to do while it works.
pub(super) struct Run<'a> {
    pub brew: &'a Path,
    pub file: &'a std::fs::File,
    pub tick: &'a dyn Fn(),
}

impl Run<'_> {
    fn note(&self, text: &str) {
        let mut f = self.file;
        let _ = writeln!(f, "{text}");
    }

    fn ready(program: &Path) -> Command {
        let mut c = Command::new(program);
        crate::kube::quiet(&mut c);
        c.env("PATH", crate::kube::child_path()).env("HOMEBREW_NO_ENV_HINTS", "1").env("HOMEBREW_NO_COLOR", "1").env("NONINTERACTIVE", "1").stdin(Stdio::null());
        c
    }

    /// For the move: no newer list halfway (what was downloaded is what gets installed), and nothing else cleaned up.
    fn only_kubedog(c: &mut Command) {
        c.env("HOMEBREW_NO_AUTO_UPDATE", "1").env("HOMEBREW_NO_AUTOREMOVE", "1").env("HOMEBREW_NO_INSTALL_CLEANUP", "1");
    }

    /// Runs it to its end; whether it went well.
    fn wait(&self, mut c: Command) -> bool {
        let (Ok(o), Ok(e)) = (self.file.try_clone(), self.file.try_clone()) else { return false };
        let mut child = match c.stdout(o).stderr(e).spawn() {
            Ok(c) => c,
            Err(e) => {
                self.note(&format!("Homebrew couldn't be started: {e}"));
                return false;
            }
        };
        loop {
            match child.try_wait() {
                Ok(Some(s)) => return s.success(),
                Ok(None) => {
                    (self.tick)();
                    std::thread::sleep(std::time::Duration::from_millis(if cfg!(test) { 10 } else { 400 }));
                }
                Err(_) => return false,
            }
        }
    }

    fn step(&self, args: &[String]) -> bool {
        self.note(&format!("brew {}", args.join(" ")));
        let mut c = Self::ready(self.brew);
        c.args(args);
        self.wait(c)
    }

    fn prepare(&self, args: &[&str]) -> bool {
        self.note(&format!("brew {}", args.join(" ")));
        let mut c = Self::ready(self.brew);
        Self::only_kubedog(&mut c);
        c.args(args);
        self.wait(c)
    }

    /// What Homebrew has installed, each with its tap. Nothing when it can't say.
    fn installed(&self) -> Option<Vec<String>> {
        let o = Self::ready(self.brew).args(["list", "--full-name"]).output().ok().filter(|o| o.status.success())?;
        Some(String::from_utf8_lossy(&o.stdout).split_whitespace().map(String::from).collect())
    }

    /// Reading the lists again fails when any one source can't be reached; Kubedog's may be fine, so only what comes
    /// after it decides.
    fn read_lists(&self, update: &[String]) {
        if !self.step(update) {
            self.note("Homebrew couldn't read all of its lists again; trying the update anyway.");
        }
    }

    /// The new tap and the new downloads, before anything is removed. Homebrew 6 and later load nothing from a tap
    /// that isn't trusted (`install` with a full name trusts that one by itself, `fetch` doesn't); an older one
    /// doesn't know `trust`, so only the download decides.
    fn fetched(&self, moves: &[Move]) -> bool {
        self.prepare(&["tap", NEW])
            && moves.iter().all(|m| {
                let (kind, new) = (m.pack.kind(), m.pack.from(NEW));
                self.prepare(&["trust", kind, &new]);
                self.prepare(&["fetch", kind, &new])
            })
    }

    fn replace(&self, m: &Move) -> bool {
        let (kind, old, new) = (m.pack.kind(), m.pack.from(OLD), m.pack.from(NEW));
        let folder = m.folder.as_ref().map(|f| format!("--appdir={f}"));
        let mut c;
        if m.gone {
            self.note(&m.line());
            c = Self::ready(self.brew);
            c.args(["install", kind, &new]);
        } else {
            self.note(&format!("brew uninstall {kind} {old} && {}", m.line()));
            c = Self::ready(Path::new("/bin/sh"));
            c.args(["-c", REPLACE, "sh"]).arg(self.brew).args([kind, &old, &new]);
        }
        Self::only_kubedog(&mut c);
        c.args(folder);
        self.wait(c)
    }

    /// `steps`: today's two (read the lists, update the Kubedog that runs). `before`: what a try before this one
    /// left missing. Gives how it ended, and what is missing now.
    pub fn go(&self, steps: &[Vec<String>; 2], before: Vec<Move>) -> (BrewState, Vec<Move>) {
        let [update, upgrade] = steps;
        let list = self.installed();
        if list.is_none() {
            self.note("Homebrew couldn't say what is installed from where; nothing moves to another tap.");
        }
        let mut moves: Vec<Move> = before.into_iter().filter(|m| !list.as_ref().is_some_and(|l| m.pack.is_in(l))).collect();
        for pack in [Pack::App, Pack::Program] {
            if list.as_ref().is_some_and(|l| l.contains(&pack.from(OLD))) {
                moves.push(Move { pack, folder: app_folder(self.brew).filter(|_| pack == Pack::App), gone: false });
            }
        }
        self.read_lists(update);
        // The one that runs, when it isn't on its way to the new tap itself.
        let runs = if upgrade.iter().any(|a| a == "--cask") { Pack::App } else { Pack::Program };
        let moving = moves.iter().any(|m| m.pack == runs);
        let missing = |moves: &[Move]| moves.iter().filter(|m| m.gone).cloned().collect::<Vec<_>>();
        if !moving && !self.step(upgrade) {
            let gone = missing(&moves);
            return (if gone.is_empty() { BrewState::Failed } else { BrewState::Gone }, gone);
        }
        if moves.is_empty() {
            return (BrewState::Done, vec![]);
        }
        if !self.fetched(&moves) {
            let gone = missing(&moves);
            if !gone.is_empty() {
                return (BrewState::Gone, gone);
            }
            self.note("The new tap or its download couldn't be had; nothing was removed. Updating from the old tap.");
            return (if !moving || self.step(upgrade) { BrewState::Stayed } else { BrewState::Failed }, vec![]);
        }
        for i in 0..moves.len() {
            if self.replace(&moves[i]) {
                moves[i].gone = false;
                continue;
            }
            // Homebrew says what is there now. When it can't, the one that failed counts as missing.
            let now = self.installed();
            for (j, m) in moves.iter_mut().enumerate() {
                m.gone = match &now {
                    Some(l) => !m.pack.is_in(l),
                    None => m.gone || j == i,
                };
            }
            let gone = missing(&moves);
            return (if gone.is_empty() { BrewState::Kept } else { BrewState::Gone }, gone);
        }
        (BrewState::Moved, vec![])
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::update::brew_steps;
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    const APP: &str = "brew upgrade --cask kubedog-app";
    const PROGRAM: &str = "brew upgrade kubedog";

    /// Stands in for Homebrew: writes down what it's asked, keeps its own list of what is installed, and fails at the
    /// lines in `fail`. What was not downloaded can't be installed, and the move must not read the lists again.
    const FAKE: &str = r#"#!/bin/sh
d=$(dirname "$0")/..
echo "$*" >> "$d/log"
case "$1" in
    tap | trust | fetch | uninstall | install) [ "$HOMEBREW_NO_AUTO_UPDATE$HOMEBREW_NO_AUTOREMOVE$HOMEBREW_NO_INSTALL_CLEANUP" = 111 ] || exit 9 ;;
esac
case "$1" in uninstall | install) echo "$PPID $$" >> "$d/parents" ;; esac
if grep -qxF -- "$*" "$d/fail"; then echo "no: $*"; exit 1; fi
case "$1 $2" in
    "list --full-name") cat "$d/list" ;;
    "list --formula") [ -e "$d/older" ] ;;
    "fetch "*) echo "$3" >> "$d/fetched" ;;
    "uninstall --force") rm "$d/older" ;;
    "uninstall "*)
        grep -qxF -- "$3" "$d/list" || exit 1
        grep -vxF -- "$3" "$d/list" > "$d/rest"
        mv "$d/rest" "$d/list"
        if [ -e "$d/hangup" ]; then kill -HUP "$PPID"; kill -INT "$PPID"; fi ;;
    "install "*)
        [ ! -e "$d/older" ] && grep -qxF -- "$3" "$d/fetched" && echo "$3" >> "$d/list" ;;
esac
"#;

    struct Fake(PathBuf);

    impl Fake {
        fn new(installed: &[&str]) -> Fake {
            static N: AtomicU32 = AtomicU32::new(0);
            let d = std::env::temp_dir().join(format!("kubedog-brew-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir_all(d.join("bin")).unwrap();
            std::fs::write(d.join("bin/brew"), FAKE).unwrap();
            std::fs::set_permissions(d.join("bin/brew"), std::fs::Permissions::from_mode(0o755)).unwrap();
            let f = Fake(d);
            f.put("list", &[&["homebrew/core/jq", "pezzking/tap/runwayleft"], installed].concat());
            f.put("fail", &[]);
            f
        }

        fn put(&self, name: &str, lines: &[&str]) {
            std::fs::write(self.0.join(name), lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        }

        fn lines(&self, name: &str) -> Vec<String> {
            std::fs::read_to_string(self.0.join(name)).unwrap_or_default().lines().map(String::from).collect()
        }

        /// Presses the button: how it ended, what is missing, and what Homebrew was asked this time.
        fn press(&self, line: &str, before: Vec<Move>) -> (BrewState, Vec<Move>, Vec<String>) {
            self.put("log", &[]);
            let file = std::fs::File::create(self.0.join("said")).unwrap();
            let (state, gone) = Run { brew: &self.0.join("bin/brew"), file: &file, tick: &|| {} }.go(&brew_steps(line), before);
            let log = self.lines("log");
            // Whatever happened: settings are never taken, and the old tap itself stays.
            assert!(!log.iter().any(|l| l.contains("zap") || l.contains("untap") || l.contains("runwayleft")), "{log:?}");
            (state, gone, log)
        }

        /// What is installed of Kubedog.
        fn has(&self) -> Vec<String> {
            self.lines("list").into_iter().filter(|l| l.contains("kubedog")).collect()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_app_moves_to_the_new_tap_once() {
        let f = Fake::new(&["pezzking/tap/kubedog-app"]);
        let (state, gone, log) = f.press(APP, vec![]);
        assert_eq!((state, gone), (BrewState::Moved, vec![]));
        assert_eq!(log, [
            "list --full-name",
            "update",
            "tap eagletlabs/tap",
            "trust --cask eagletlabs/tap/kubedog-app",
            "fetch --cask eagletlabs/tap/kubedog-app",
            "uninstall --cask pezzking/tap/kubedog-app",
            "install --cask eagletlabs/tap/kubedog-app",
        ]);
        assert_eq!(f.has(), ["eagletlabs/tap/kubedog-app"]);
        // The second press is an ordinary update.
        let (state, _, log) = f.press(APP, vec![]);
        assert_eq!(state, BrewState::Done);
        assert_eq!(log, ["list --full-name", "update", "upgrade --cask kubedog-app"]);
        assert_eq!(f.has(), ["eagletlabs/tap/kubedog-app"]);
    }

    #[test]
    fn the_program_moves_with_its_older_versions() {
        let f = Fake::new(&["pezzking/tap/kubedog"]);
        f.put("older", &[]);
        // An older Homebrew doesn't know `trust`.
        f.put("fail", &["trust --formula eagletlabs/tap/kubedog"]);
        let (state, _, log) = f.press(PROGRAM, vec![]);
        assert_eq!(state, BrewState::Moved);
        assert_eq!(log[2..], [
            "tap eagletlabs/tap",
            "trust --formula eagletlabs/tap/kubedog",
            "fetch --formula eagletlabs/tap/kubedog",
            "uninstall --formula pezzking/tap/kubedog",
            "list --formula --versions kubedog",
            "uninstall --force --formula pezzking/tap/kubedog",
            "install --formula eagletlabs/tap/kubedog",
        ]);
        assert_eq!(f.has(), ["eagletlabs/tap/kubedog"]);
    }

    #[test]
    fn both_are_downloaded_before_either_is_removed() {
        let f = Fake::new(&["pezzking/tap/kubedog", "pezzking/tap/kubedog-app"]);
        let (state, _, log) = f.press(APP, vec![]);
        assert_eq!(state, BrewState::Moved);
        let at = |l: &str| log.iter().position(|x| x == l).unwrap_or_else(|| panic!("{l} in {log:?}"));
        assert!(at("fetch --cask eagletlabs/tap/kubedog-app") < at("uninstall --cask pezzking/tap/kubedog-app"));
        assert!(at("fetch --formula eagletlabs/tap/kubedog") < at("uninstall --cask pezzking/tap/kubedog-app"));
        // The app is back before the program goes.
        assert!(at("install --cask eagletlabs/tap/kubedog-app") < at("uninstall --formula pezzking/tap/kubedog"));
        assert_eq!(f.has(), ["eagletlabs/tap/kubedog-app", "eagletlabs/tap/kubedog"]);
    }

    #[test]
    fn only_what_comes_from_the_old_tap_moves() {
        // The app that runs is on the new tap already: updated as always, and the program moves.
        let f = Fake::new(&["eagletlabs/tap/kubedog-app", "pezzking/tap/kubedog"]);
        let (state, _, log) = f.press(APP, vec![]);
        assert_eq!(state, BrewState::Moved);
        assert_eq!(log[1..4], ["update", "upgrade --cask kubedog-app", "tap eagletlabs/tap"]);
        assert!(!log.iter().any(|l| l.contains("install --cask")), "{log:?}");
        assert_eq!(f.has(), ["eagletlabs/tap/kubedog-app", "eagletlabs/tap/kubedog"]);
        // All on the new tap, from somebody else's, or not Homebrew's at all: nothing moves. Nor when it can't say.
        for list in [&["eagletlabs/tap/kubedog", "eagletlabs/tap/kubedog-app"][..], &["shop/tap/kubedog"], &["kubedog"], &[]] {
            let f = Fake::new(list);
            let (state, _, log) = f.press(PROGRAM, vec![]);
            assert_eq!((state, &log[1..]), (BrewState::Done, &["update".to_string(), "upgrade kubedog".into()][..]));
        }
        let f = Fake::new(&["pezzking/tap/kubedog"]);
        f.put("fail", &["list --full-name", "update"]);
        let (state, _, log) = f.press(PROGRAM, vec![]);
        assert_eq!((state, log.len()), (BrewState::Done, 3));
        assert!(f.lines("said")[0].contains("couldn't say"));
        f.put("fail", &["list --full-name", "upgrade kubedog"]);
        assert_eq!(f.press(PROGRAM, vec![]).0, BrewState::Failed);
    }

    #[test]
    fn without_the_new_tap_or_its_download_nothing_is_removed() {
        for fail in ["tap eagletlabs/tap", "fetch --cask eagletlabs/tap/kubedog-app", "fetch --formula eagletlabs/tap/kubedog"] {
            let old = ["pezzking/tap/kubedog", "pezzking/tap/kubedog-app"];
            let f = Fake::new(&old);
            f.put("fail", &[fail]);
            let (state, gone, log) = f.press(APP, vec![]);
            assert_eq!((state, gone), (BrewState::Stayed, vec![]));
            assert!(!log.iter().any(|l| l.starts_with("uninstall") || l.starts_with("install")), "{log:?}");
            assert_eq!(log.last().unwrap(), "upgrade --cask kubedog-app");
            assert_eq!(f.has(), old);
            // No network at all: the old tap has nothing either.
            f.put("fail", &[fail, "update", "upgrade --cask kubedog-app"]);
            assert_eq!(f.press(APP, vec![]).0, BrewState::Failed);
            assert_eq!(f.has(), old);
        }
    }

    #[test]
    fn a_kubedog_that_cant_be_removed_stays() {
        let f = Fake::new(&["pezzking/tap/kubedog-app"]);
        f.put("fail", &["uninstall --cask pezzking/tap/kubedog-app"]);
        let (state, gone, log) = f.press(APP, vec![]);
        assert_eq!((state, gone), (BrewState::Kept, vec![]));
        assert!(!log.iter().any(|l| l.starts_with("install")), "{log:?}");
        assert_eq!(f.has(), ["pezzking/tap/kubedog-app"]);
    }

    #[test]
    fn what_is_missing_is_named_and_installed_by_the_next_try() {
        let f = Fake::new(&["pezzking/tap/kubedog", "pezzking/tap/kubedog-app"]);
        f.put("fail", &["install --cask eagletlabs/tap/kubedog-app"]);
        let (state, gone, log) = f.press(APP, vec![]);
        assert_eq!(state, BrewState::Gone);
        assert_eq!(by_hand(&gone), "brew install --cask eagletlabs/tap/kubedog-app");
        // The program wasn't touched: one Kubedog is left.
        assert!(!log.contains(&"uninstall --formula pezzking/tap/kubedog".to_string()));
        assert_eq!(f.has(), ["pezzking/tap/kubedog"]);
        // Still no download: still said.
        f.put("fail", &["fetch --cask eagletlabs/tap/kubedog-app"]);
        let (state, gone, _) = f.press(APP, gone);
        assert_eq!((state, gone.len()), (BrewState::Gone, 1));
        // Then it works, and nothing that is gone is removed again.
        f.put("fail", &[]);
        let (state, none, log) = f.press(APP, gone.clone());
        assert_eq!((state, none), (BrewState::Moved, vec![]));
        assert!(!log.contains(&"uninstall --cask pezzking/tap/kubedog-app".to_string()));
        assert_eq!(f.has(), ["eagletlabs/tap/kubedog-app", "eagletlabs/tap/kubedog"]);
        // Installed by hand meanwhile: an ordinary update.
        assert_eq!(f.press(APP, gone).2, ["list --full-name", "update", "upgrade --cask kubedog-app"]);
    }

    #[test]
    fn closing_kubedog_halfway_still_installs_the_new_one() {
        let f = Fake::new(&["pezzking/tap/kubedog-app"]);
        f.put("hangup", &[]);
        assert_eq!(f.press(APP, vec![]).0, BrewState::Moved);
        assert_eq!(f.has(), ["eagletlabs/tap/kubedog-app"]);
        // One shell asked for both, not Kubedog itself (a shell may become its last command instead of starting it).
        let asked: Vec<Vec<String>> = f.lines("parents").iter().map(|l| l.split(' ').map(String::from).collect()).collect();
        assert!(asked.len() == 2 && asked[0][0] != std::process::id().to_string() && asked[1].contains(&asked[0][0]), "{asked:?}");
    }

    #[test]
    fn the_app_goes_back_to_its_own_folder() {
        let f = Fake::new(&["pezzking/tap/kubedog-app"]);
        let record = f.0.join("Caskroom/kubedog-app/0.29.0");
        std::fs::create_dir_all(&record).unwrap();
        let link = record.join("Kubedog.app");
        std::os::unix::fs::symlink("/Applications/Kubedog.app", &link).unwrap();
        assert_eq!(app_folder(&f.0.join("bin/brew")), None);
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("/home/dev/My Apps/Kubedog.app", &link).unwrap();
        f.put("fail", &["install --cask eagletlabs/tap/kubedog-app --appdir=/home/dev/My Apps"]);
        let (state, gone, log) = f.press(APP, vec![]);
        assert_eq!(state, BrewState::Gone);
        assert_eq!(log.last().unwrap(), "list --full-name");
        assert_eq!(by_hand(&gone), "brew install --cask eagletlabs/tap/kubedog-app --appdir='/home/dev/My Apps'");
        // The record is gone with the app; the next try still knows the folder.
        std::fs::remove_dir_all(f.0.join("Caskroom")).unwrap();
        f.put("fail", &[]);
        assert_eq!(f.press(APP, gone).2.last().unwrap(), "install --cask eagletlabs/tap/kubedog-app --appdir=/home/dev/My Apps");
    }
}
