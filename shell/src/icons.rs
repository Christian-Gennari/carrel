//! Carrel's own icons: one thin line, round ends, drawn on a 24-unit square.
//!
//! They are paths, not a font and not files, so they follow the ink of the row
//! they stand in on every theme and stay sharp at every scale. An icon helps
//! the eye find a row; the word beside it says what the row does.

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use gtk::cairo::{Context, LineCap, LineJoin};
use gtk::prelude::*;

/// The width of every line, in the 24-unit square.
const STROKE: f64 = 1.6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Back,
    Forward,
    Document,
    Folder,
    NewDocument,
    Writing,
    Quote,
    Rename,
    History,
    Export,
    Focus,
    Sync,
    Theme,
    Font,
    Settings,
    Keyboard,
    Trash,
    Larger,
    Smaller,
    BottomLine,
    Goal,
    Typewriter,
    Wifi,
    Link,
    Update,
    Power,
    Restart,
    Sleep,
}

/// A still drawing of `icon`, `size` pixels square, in the widget's own text
/// colour. It is decoration for a screen reader: the word says the same.
pub fn icon(icon: Icon, size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(size);
    area.set_content_height(size);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.set_can_focus(false);
    area.set_can_target(false);
    area.set_accessible_role(gtk::AccessibleRole::Presentation);
    area.add_css_class("icon");
    area.set_draw_func(move |area, context, width, height| {
        let color = area.color();
        context.set_source_rgba(
            f64::from(color.red()),
            f64::from(color.green()),
            f64::from(color.blue()),
            f64::from(color.alpha()),
        );
        let scale = f64::from(width.min(height)) / 24.0;
        context.scale(scale, scale);
        context.set_line_width(STROKE);
        context.set_line_cap(LineCap::Round);
        context.set_line_join(LineJoin::Round);
        draw(icon, context);
    });
    area
}

/// Straight lines through `points`, left open.
fn line(context: &Context, points: &[(f64, f64)]) {
    for (index, (x, y)) in points.iter().enumerate() {
        if index == 0 {
            context.move_to(*x, *y);
        } else {
            context.line_to(*x, *y);
        }
    }
    let _ = context.stroke();
}

fn shape(context: &Context, points: &[(f64, f64)]) {
    for (index, (x, y)) in points.iter().enumerate() {
        if index == 0 {
            context.move_to(*x, *y);
        } else {
            context.line_to(*x, *y);
        }
    }
    context.close_path();
    let _ = context.stroke();
}

fn arc(context: &Context, x: f64, y: f64, radius: f64, from: f64, to: f64) {
    context.new_path();
    context.arc(x, y, radius, from, to);
    let _ = context.stroke();
}

fn round_box(context: &Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    context.new_path();
    context.arc(x + width - radius, y + radius, radius, -FRAC_PI_2, 0.0);
    context.arc(
        x + width - radius,
        y + height - radius,
        radius,
        0.0,
        FRAC_PI_2,
    );
    context.arc(x + radius, y + height - radius, radius, FRAC_PI_2, PI);
    context.arc(x + radius, y + radius, radius, PI, PI + FRAC_PI_2);
    context.close_path();
    let _ = context.stroke();
}

fn dot(context: &Context, x: f64, y: f64, radius: f64) {
    context.new_path();
    context.arc(x, y, radius, 0.0, TAU);
    let _ = context.fill();
}

/// The sheet with a folded corner that a document is.
fn sheet(context: &Context) {
    shape(
        context,
        &[
            (6.0, 3.5),
            (14.0, 3.5),
            (18.5, 8.0),
            (18.5, 20.5),
            (6.0, 20.5),
        ],
    );
    line(context, &[(13.75, 3.75), (13.75, 8.25), (18.25, 8.25)]);
}

/// A capital A, for the two text sizes.
fn letter(context: &Context) {
    line(context, &[(3.0, 18.5), (8.5, 5.5), (14.0, 18.5)]);
    line(context, &[(4.9, 14.0), (12.1, 14.0)]);
}

fn draw(icon: Icon, context: &Context) {
    match icon {
        Icon::Back => line(context, &[(14.5, 6.0), (8.5, 12.0), (14.5, 18.0)]),
        Icon::Forward => line(context, &[(9.5, 6.0), (15.5, 12.0), (9.5, 18.0)]),
        Icon::Document => sheet(context),
        Icon::NewDocument => {
            sheet(context);
            line(context, &[(12.25, 11.5), (12.25, 17.0)]);
            line(context, &[(9.5, 14.25), (15.0, 14.25)]);
        }
        Icon::Folder => shape(
            context,
            &[
                (3.5, 5.5),
                (9.5, 5.5),
                (11.5, 8.0),
                (20.5, 8.0),
                (20.5, 18.5),
                (3.5, 18.5),
            ],
        ),
        Icon::Writing => {
            line(context, &[(4.0, 6.5), (20.0, 6.5)]);
            line(context, &[(4.0, 12.0), (20.0, 12.0)]);
            line(context, &[(4.0, 17.5), (13.0, 17.5)]);
        }
        Icon::Quote => {
            for x in [4.5, 13.5] {
                round_box(context, x, 10.5, 6.0, 6.5, 1.6);
                context.move_to(x, 13.0);
                context.curve_to(x, 9.5, x + 1.2, 7.5, x + 4.0, 6.5);
                let _ = context.stroke();
            }
        }
        Icon::Rename => {
            shape(
                context,
                &[
                    (4.5, 19.5),
                    (5.5, 15.0),
                    (15.5, 5.0),
                    (19.0, 8.5),
                    (9.0, 18.5),
                ],
            );
            line(context, &[(13.0, 7.5), (16.5, 11.0)]);
        }
        Icon::History => {
            arc(context, 12.0, 12.0, 8.5, 0.0, TAU);
            line(context, &[(12.0, 7.0), (12.0, 12.25), (15.5, 14.25)]);
        }
        Icon::Export => {
            line(context, &[(12.0, 15.0), (12.0, 3.75)]);
            line(context, &[(8.0, 7.75), (12.0, 3.75), (16.0, 7.75)]);
            line(
                context,
                &[(4.0, 14.5), (4.0, 20.25), (20.0, 20.25), (20.0, 14.5)],
            );
        }
        Icon::Focus => {
            arc(context, 12.0, 12.0, 8.5, 0.0, TAU);
            arc(context, 12.0, 12.0, 3.5, 0.0, TAU);
        }
        Icon::Sync => {
            arc(context, 12.0, 12.0, 8.0, PI + 0.25, TAU - 0.35);
            arc(context, 12.0, 12.0, 8.0, 0.25, PI - 0.35);
            line(context, &[(20.0, 4.75), (19.7, 9.3), (15.2, 9.0)]);
            line(context, &[(4.0, 19.25), (4.3, 14.7), (8.8, 15.0)]);
        }
        Icon::Theme => {
            arc(context, 12.0, 12.0, 8.5, 0.0, TAU);
            context.new_path();
            context.arc(12.0, 12.0, 8.5, FRAC_PI_2, PI + FRAC_PI_2);
            context.close_path();
            let _ = context.fill();
        }
        Icon::Font => {
            line(context, &[(5.0, 7.5), (5.0, 5.0), (19.0, 5.0), (19.0, 7.5)]);
            line(context, &[(12.0, 5.0), (12.0, 19.0)]);
            line(context, &[(9.0, 19.0), (15.0, 19.0)]);
        }
        Icon::Settings => {
            for (y, x) in [(7.5, 15.5), (16.5, 8.5)] {
                line(context, &[(3.5, y), (x - 2.5, y)]);
                line(context, &[(x + 2.5, y), (20.5, y)]);
                arc(context, x, y, 2.5, 0.0, TAU);
            }
        }
        Icon::Keyboard => {
            round_box(context, 2.75, 6.0, 18.5, 12.0, 2.2);
            for x in [6.75, 10.25, 13.75, 17.25] {
                dot(context, x, 10.25, 0.95);
            }
            line(context, &[(8.0, 14.25), (16.0, 14.25)]);
        }
        Icon::Trash => {
            line(context, &[(4.5, 7.0), (19.5, 7.0)]);
            line(context, &[(9.5, 7.0), (9.5, 4.0), (14.5, 4.0), (14.5, 7.0)]);
            line(
                context,
                &[(6.25, 7.0), (7.0, 20.0), (17.0, 20.0), (17.75, 7.0)],
            );
        }
        Icon::Larger => {
            letter(context);
            line(context, &[(16.0, 9.0), (22.0, 9.0)]);
            line(context, &[(19.0, 6.0), (19.0, 12.0)]);
        }
        Icon::Smaller => {
            letter(context);
            line(context, &[(16.0, 9.0), (22.0, 9.0)]);
        }
        Icon::BottomLine => {
            round_box(context, 3.5, 4.5, 17.0, 15.0, 2.2);
            line(context, &[(7.0, 15.75), (13.0, 15.75)]);
        }
        Icon::Goal => {
            line(context, &[(6.0, 20.5), (6.0, 4.0)]);
            shape(
                context,
                &[
                    (6.0, 4.5),
                    (18.5, 4.5),
                    (15.5, 8.75),
                    (18.5, 13.0),
                    (6.0, 13.0),
                ],
            );
        }
        Icon::Typewriter => {
            line(
                context,
                &[(6.5, 9.0), (6.5, 3.75), (17.5, 3.75), (17.5, 9.0)],
            );
            round_box(context, 3.5, 9.0, 17.0, 11.0, 2.2);
            line(context, &[(8.0, 15.5), (16.0, 15.5)]);
        }
        Icon::Wifi => {
            for radius in [5.25, 9.5, 13.75] {
                arc(
                    context,
                    12.0,
                    18.5,
                    radius,
                    -FRAC_PI_2 - 0.78,
                    -FRAC_PI_2 + 0.78,
                );
            }
            dot(context, 12.0, 18.25, 1.4);
        }
        Icon::Link => {
            let _ = context.save();
            context.translate(12.0, 12.0);
            context.rotate(-PI / 4.0);
            round_box(context, -10.5, -3.25, 9.5, 6.5, 3.2);
            round_box(context, 1.0, -3.25, 9.5, 6.5, 3.2);
            line(context, &[(-4.0, 0.0), (4.0, 0.0)]);
            let _ = context.restore();
        }
        Icon::Update => {
            arc(context, 12.0, 12.0, 8.5, 0.0, TAU);
            line(context, &[(12.0, 7.5), (12.0, 16.0)]);
            line(context, &[(8.5, 12.75), (12.0, 16.25), (15.5, 12.75)]);
        }
        Icon::Power => {
            arc(
                context,
                12.0,
                13.0,
                8.0,
                -FRAC_PI_2 + 0.75,
                TAU - FRAC_PI_2 - 0.75,
            );
            line(context, &[(12.0, 3.5), (12.0, 11.5)]);
        }
        Icon::Restart => {
            arc(context, 12.0, 12.5, 8.0, -0.6, TAU - 1.35);
            line(context, &[(14.0, 1.9), (14.3, 4.9), (11.4, 6.6)]);
        }
        Icon::Sleep => {
            context.new_path();
            context.arc(12.0, 12.0, 8.5, 0.35, PI + FRAC_PI_2 - 0.15);
            context.curve_to(8.5, 9.0, 12.5, 16.5, 19.98, 14.91);
            context.close_path();
            let _ = context.stroke();
        }
    }
}
