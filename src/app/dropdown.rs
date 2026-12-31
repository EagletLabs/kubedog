//! Shared styling for menus and the floating lists attached to text fields.
use super::*;

pub(super) fn style(ui: &mut Ui) {
    ui.spacing_mut().item_spacing.y = u(2.0);
    ui.spacing_mut().interact_size.y = u(26.0);
    ui.spacing_mut().button_padding = egui::vec2(u(6.0), u(2.0));
    ui.style_mut().override_font_id = Some(FontId::proportional(z(13.5)));
    let hover = &mut ui.visuals_mut().widgets.hovered;
    hover.weak_bg_fill = BG_HOVER();
    hover.bg_fill = BG_HOVER();
    hover.corner_radius = CornerRadius::same(4);
}

pub(super) fn menu<'a, R>(
    ui: &mut Ui,
    title: impl egui::IntoAtoms<'a>,
    contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    ui.menu_button(title, |ui| {
        style(ui);
        contents(ui)
    })
}

pub(super) fn help(ui: &mut Ui, explanation: &str) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(u(22.0), u(24.0)), Sense::hover());
    let color = if response.hovered() {
        TEXT_DEFAULT()
    } else {
        TEXT_SUBTLE()
    };
    ui.painter()
        .circle_stroke(rect.center(), u(7.5), Stroke::new(1.2, color));
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "i",
        FontId::proportional(z(11.0)),
        color,
    );
    response.on_hover_text(explanation);
}

pub(super) fn heading(ui: &mut Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.add_space(u(6.0));
        ui.label(
            RichText::new(text)
                .size(z(12.0))
                .strong()
                .color(TEXT_SUBTLE()),
        );
    });
}

pub(super) fn field_width(ui: &Ui, field: &egui::Response) -> f32 {
    (field.rect.width() - Frame::popup(ui.style()).total_margin().sum().x).max(u(224.0))
}

/// Floating lists use an Area, so egui's popup checks miss them.
pub(super) fn list_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<u64>(egui::Id::new("dropdown-pass")))
        == Some(ctx.cumulative_pass_nr())
}

pub(super) fn mark_open(ui: &Ui) {
    let pass = ui.ctx().cumulative_pass_nr();
    ui.data_mut(|d| d.insert_temp(egui::Id::new("dropdown-pass"), pass));
}

pub(super) fn list(
    ui: &mut Ui,
    field: &egui::Response,
    id: &str,
    title: &str,
    contents: impl FnOnce(&mut Ui),
) -> egui::Rect {
    mark_open(ui);
    let pos = field.rect.left_bottom() + egui::vec2(0.0, ui.spacing().menu_spacing);
    egui::Area::new(field.id.with(id))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ui.ctx(), |ui| {
            let frame = Frame::popup(ui.style());
            let inner = field_width(ui, field);
            frame.show(ui, |ui| {
                style(ui);
                ui.set_width(inner);
                heading(ui, title);
                contents(ui);
            });
        })
        .response
        .rect
}

pub(super) enum End<'a> {
    Plain,
    Note(&'a str),
    Remove(&'a str),
}

/// Return the row click and the optional remove click separately.
pub(super) fn row(ui: &mut Ui, label: &str, end: End<'_>) -> (bool, bool) {
    let (row, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
        Sense::click(),
    );
    let p = ui.painter();
    let pad = u(6.0);
    let mut right = row.right() - pad;
    let mut remove = None;
    if let End::Remove(tip) = end {
        let spot = egui::Rect::from_min_max(egui::pos2(row.right() - u(24.0), row.top()), row.max);
        remove = Some(
            ui.interact(spot, resp.id.with("remove"), Sense::click())
                .on_hover_text(tip),
        );
        right = spot.left();
    }
    if resp.hovered() || remove.as_ref().is_some_and(|x| x.hovered()) {
        p.rect_filled(row, CornerRadius::same(4), BG_HOVER());
    }
    if let Some(x) = &remove {
        let c = x.rect.center();
        if x.hovered() {
            p.circle_filled(c, u(8.0), BG_SELECTED());
        }
        let stroke = Stroke::new(
            1.4,
            if x.hovered() {
                TEXT_DEFAULT()
            } else {
                TEXT_SUBTLE()
            },
        );
        for dy in [-1.0, 1.0] {
            let d = egui::vec2(1.0, dy) * u(3.2);
            p.line_segment([c - d, c + d], stroke);
        }
    }
    if let End::Note(note) = end {
        if !note.is_empty() {
            let rect = p.text(
                egui::pos2(right, row.center().y),
                egui::Align2::RIGHT_CENTER,
                note,
                FontId::proportional(z(11.5)),
                TEXT_SUBTLE(),
            );
            right = rect.left() - pad;
        }
    }
    let shown = fit(ui, label, (right - row.left() - pad).max(0.0), z(13.5));
    p.text(
        row.left_center() + egui::vec2(pad, 0.0),
        egui::Align2::LEFT_CENTER,
        &shown,
        FontId::proportional(z(13.5)),
        TEXT_DEFAULT(),
    );
    let clicked = resp.clicked();
    if shown != label {
        resp.on_hover_text(label);
    }
    (clicked, remove.is_some_and(|x| x.clicked()))
}
