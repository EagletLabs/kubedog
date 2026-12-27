//! The last filters typed in the Filter box at the top: kept on this computer, offered under the box, each with a small x.

use super::*;

/// How many are kept.
pub(super) const KEPT: usize = 10;

/// Puts a filter that was used at the front. Returns whether the list changed.
pub(super) fn remember(list: &mut Vec<String>, text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || list.first().map(String::as_str) == Some(t) {
        return false;
    }
    list.retain(|x| x != t);
    list.insert(0, t.to_string());
    list.truncate(KEPT);
    true
}

/// Takes one out. Returns whether it was there.
pub(super) fn forget(list: &mut Vec<String>, text: &str) -> bool {
    let n = list.len();
    list.retain(|x| x != text);
    list.len() != n
}

/// The ones to offer for what's typed: all when nothing is typed, otherwise those that hold it, never the very same.
pub(super) fn offered<'a>(list: &'a [String], typed: &str) -> Vec<&'a str> {
    let t = typed.trim().to_lowercase();
    list.iter().map(String::as_str).filter(|x| t.is_empty() || (x.to_lowercase().contains(&t) && x.to_lowercase() != t)).take(KEPT).collect()
}

/// What was read from the settings: text only, no empty or double ones, at most ten.
pub(super) fn cleaned(list: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for x in list {
        let t = x.trim();
        if !t.is_empty() && !out.iter().any(|o| o == t) {
            out.push(t.to_string());
        }
    }
    out.truncate(KEPT);
    out
}

impl KubedogApp {
    /// Under the Filter box: the last filters, while the box is in use. A click takes one, its x forgets it. Not
    /// while keys and values for chips are offered there (`offering`).
    pub(super) fn filter_history(&mut self, ui: &mut Ui, r: &egui::Response, offering: bool) {
        let open_id = r.id.with("history-open");
        let rect_id = r.id.with("history-rect");
        let mut open = ui.data(|d| d.get_temp::<bool>(open_id)).unwrap_or(false);
        let last: Option<egui::Rect> = ui.data(|d| d.get_temp(rect_id));
        let mouse = ui.input(|i| i.pointer.interact_pos());
        let in_list = open && mouse.zip(last).is_some_and(|(m, l)| l.contains(m));
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        // A filter counts as used when the person leaves the box with it (Enter, or a click somewhere else).
        if r.lost_focus() && !in_list && remember(&mut self.prefs.filters, &self.search) {
            self.save();
        }
        // Every click in the box, and every time it gets the keyboard, shows all of them, whatever is in the box;
        // typing then narrows the list.
        let all_id = r.id.with("history-all");
        let mut all = ui.data(|d| d.get_temp::<bool>(all_id)).unwrap_or(false);
        if r.gained_focus() || r.clicked() {
            open = true;
            all = true;
        }
        if r.changed() {
            open = true;
            all = false;
        }
        if enter || ui.input(|i| i.key_pressed(Key::Escape)) {
            open = false;
        }
        // A click outside the box and the list closes it.
        if open && ui.input(|i| i.pointer.any_pressed()) && !in_list && !mouse.is_some_and(|m| r.rect.contains(m)) {
            open = false;
        }
        let shot = self.screenshot.is_some() && std::env::var("KUBEDOG_SHOT_FILTERHISTORY").is_ok();
        let list: Vec<String> = if shot {
            open = true;
            ["web", "namespace:shop", "status:running", "name:worker", "label:app=web", "restarts:>3"].map(String::from).to_vec()
        } else { offered(&self.prefs.filters, if all { "" } else { &self.search }).into_iter().map(String::from).collect() };
        let mut rect = None;
        if open && !list.is_empty() && !offering {
            let (mut take, mut drop): (Option<String>, Option<String>) = (None, None);
            rect = Some(dropdown::list(ui, r, "history", "Recent filters", |ui| {
                for t in &list {
                    let (clicked, remove) = dropdown::row(ui, t, dropdown::End::Remove("Forget this filter"));
                    if remove {
                        drop = Some(t.clone());
                    } else if clicked {
                        take = Some(t.clone());
                    }
                }
            }));
            if let Some(t) = drop {
                if forget(&mut self.prefs.filters, &t) {
                    self.save();
                }
                // Stay in the box, so the list stays open for the next one.
                r.request_focus();
            }
            if let Some(t) = take {
                self.search = t;
                if remember(&mut self.prefs.filters, &self.search) {
                    self.save();
                }
                open = false;
            }
        }
        ui.data_mut(|d| {
            d.insert_temp(open_id, open);
            d.insert_temp(all_id, all);
            match rect {
                Some(x) => {
                    d.insert_temp(rect_id, x);
                }
                None => d.remove::<egui::Rect>(rect_id),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(l: &[&str]) -> Vec<String> {
        l.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn the_last_ten_filters() {
        let mut l = vec![];
        // Nothing typed is nothing to keep; spaces around are dropped.
        assert!(!remember(&mut l, "") && !remember(&mut l, "   "));
        assert!(remember(&mut l, " web ") && l == s(&["web"]));
        // The same again changes nothing; an older one moves to the front without doubling.
        assert!(!remember(&mut l, "web"));
        assert!(remember(&mut l, "db") && remember(&mut l, "web") && l == s(&["web", "db"]));
        // The eleventh pushes the oldest out.
        for i in 0..KEPT {
            remember(&mut l, &format!("f{i}"));
        }
        assert_eq!(l.len(), KEPT);
        assert!(l[0] == "f9" && !l.contains(&"web".to_string()) && !l.contains(&"db".to_string()));
        // Forgetting one, and one that isn't there.
        assert!(forget(&mut l, "f3") && !forget(&mut l, "f3") && l.len() == KEPT - 1);
    }

    #[test]
    fn which_are_offered() {
        let l = s(&["web-1", "Cart", "db", "web"]);
        assert_eq!(offered(&l, ""), vec!["web-1", "Cart", "db", "web"]);
        // Those that hold what's typed, whatever the capitals, but not the very same.
        assert_eq!(offered(&l, "WEB"), vec!["web-1"]);
        assert_eq!(offered(&l, "car"), vec!["Cart"]);
        assert!(offered(&l, "nothing").is_empty());
    }

    #[test]
    fn read_from_the_settings() {
        let many: Vec<String> = (0..15).map(|i| format!("f{i}")).collect();
        assert_eq!(cleaned(many).len(), KEPT);
        assert_eq!(cleaned(s(&["a", " a ", "", "b"])), s(&["a", "b"]));
    }
}
