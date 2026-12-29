//! The optional GitHub star in the shared navigation bar.
use super::*;
use std::process::{Command, Stdio};

#[derive(Default, Clone, Copy, PartialEq)]
pub(super) enum State {
    #[default]
    Initial,
    Checking,
    Ready,
    Sending,
    Thanked(Instant),
    Browser,
}

fn request(clicked: bool) -> bool {
    let Some(path) = kube::find_program("gh").filter(|p| p.is_absolute()) else {
        return false;
    };
    run_gh(Command::new(path), clicked)
}

fn run_gh(mut cmd: Command, clicked: bool) -> bool {
    kube::quiet(&mut cmd);
    // Use the CLI's signed-in account, never an inherited CI token.
    cmd.env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .args([
            "api",
            "--hostname",
            "github.com",
            "--silent",
            "--method",
            if clicked { "PUT" } else { "GET" },
            "user/starred/EagletLabs/kubedog",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if start.elapsed() < Duration::from_secs(8) => {
                std::thread::sleep(Duration::from_millis(50))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

impl KubedogApp {
    pub(super) fn github_star_result(&mut self, clicked: bool, success: bool) {
        if success {
            self.prefs.github_prompt_hidden = true;
            self.github_star = if clicked {
                State::Thanked(Instant::now())
            } else {
                State::Ready
            };
            self.save();
        } else if clicked && !self.airgapped() && self.screenshot.is_none() && !self.demo {
            self.github_star = State::Browser;
            self.egui_ctx.open_url(egui::OpenUrl::new_tab(
                "https://github.com/EagletLabs/kubedog",
            ));
        } else {
            self.github_star = State::Ready;
        }
    }

    pub(super) fn github_star_button(&mut self, ui: &mut Ui) {
        if self.airgapped() {
            return;
        }
        let preview = self.screenshot.is_some() || self.demo;
        let label = match self.github_star {
            State::Thanked(at) if at.elapsed() < Duration::from_secs(2) => {
                ui.ctx()
                    .request_repaint_after(Duration::from_secs(2).saturating_sub(at.elapsed()));
                "★  Starred on GitHub"
            }
            _ if self.prefs.github_prompt_hidden => return,
            State::Initial if !preview && self.prefs.update_check => {
                self.github_star = State::Checking;
                self.spawn(|_| Msg::GithubStar {
                    clicked: false,
                    success: request(false),
                });
                return;
            }
            State::Checking | State::Browser => return,
            State::Sending => "★  Starring…",
            _ => "★  Star us on GitHub",
        };
        let gold = WARNING();
        let star = egui::Button::new(RichText::new(label).size(z(13.0)).color(gold))
            .min_size(egui::vec2(u(154.0), u(28.0)))
            .corner_radius(CornerRadius::same(18))
            .fill(gold.gamma_multiply(0.08))
            .stroke(Stroke::new(1.0, gold.gamma_multiply(0.45)));
        let response = ui.add(star);
        if !preview && matches!(self.github_star, State::Initial | State::Ready)
            && response.on_hover_text("Star EagletLabs/kubedog with your GitHub CLI account, or open GitHub in your browser").clicked()
        {
            self.github_star = State::Sending;
            self.spawn(|_| Msg::GithubStar { clicked: true, success: request(true) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn only_a_click_can_write() {
        for (clicked, method) in [(false, "GET"), (true, "PUT")] {
            let mut fake = Command::new("/bin/sh");
            fake.env("GH_TOKEN", "test").env("GITHUB_TOKEN", "test")
                .args(["-c", r#"test -z "$GH_TOKEN$GITHUB_TOKEN" && test "$GH_PROMPT_DISABLED" = 1 &&
                    test "$*" = "api --hostname github.com --silent --method $0 user/starred/EagletLabs/kubedog""#, method]);
            assert!(run_gh(fake, clicked));
        }
        let mut failed = Command::new("/bin/sh");
        failed.args(["-c", "exit 1"]);
        assert!(!run_gh(failed, true));
    }

    #[test]
    fn fallback_only_opens_after_a_click_outside_airgap() {
        let ctx = egui::Context::default();
        let mut app = KubedogApp::new(ctx.clone(), Some("none".into()));
        app.screenshot = None;
        app.demo = false;
        for (gap, clicked, opens) in [
            (true, true, false),
            (false, false, false),
            (false, true, true),
        ] {
            app.prefs.airgapped = gap;
            if !gap && app.airgapped() {
                continue; // installation forces offline mode
            }
            let mut out = ctx.run_ui(Default::default(), |_| {
                app.github_star_result(clicked, false)
            });
            out.textures_delta.clear();
            assert_eq!(out.platform_output.commands.iter().any(|c| matches!(c,
                egui::OutputCommand::OpenUrl(url) if url.url == "https://github.com/EagletLabs/kubedog"
            )), opens);
            assert!(!app.prefs.github_prompt_hidden);
        }
    }

    #[test]
    fn only_confirmed_stars_are_remembered() {
        let mut app = KubedogApp::new(egui::Context::default(), Some("none".into()));
        app.github_star_result(false, false);
        assert!(app.github_star == State::Ready && !app.prefs.github_prompt_hidden);
        app.github_star_result(true, false);
        assert!(!app.prefs.github_prompt_hidden);
        app.github_star_result(false, true);
        assert!(app.prefs.github_prompt_hidden && app.github_star == State::Ready);
        app.github_star_result(true, true);
        assert!(matches!(app.github_star, State::Thanked(_)));
    }
}
