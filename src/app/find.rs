//! Find is local to one pane. Only text explicitly drawn by that pane is visited.
//! No search strings enter the resource filter, its history, or preferences.
use super::*;
use regex::{Regex, RegexBuilder};
use std::cell::RefCell;

#[derive(Default)]
pub(super) struct Find {
    pub open: bool,
    pub focus: bool,
    pub text: String,
    pub scope: String,
    field: Option<egui::Id>,
    previous: Option<egui::Id>,
    case: bool,
    pattern: bool,
    compiled: Option<Regex>,
    error: bool,
    count: usize,
    at: usize,
    jump: bool,
    ticks: Vec<f32>,
}

fn compile(text: &str, case: bool, pattern: bool) -> Result<Regex, regex::Error> {
    let s = if pattern {
        text.to_owned()
    } else {
        regex::escape(text)
    };
    RegexBuilder::new(&s)
        .case_insensitive(!case)
        .size_limit(1024 * 1024)
        .build()
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Highlight {
    #[default]
    Gold,
    Blue,
    Green,
    Pink,
    Outline,
    Underline,
}

impl Highlight {
    fn color(self) -> Color32 {
        match self {
            Self::Gold => Color32::from_rgb(248, 191, 32),
            Self::Blue => Color32::from_rgb(53, 155, 255),
            Self::Green => Color32::from_rgb(29, 195, 122),
            Self::Pink => Color32::from_rgb(241, 97, 178),
            Self::Outline => Color32::from_rgb(244, 65, 72),
            Self::Underline => Color32::from_rgb(146, 104, 255),
        }
    }

    fn selected(ui: &Ui) -> Self {
        ui.data(|d| {
            d.get_temp(egui::Id::new("find-highlight"))
                .unwrap_or_default()
        })
    }

    fn menu(ui: &mut Ui) {
        let current = Self::selected(ui);
        dropdown::heading(ui, "Highlight");
        for (style, name) in [
            (Self::Gold, "Gold"),
            (Self::Blue, "Blue"),
            (Self::Green, "Green"),
            (Self::Pink, "Pink"),
            (Self::Outline, "Red outline"),
            (Self::Underline, "Purple underline"),
        ] {
            ui.horizontal(|ui| {
                ui.colored_label(style.color(), "●");
                if ui.selectable_label(current == style, name).clicked() {
                    ui.data_mut(|d| d.insert_temp(egui::Id::new("find-highlight"), style));
                    ui.close();
                }
            });
        }
    }

    fn paint(self, ui: &Ui, rect: egui::Rect, current: bool) {
        let color = self.color();
        let stroke = Stroke::new(if current { 3.0 } else { 2.0 }, color);
        match self {
            Self::Outline => {
                if current {
                    ui.painter()
                        .rect_filled(rect, 2.0, color.linear_multiply(0.24));
                }
                ui.painter()
                    .rect_stroke(rect.expand(2.0), 3.0, stroke, egui::StrokeKind::Inside);
            }
            Self::Underline => {
                if current {
                    ui.painter()
                        .rect_filled(rect, 1.0, color.linear_multiply(0.24));
                }
                ui.painter().hline(rect.x_range(), rect.bottom(), stroke);
            }
            _ => {
                ui.painter().rect_filled(
                    rect,
                    2.0,
                    color.linear_multiply(if current { 0.52 } else { 0.27 }),
                );
                if current {
                    ui.painter()
                        .rect_stroke(rect, 2.0, Stroke::new(2.0, color), egui::StrokeKind::Inside);
                }
            }
        }
    }
}

struct Pass {
    highlight: Highlight,
    regex: Regex,
    at: usize,
    jump: bool,
    y: Vec<f32>,
}
thread_local! {static PASSES: RefCell<Vec<Pass>> = const {RefCell::new(Vec::new())};}
pub(super) fn active() -> bool {
    PASSES.with(|p| !p.borrow().is_empty())
}
pub(super) fn matches(text: &str) -> bool {
    PASSES.with(|p| p.borrow().last().is_some_and(|p| p.regex.is_match(text)))
}

pub(super) fn first_match(text: &str) -> Option<usize> {
    PASSES.with(|p| p.borrow().last()?.regex.find(text).map(|m| m.start()))
}

impl Find {
    pub fn show(&mut self) {
        self.open = true;
        self.focus = true;
    }
    fn dismiss(&mut self, ctx: &egui::Context) {
        if let Some(id) = self.field {
            ctx.memory_mut(|m| m.surrender_focus(id));
        }
        if let Some(id) = self.previous.filter(|id| ctx.read_response(*id).is_some()) {
            ctx.memory_mut(|m| m.request_focus(id));
        }
        *self = Self::default();
    }
    fn step(&mut self, next: bool) {
        if self.count > 0 {
            self.at = if next {
                (self.at + 1) % self.count
            } else {
                (self.at + self.count - 1) % self.count
            };
            self.jump = true;
        }
    }
    pub fn keys(&mut self, ctx: &egui::Context) -> bool {
        if !self.open {
            return false;
        }
        let typing_elsewhere = ctx.memory(|m| m.focused().is_some() && m.focused() != self.field);
        let mut closed = false;
        ctx.input_mut(|i| {
            if i.consume_key(egui::Modifiers::NONE, Key::Escape) {
                closed = true;
            } else if i.consume_key(egui::Modifiers::SHIFT, Key::F3)
                || !typing_elsewhere && i.consume_key(egui::Modifiers::SHIFT, Key::Enter)
            {
                self.step(false)
            } else if i.consume_key(egui::Modifiers::NONE, Key::F3)
                || !typing_elsewhere && i.consume_key(egui::Modifiers::NONE, Key::Enter)
            {
                self.step(true)
            }
        });
        if closed {
            self.dismiss(ctx);
        }
        closed
    }
    pub fn begin(&mut self, ui: &mut Ui, title: &str) -> bool {
        let inline = title == "Find" && ui.layout().main_dir.is_horizontal();
        if !self.open && !inline {
            return false;
        }
        let mut close = false;
        let layout = Layout::left_to_right(Align::Center).with_main_wrap(!inline);
        let height = if inline {
            ui.available_height()
        } else {
            ui.spacing().interact_size.y
        };
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), height), layout, |ui| {
            let width = ui.available_width();
            let compact = inline && width < u(890.0);
            let narrow = inline && width < u(760.0);
            if inline {
                ui.spacing_mut().item_spacing.x = u(4.0);
            } else {
                ui.label(RichText::new(title).color(TEXT_MUTED()).size(z(12.0)));
            }
            let controls = self.open || self.focus || !self.text.is_empty();
            let reserve = if narrow {
                48.0
            } else if compact {
                285.0
            } else {
                340.0
            };
            if inline {
                // Leave room for the controls even when idle so typing never moves the field.
                let gap = (width - u(reserve + 120.0)).clamp(0.0, u(48.0));
                let spacing = ui.spacing().item_spacing.x;
                if gap > spacing + 4.0 {
                    drag_area(ui, gap - spacing, height);
                }
            }
            let field_width = (ui.available_width() - u(if inline { reserve } else { 0.0 }))
                .clamp(24.0, u(220.0));
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.text)
                    .id_salt(("find", title))
                    .hint_text("Find…")
                    .desired_width(field_width)
                    .char_limit(1024),
            );
            let focused = ui.memory(|m| m.has_focus(r.id)) || r.clicked();
            if inline && !controls && !focused && !r.changed() {
                drag_area(ui, ui.available_width(), height);
                return;
            }
            // Find terms can contain a revealed value. Do not retain undo history on the widget.
            if let Some(mut history) = egui::TextEdit::load_state(ui.ctx(), r.id) {
                history.clear_undoer();
                history.store(ui.ctx(), r.id);
            }
            if inline
                && !self.focus
                && !focused
                && self.text.is_empty()
                && !ui.rect_contains_pointer(ui.max_rect())
                && !egui::Popup::is_any_open(ui.ctx())
            {
                *self = Self::default();
                drag_area(ui, ui.available_width(), height);
                return;
            }
            if self.field.is_none() {
                self.previous = ui.memory(|m| m.focused()).filter(|id| *id != r.id);
            }
            self.field = Some(r.id);
            if self.focus {
                r.request_focus();
                self.focus = false;
            }
            if inline && !controls {
                self.open = true;
                ui.ctx().request_repaint();
                if !r.changed() {
                    return;
                }
            }
            let case = !narrow
                && ui
                    .selectable_label(self.case, "Aa")
                    .on_hover_text("Match case")
                    .clicked();
            let re = !narrow
                && ui
                    .selectable_label(self.pattern, ".*")
                    .on_hover_text("Regular expression")
                    .clicked();
            self.case ^= case;
            self.pattern ^= re;
            if case
                || re
                || r.changed()
                || (!self.error && self.compiled.is_none() && !self.text.is_empty())
            {
                self.compiled = (!self.text.is_empty())
                    .then(|| compile(&self.text, self.case, self.pattern).ok())
                    .flatten();
                self.error = !self.text.is_empty() && self.compiled.is_none();
                self.at = 0;
                self.count = 0;
                self.jump = true;
                self.ticks.clear();
            }
            if narrow {
                dropdown::menu(ui, "…", |ui| {
                    ui.label(if self.error {
                        "Invalid pattern".into()
                    } else if self.count == 0 {
                        "No matches".into()
                    } else {
                        format!("{} of {}", self.at + 1, self.count)
                    });
                    let case_changed = ui.checkbox(&mut self.case, "Match case").changed();
                    let pattern_changed = ui.checkbox(&mut self.pattern, "Regex").changed();
                    if case_changed || pattern_changed {
                        self.compiled = None;
                        self.error = false;
                    }
                    if ui.button("Previous").clicked() {
                        self.step(false);
                    }
                    if ui.button("Next").clicked() {
                        self.step(true);
                    }
                    close = ui.button("Close").clicked();
                    ui.separator();
                    Highlight::menu(ui);
                });
                return;
            }
            dropdown::menu(ui,
                RichText::new("●").color(Highlight::selected(ui).color()),
                Highlight::menu,
            )
            .response
            .on_hover_text("Highlight style");
            if self.error {
                ui.colored_label(
                    WARNING(),
                    if compact {
                        "Invalid"
                    } else {
                        "Invalid pattern"
                    },
                );
            } else if !self.text.is_empty() {
                ui.label(if self.count == 0 {
                    if compact {
                        "0".into()
                    } else {
                        "No matches".into()
                    }
                } else {
                    if compact {
                        format!("{}/{}", self.at + 1, self.count)
                    } else {
                        format!("{} of {}", self.at + 1, self.count)
                    }
                });
            }
            ui.add_enabled_ui(self.count > 0, |ui| {
                if ui
                    .small_button("↑")
                    .on_hover_text("Previous · Shift+Enter")
                    .clicked()
                {
                    self.step(false)
                }
                if ui.small_button("↓").on_hover_text("Next · Enter").clicked() {
                    self.step(true)
                }
            });
            close = ui.small_button("×").on_hover_text("Close · Esc").clicked();
            if inline {
                drag_area(ui, ui.available_width(), height);
            }
        });
        if close {
            self.dismiss(ui.ctx());
            return false;
        }
        let Some(regex) = self.compiled.clone() else {
            return false;
        };
        self.ticks.clear();
        PASSES.with(|p| {
            p.borrow_mut().push(Pass {
                highlight: Highlight::selected(ui),
                regex,
                at: self.at,
                jump: self.jump,
                y: std::mem::take(&mut self.ticks),
            })
        });
        true
    }
    pub fn end(&mut self, ui: &Ui, area: egui::Rect) {
        let pass = PASSES.with(|p| p.borrow_mut().pop().unwrap());
        self.ticks = pass.y;
        let n = self.ticks.len();
        self.jump = n == 0;
        if self.count != n {
            self.count = n;
            if self.at >= n {
                self.at = 0;
                self.jump = n > 0;
            }
            ui.ctx().request_repaint();
        }
        if n > 1 {
            let lo = self.ticks.iter().copied().fold(area.top(), f32::min);
            let hi = self.ticks.iter().copied().fold(area.bottom(), f32::max);
            let mut last = -10.0;
            for (i, &y) in self
                .ticks
                .iter()
                .enumerate()
                .chain(std::iter::once((self.at, &self.ticks[self.at])))
            {
                let y = area.top() + area.height() * (y - lo) / (hi - lo).max(1.0);
                if (y - last).abs() < 2.0 && i != self.at {
                    continue;
                }
                last = y;
                ui.painter().hline(
                    area.right() - u(6.0)..=area.right(),
                    y,
                    Stroke::new(
                        if i == self.at { 3.0 } else { 1.5 },
                        if i == self.at {
                            PRIMARY_TEXT()
                        } else {
                            WARNING()
                        },
                    ),
                );
            }
        }
    }
}

// Convert the regex's byte offsets to egui's character offsets in a single pass.
pub(super) fn mark(ui: &Ui, pos: egui::Pos2, g: &egui::Galley) {
    PASSES.with(|p| {
        let mut passes = p.borrow_mut();
        let Some(pass) = passes.last_mut() else {
            return;
        };
        let text = g.text();
        let mut row = 0;
        let mut base = 0;
        let (mut byte, mut chars) = (0, 0);
        for m in pass.regex.find_iter(text).filter(|m| !m.is_empty()) {
            chars += text[byte..m.start()].chars().count();
            let start = chars;
            chars += m.as_str().chars().count();
            byte = m.end();
            let current = pass.y.len() == pass.at;
            // Walk forward through wrapped rows once even for a document with many hits.
            let mut first = true;
            while let Some(line) = g.rows.get(row) {
                let end = base + line.glyphs.len();
                let next = end + usize::from(line.ends_with_newline);
                if start < next && chars > base {
                    let x = |n: usize| {
                        line.glyphs
                            .get(n.saturating_sub(base))
                            .map_or(line.size.x, |g| g.pos.x)
                    };
                    let left = x(start);
                    let rect = egui::Rect::from_min_size(
                        pos + line.pos.to_vec2() + egui::vec2(left, 0.0),
                        egui::vec2((x(chars) - left).max(2.0), line.size.y),
                    );
                    if first {
                        pass.y.push(rect.center().y);
                        if current && pass.jump {
                            ui.scroll_to_rect(rect.expand(5.0), Some(Align::Center));
                        }
                        first = false;
                    }
                    if ui.is_rect_visible(rect) {
                        pass.highlight.paint(ui, rect, current);
                    }
                }
                if chars <= next {
                    break;
                }
                base = next;
                row += 1;
            }
        }
    });
}

pub(super) trait SearchUi {
    fn find_add(&mut self, label: egui::Label) -> egui::Response;
    fn find_label(&mut self, text: impl Into<egui::WidgetText>) -> egui::Response;
}
impl SearchUi for Ui {
    fn find_add(&mut self, label: egui::Label) -> egui::Response {
        if !active() || !matches(label.text()) {
            return self.add(label);
        }
        let (pos, g, r) = label.layout_in_ui(self);
        mark(self, pos, &g);
        if self.is_rect_visible(r.rect) {
            // layout_in_ui gives selectable labels drag sense, but skips Label's
            // selection and copy handler. Keep it when painting over Find marks.
            if r.sense.senses_drag() {
                egui::text_selection::LabelSelectionState::label_text_selection(
                    self, &r, pos, g, TEXT_DEFAULT(), Stroke::NONE,
                );
            } else {
                self.painter().galley(pos, g, TEXT_DEFAULT());
            }
        }
        r
    }
    fn find_label(&mut self, text: impl Into<egui::WidgetText>) -> egui::Response {
        self.find_add(egui::Label::new(text))
    }
}

impl KubedogApp {
    fn log_page(&self) -> bool {
        if self.selected.is_some() {
            self.tab == Tab::Logs
        } else {
            self.split_shown()
                && self
                    .split
                    .as_ref()
                    .is_some_and(|s| s.kind == split::SplitKind::Logs)
        }
    }
    pub(super) fn find_scope(&self) -> String {
        if !self.connected {
            return format!("start:{}", self.start_settings);
        }
        if let Some(s) = &self.selected {
            return format!(
                "{}:{:?}:{}",
                s.key(),
                self.tab,
                if self.tab == Tab::Files {
                    self.pod.files.find_path()
                } else {
                    ""
                }
            );
        }
        format!(
            "{:?}:{}:{:?}",
            self.view,
            self.split_shown(),
            self.sub_page()
        )
    }
    pub(super) fn start_find(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() || self.palette.is_some() {
            return;
        }
        if egui::Popup::is_any_open(ctx) {
            self.focus_search = true;
            return;
        }
        let chat = self.ai.chat.is_some()
            && !self.ai.hidden
            && self.chat_area.is_some_and(|r| {
                ctx.memory(|m| m.focused())
                    .and_then(|id| ctx.read_response(id))
                    .map(|w| r.contains(w.rect.center()))
                    .unwrap_or_else(|| ctx.pointer_hover_pos().is_some_and(|p| r.contains(p)))
            });
        if chat {
            self.page_find = Default::default();
            self.chat_find.show();
            return;
        }
        self.chat_find = Default::default();
        if self.uses_filter() {
            self.page_find = Default::default();
            self.focus_search = true;
        } else {
            self.page_find.scope = self.find_scope();
            self.page_find.show();
        }
    }
    pub(super) fn find_keys(&mut self, ctx: &egui::Context) {
        self.focus_search = false;
        if self.page_find.open && self.find_scope() != self.page_find.scope {
            self.page_find = Default::default();
        }
        if self.ai.hidden || self.ai.chat.is_none() {
            self.chat_find = Default::default();
        }
        if self.dialog.is_some()
            || self.palette.is_some()
            || self.term.focused && self.term.open
            || self.shell_typing()
            || self.split_typing()
        {
            return;
        }
        if self.screenshot.is_some() && !self.page_find.open {
            if let Ok(q) = std::env::var("KUBEDOG_SHOT_FIND") {
                self.page_find.scope = self.find_scope();
                self.page_find.show();
                self.page_find.text = q;
            }
        }
        if self.log_page() && !self.chat_find.open && ctx.input(|i| i.key_pressed(Key::F3)) {
            self.log_find.ask(!ctx.input(|i| i.modifiers.shift));
        }
        if self.log_page()
            && !self.chat_find.open
            && !self.log_prefs.filter.is_empty()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            self.log_prefs.filter.clear();
            self.log_find.none();
        }
        self.page_find.keys(ctx);
        self.chat_find.keys(ctx);
    }
    fn uses_filter(&self) -> bool {
        if !self.connected {
            !self.start_settings
        } else if self.log_page() {
            true
        } else if self.selected.is_some() {
            self.tab == Tab::Environment
                || (self.tab == Tab::Files && self.pod.files.find_path().is_empty())
        } else {
            self.sub_page().is_none()
                && matches!(
                    self.view,
                    View::Resource(_)
                        | View::Custom(_)
                        | View::Helm
                        | View::Hive
                        | View::ServiceMap
                        | View::Access
                        | View::Shells
                )
        }
    }
    pub(super) fn shows_find(&self) -> bool {
        self.page_find.open || !self.uses_filter()
    }
    pub(super) fn inline_find(&mut self, ui: &mut Ui) {
        if self.shows_find() && !active() {
            let was_open = self.page_find.open;
            self.page_find.begin(ui, "Find");
            if !was_open && self.page_find.open {
                self.page_find.scope = self.find_scope();
                self.chat_find = Default::default();
            }
        }
    }

    pub(super) fn select_found_section(&mut self, name: &'static str) {
        self.settings_section = name;
        self.page_find.at = 0;
        self.page_find.jump = true;
    }
}

pub(super) fn section_matches(name: &str) -> bool {
    if !active() {
        return false;
    }
    let terms = match name {
        "General" => "theme colour font size refresh performance air-gapped updates language",
        "Clusters" => "kubeconfig namespace context cloud login lock permissions",
        "Sidebar" => "menu groups sections navigation favourites",
        "Logs" => "lines font size wrap timestamps follow colour",
        "About" => "version updates license licence",
        "Superpowers" => "operators integrations monitoring sort name kind category elasticsearch eck operator namespace licence license discovery elastic-licensing test connection rancher url server username password access token grafana aqua certificate authorities helpers image tools dns proxmox shell windows wsl powershell",
        "AI" => "agent model provider reporting channels",
        "Terminal" => "shell path command",
        "Doctor" => "diagnostics health",
        "Shortcuts" => "keyboard keys",
        _ => "",
    };
    let integration = name == "Superpowers"
        && (powers::OPS
            .iter()
            .any(|op| matches(op.label) || matches(op.images))
            || powers::OWN.iter().any(|o| matches(o.1)));
    matches(name) || matches(terms) || integration
}

pub(super) fn shortcut(input: &egui::InputState, terminal: bool) -> bool {
    input.events.iter().any(|e|matches!(e,egui::Event::Key{key:Key::F,pressed:true,modifiers,..}
        if if terminal && !cfg!(target_os="macos"){modifiers.ctrl && modifiers.shift}else{modifiers.command}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn idle_find_leaves_the_keyboard_and_navigation_alone() {
        let ctx = egui::Context::default();
        let mut f = Find::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.horizontal(|ui| {
                assert!(!f.begin(ui, "Find"));
                assert!(!f.open && !active());
                assert!(ui.memory(|m| m.focused().is_none()));
            });
        });
        output.textures_delta.clear();
    }

    #[test]
    fn copy_part_of_a_revealed_value_with_find_active() {
        let ctx = egui::Context::default();
        let mut find = Find { open: true, focus: true, text: "beta".into(), ..Default::default() };
        let mut frame = |events| {
            let mut rect = egui::Rect::NOTHING;
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let area = ui.max_rect();
                    assert!(find.begin(ui, "Find"));
                    let label = egui::Label::new(RichText::new("one-beta-two").monospace())
                        .wrap().sense(Sense::click());
                    let value = ui.find_add(label);
                    assert!(!value.clicked(), "dragging should not hide the value");
                    rect = value.rect;
                    find.end(ui, area);
                });
            });
            out.textures_delta.clear();
            (rect, out.platform_output.commands)
        };
        let (rect, _) = frame(vec![]);
        let at = |i: f32| egui::pos2(rect.left() + rect.width() * i / 12.0, rect.center().y);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default(),
        };
        frame(vec![egui::Event::PointerMoved(at(4.0)), button(at(4.0), true)]);
        frame(vec![egui::Event::PointerMoved(at(9.0))]);
        frame(vec![button(at(9.0), false)]);
        let (_, commands) = frame(vec![egui::Event::Copy]);
        assert!(commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(t) if t == "beta-")), "{commands:?}");
        assert_eq!(find.text, "beta");
        assert_eq!(find.count, 1);
    }

    #[test]
    fn plain_text_and_regex_are_different() {
        assert!(!compile("a.b", false, false).unwrap().is_match("AxB"));
        assert!(compile("a.b", false, true).unwrap().is_match("AxB"));
        assert!(!compile("a.b", true, true).unwrap().is_match("AxB"));
        assert!(compile("[", false, true).is_err());
    }
    #[test]
    fn wrap_and_clear_when_leaving_a_secret() {
        let ctx = egui::Context::default();
        let mut app = KubedogApp::new(ctx.clone(), Some("none".into()));
        app.connected = true;
        app.selected = Some(Selected {
            ctx: "a".into(),
            kind: Kind::Secrets,
            name: "sample".into(),
            ns: "shop".into(),
        });
        app.start_find(&ctx);
        assert!(app.page_find.open);
        app.page_find.text = "sample".into();
        app.page_find.count = 3;
        app.page_find.step(false);
        assert_eq!(app.page_find.at, 2);
        app.page_find.step(true);
        assert_eq!(app.page_find.at, 0);
        app.selected = None;
        app.find_keys(&ctx);
        assert!(!app.page_find.open && app.page_find.text.is_empty());
        assert!(app.search.is_empty());
    }
    #[test]
    fn find_is_pane_local_and_counts_unicode_matches() {
        let ctx = egui::Context::default();
        let mut f = Find {
            open: true,
            text: "Ä".to_string(),
            ..Default::default()
        };
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let rect = ui.max_rect();
            assert!(f.begin(ui, "Find"));
            ui.find_label("xä\n🍎Ä");
            f.end(ui, rect);
            assert!(!active());
            assert_eq!(f.count, 2);
        });
        output.textures_delta.clear();
    }
}
